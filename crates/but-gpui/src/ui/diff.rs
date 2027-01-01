//! Diffs as a flat list of rows, so a virtualised list only builds what's on screen.

use std::ops::Range;
use std::rc::Rc;

use gpui::{
    AnyElement, App, Background, CursorStyle, ElementId, HighlightStyle, Hsla, Modifiers,
    MouseButton, MouseDownEvent, Pixels, Point, Role, ScrollHandle, SharedString, StyledText,
    Window, canvas, combine_highlights, div, pattern_slash, prelude::*,
};

use super::conflict::{self, Part};
use super::file_icons::file_icon;
use super::fold::{self, MOVING_ROWS};
use super::{
    BadgeSize, BadgeVariant, Icon, badge, blink_once, dp, faint, fixed, h_flex, plural, small_icon,
    text_index, v_flex,
};
use crate::backend::{
    ChangeKind, Conflict, DiffBody, DiffLine, FileDiff, Hunk, LineKind, scope_name,
};
use crate::theme::{Highlight, Theme};
use crate::ui::Text;
use crate::ui::{FileStatus, diff_stats};

/// How tall a file's header is: a bar, as a popup's search row is, inside its card's edge, which
/// follows the density; or as tall as the file list's heading beside it where it titles the
/// pane, so the two read as one row.
pub fn file_header_height(titled: bool, theme: &Theme) -> f32 {
    match titled {
        true => 44.,
        false => theme.sizes.bar + 2.,
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum DiffRow {
    /// The messages, a commit's or a branch's commits', above the files, where they list in
    /// place of the page's header.
    Message,
    File(usize),
    Hunk {
        file: usize,
        hunk: usize,
    },
    Line {
        file: usize,
        hunk: usize,
        line: usize,
    },
    /// An unchanged line between or around the hunks of a file shown whole, by its numbers
    /// on either side.
    Context {
        file: usize,
        old: u32,
        new: u32,
    },
    /// Side by side: the hunk's line on the old side and the one on the new, either missing
    /// where the other side has more lines. An unchanged line is on both.
    Pair {
        file: usize,
        hunk: usize,
        left: Option<usize>,
        right: Option<usize>,
    },
    /// Part of a conflict, by its place among its file's conflicts.
    Conflict {
        file: usize,
        conflict: usize,
        part: Part,
    },
    /// Binary, too large or empty: a one-line explanation instead of lines.
    Note(usize),
    Gap,
}

impl DiffRow {
    /// Whether `self` shows what `other` showed, as after rows were built again: the same
    /// row, the same unchanged line by its new-side number, or the same line in the other
    /// layout.
    pub fn same_place(self, other: DiffRow) -> bool {
        use DiffRow::{Context, Line, Pair};
        match (self, other) {
            (
                Line { file, hunk, line },
                Pair {
                    file: f,
                    hunk: h,
                    left,
                    right,
                },
            ) => (file, hunk) == (f, h) && (left == Some(line) || right == Some(line)),
            (Pair { .. }, Line { .. }) => other.same_place(self),
            // The old-side number moves with the hunks above the line.
            (
                Context { file, new, .. },
                Context {
                    file: f, new: n, ..
                },
            ) => (file, new) == (f, n),
            (row, other) => row == other,
        }
    }

    /// The same row in file `to`, as when the file list changed around it.
    pub fn in_file(mut self, to: usize) -> DiffRow {
        if let Some(file) = self.file_mut() {
            *file = to;
        }
        self
    }

    pub fn file(mut self) -> Option<usize> {
        self.file_mut().copied()
    }

    /// The hunk it's in, among its file's.
    pub fn hunk_mut(&mut self) -> Option<&mut usize> {
        match self {
            DiffRow::Hunk { hunk, .. }
            | DiffRow::Line { hunk, .. }
            | DiffRow::Pair { hunk, .. } => Some(hunk),
            _ => None,
        }
    }

    /// The hunk's line it shows on `side`, 0 the old and 1 the new, by its file, hunk and index
    /// in the hunk. Not side by side, a row's one line is on both.
    fn line_on(&self, side: usize) -> Option<(usize, usize, usize)> {
        match *self {
            DiffRow::Line { file, hunk, line } => Some((file, hunk, line)),
            DiffRow::Pair {
                file,
                hunk,
                left,
                right,
            } => {
                let line = match side {
                    0 => left,
                    _ => right,
                };
                Some((file, hunk, line?))
            }
            _ => None,
        }
    }

    fn file_mut(&mut self) -> Option<&mut usize> {
        match self {
            DiffRow::File(file)
            | DiffRow::Note(file)
            | DiffRow::Hunk { file, .. }
            | DiffRow::Line { file, .. }
            | DiffRow::Pair { file, .. }
            | DiffRow::Context { file, .. }
            | DiffRow::Conflict { file, .. } => Some(file),
            DiffRow::Message | DiffRow::Gap => None,
        }
    }
}

/// `rows` with each file `moving` says is folding or unfolding cut to [`MOVING_ROWS`] under its
/// header, past the first few it says it leaves out, which are what move; the rest wait till
/// it's there.
pub fn moving_rows(rows: Vec<DiffRow>, moving: impl Fn(usize) -> Option<usize>) -> Vec<DiffRow> {
    let (mut cutting, mut at) = (None, 0);
    (rows.into_iter())
        .filter(|row| match *row {
            DiffRow::File(file) => {
                (cutting, at) = (moving(file), 0);
                true
            }
            DiffRow::Gap => {
                cutting = None;
                true
            }
            _ => match cutting {
                Some(left_out) => {
                    at += 1;
                    at > left_out && at <= left_out + MOVING_ROWS
                }
                None => true,
            },
        })
        .collect()
}

/// Whether row `ix` of `rows` ends its file's card, as the row before the gap after each file
/// does. A file's header does when the file is folded.
pub fn ends_card(rows: &[DiffRow], ix: usize) -> bool {
    matches!(rows.get(ix + 1), Some(DiffRow::Gap))
}

/// Rows for `files`, with the files `folded` says are folded reduced to their header, the
/// files, hunks and lines `hidden`, `hidden_hunk` and `hidden_line` say are hidden left out,
/// and the files `whole`
/// gives the length of shown with every unchanged line. With `split`, a hunk's lines pair up
/// side by side. A file's conflicts sit among its hunks by line, laid out as `view` says.
#[expect(clippy::too_many_arguments)]
pub fn rows(
    files: &[FileDiff],
    folded: impl Fn(&FileDiff) -> bool,
    drawn: impl Fn(&FileDiff) -> bool,
    hidden: impl Fn(&FileDiff) -> bool,
    hidden_hunk: impl Fn(&FileDiff, &Hunk) -> bool,
    hidden_line: impl Fn(&FileDiff, &Hunk, &DiffLine) -> bool,
    whole: impl Fn(&FileDiff) -> Option<u32>,
    split: bool,
    view: impl Fn(&FileDiff, &Conflict) -> conflict::View,
) -> Vec<DiffRow> {
    let mut rows = Vec::new();
    for (file_ix, file) in files.iter().enumerate() {
        if hidden(file) {
            continue;
        }
        rows.push(DiffRow::File(file_ix));
        if folded(file) {
            rows.push(DiffRow::Gap);
            continue;
        }
        // An SVG drawn rather than shown as text, apart from the next file as any is.
        if drawn(file) {
            rows.push(DiffRow::Note(file_ix));
            rows.push(DiffRow::Gap);
            continue;
        }
        match &file.body {
            DiffBody::Hunks {
                hunks, conflicts, ..
            } if !hunks.is_empty() || !conflicts.is_empty() => {
                let total = whole(file);
                // The first new-side line not shown yet.
                let mut next = 1;
                let mut pending = conflicts.iter().peekable();
                // The conflicts before `line`, with the unchanged lines up to each when the
                // file shows whole, which stand in for the conflict's own.
                let mut conflicts_before =
                    |rows: &mut Vec<DiffRow>, line: u32, ahead, next: &mut u32| {
                        while let Some(found) = pending.next_if(|c| c.at < line) {
                            if total.is_some() {
                                context_rows(rows, file_ix, *next..found.at, ahead);
                                *next = found.at + found.new_base.len() as u32;
                            }
                            let view = view(file, found);
                            conflict::rows(rows, file_ix, found, view, total.is_none());
                        }
                    };
                for (hunk_ix, hunk) in hunks.iter().enumerate() {
                    let header = hunk.key.0;
                    let ahead = i64::from(header.new_start) - i64::from(header.old_start);
                    conflicts_before(&mut rows, header.new_start, ahead, &mut next);
                    if total.is_some() {
                        context_rows(&mut rows, file_ix, next..header.new_start, ahead);
                    }
                    next = header.new_start + header.new_lines;
                    if hidden_hunk(file, hunk) {
                        continue;
                    }
                    rows.push(DiffRow::Hunk {
                        file: file_ix,
                        hunk: hunk_ix,
                    });
                    // The rest of its scope around it, unless the whole file is there or
                    // conflicts sit among the lines.
                    let scoped = total.is_none() && conflicts.is_empty();
                    if scoped {
                        scope_rows(&mut rows, file_ix, &hunk.lead);
                    }
                    // Lines a pending operation takes out of the hunk go at once, from either
                    // side of a pair too.
                    if split {
                        let keep = |line: Option<usize>| {
                            line.filter(|&line| {
                                (hunk.lines.get(line)).is_some_and(|l| !hidden_line(file, hunk, l))
                            })
                        };
                        let pairs = (pair_lines(&hunk.lines).into_iter())
                            .map(|(left, right)| (keep(left), keep(right)))
                            .filter(|(left, right)| left.is_some() || right.is_some());
                        rows.extend(pairs.map(|(left, right)| DiffRow::Pair {
                            file: file_ix,
                            hunk: hunk_ix,
                            left,
                            right,
                        }));
                    } else {
                        let shown = (hunk.lines.iter().enumerate())
                            .filter(|(_, line)| !hidden_line(file, hunk, line));
                        rows.extend(shown.map(|(line, _)| DiffRow::Line {
                            file: file_ix,
                            hunk: hunk_ix,
                            line,
                        }));
                    }
                    if scoped {
                        scope_rows(&mut rows, file_ix, &hunk.tail);
                    }
                }
                let ahead = hunks.last().map_or(0, |end| {
                    let end = end.key.0;
                    i64::from(end.new_start + end.new_lines)
                        - i64::from(end.old_start + end.old_lines)
                });
                conflicts_before(&mut rows, u32::MAX, ahead, &mut next);
                if let Some(total) = total.filter(|total| next <= *total) {
                    context_rows(&mut rows, file_ix, next..total + 1, ahead);
                }
            }
            _ => rows.push(DiffRow::Note(file_ix)),
        }
        rows.push(DiffRow::Gap);
    }
    rows
}

/// A hunk's lines side by side: unchanged ones on both sides, and each run of removals
/// beside the additions that follow it, one for one.
fn pair_lines(lines: &[DiffLine]) -> Vec<(Option<usize>, Option<usize>)> {
    let mut pairs = Vec::new();
    let mut ix = 0;
    while let Some(line) = lines.get(ix) {
        if line.kind == LineKind::Context {
            pairs.push((Some(ix), Some(ix)));
            ix += 1;
            continue;
        }
        let run = |from: usize, kind| {
            (lines.iter().skip(from))
                .take_while(|line| line.kind == kind)
                .count()
        };
        let removed = run(ix, LineKind::Removed);
        let added = run(ix + removed, LineKind::Added);
        for k in 0..removed.max(added) {
            pairs.push((
                (k < removed).then_some(ix + k),
                (k < added).then_some(ix + removed + k),
            ));
        }
        ix += removed + added;
    }
    pairs
}

/// The unchanged lines a hunk shows of its scope, by their numbers on either side.
fn scope_rows(rows: &mut Vec<DiffRow>, file: usize, lines: &[DiffLine]) {
    rows.extend(lines.iter().filter_map(|line| {
        Some(DiffRow::Context {
            file,
            old: line.old?,
            new: line.new?,
        })
    }));
}

/// The unchanged new-side lines `lines`, numbered `ahead` lines further on than the old side.
fn context_rows(rows: &mut Vec<DiffRow>, file: usize, lines: Range<u32>, ahead: i64) {
    rows.extend(lines.map(|new| DiffRow::Context {
        file,
        old: u32::try_from(i64::from(new) - ahead).unwrap_or_default(),
        new,
    }));
}

/// A change as the [`FileStatus`] its badge draws.
impl From<ChangeKind> for FileStatus {
    fn from(kind: ChangeKind) -> Self {
        match kind {
            ChangeKind::Added => FileStatus::Addition,
            ChangeKind::Modified => FileStatus::Modification,
            ChangeKind::Deleted => FileStatus::Deletion,
            ChangeKind::Renamed => FileStatus::Rename,
        }
    }
}

/// `src/ui/diff.rs` → (`diff.rs`, `src/ui`).
pub fn split_path(path: &str) -> (&str, &str) {
    match path.rsplit_once('/') {
        Some((dir, name)) => (name, dir),
        None => (path, ""),
    }
}

/// The lines `files` add and remove, all together.
pub fn total_stats<'a>(files: impl IntoIterator<Item = &'a FileDiff>) -> (u32, u32) {
    (files.into_iter().map(FileDiff::stats)).fold((0, 0), |(a, r), (fa, fr)| (a + fa, r + fr))
}

/// What the diff's owner adds to a file or hunk header.
#[derive(Default)]
pub struct HeaderDecor {
    /// Before a hunk header, like a checkbox.
    pub leading: Option<AnyElement>,
    /// At the end of the header, like its controls.
    pub trailing: Option<AnyElement>,
    /// Marks a hunk left out of the next commit.
    pub excluded: bool,
    /// The file, or the box above a hunk, the keyboard is on.
    pub current: bool,
    /// The diff has the keys, so they act on the current one: it's marked solid, and faint
    /// while they're elsewhere, as a list's selection is.
    pub solid: bool,
    pub folded: bool,
    /// Clicking the file's chevron folds or unfolds it. The rest of the header only selects, as
    /// folding moves everything under it.
    pub fold: Option<OnToggle>,
    /// The file is folding, its lines going up into its header.
    pub closing: bool,
    /// The current one was just copied, by which blink it is: see [`super::blink_once`].
    pub blink: Option<usize>,
    /// Its file fills the pane alone, without a card around it.
    pub flat: bool,
    /// Leaves out the lines the file changed, with the diff's controls hidden.
    pub uncounted: bool,
    /// Its file fills the pane alone with the diff's controls hidden, and its header titles the pane as the file
    /// list's heading does beside it: as tall, its name as large, on the pane's ground.
    pub titled: bool,
}

/// What the diff's owner adds to a line.
#[derive(Default)]
pub struct LineDecor {
    /// Dims a line left out of the next commit.
    pub excluded: bool,
    /// Pressing the line's numbers, or dragging on over them, puts it in the next commit or
    /// takes it out.
    pub toggle: Option<OnPick>,
    /// Lets the pointer select the line's text.
    pub select: Option<LineSelect>,
    pub selected: Option<Range<usize>>,
    /// What Find matched in the line's text, each with whether it's the current match.
    pub found: Vec<(Range<usize>, bool)>,
    /// What a changed line's numbers offer outside the composer.
    pub gutter: Option<Gutter>,
}

/// What a changed line's numbers offer outside the composer: picking the line, and a grip
/// that drags what it takes.
pub struct Gutter {
    /// Picked by its number.
    pub picked: bool,
    /// Pressing the number picks the line as the modifiers say.
    pub pick: OnPick,
    /// A handle left of the number, shown while the pointer's on the line, that drags what it
    /// takes.
    pub grip: AnyElement,
    /// Outlined as part of what the grip under the pointer takes, with a top edge where that
    /// starts and a bottom one where it ends.
    pub outline: Option<(bool, bool)>,
}

/// The rows a line's grip shows on hover of.
const LINE_GROUP: &str = "diff-line";

/// How the rows of a file lay out, the same for each of them.
#[derive(Default)]
pub struct Layout {
    pub wrap: bool,
    /// Changed lines on the card's ground, without their green and red.
    pub plain: bool,
    /// The old side beside the new rather than one above the other.
    pub split: bool,
    /// The digits in the widest line number of the file, which every row's numbers fit.
    pub digits: usize,
    /// How the lines' text scrolls sideways when it doesn't wrap, on the old side and the
    /// new; a unified row takes the new side's.
    pub sideways: [Sideways; 2],
    /// The file fills the pane alone, without a card around it: one card holds nothing apart.
    pub flat: bool,
}

/// How a line's text scrolls sideways when it doesn't wrap: through `scroll`, with the rest of
/// its file's lines on that side, all as wide as the widest of them, `columns` wide.
#[derive(Clone, Default)]
pub struct Sideways {
    pub scroll: ScrollHandle,
    pub columns: u32,
}

/// What the pointer does to a line's text, given the byte offset in the line it's at:
/// pressing starts a selection there, dragging across extends it.
#[derive(Clone)]
pub struct LineSelect {
    pub down: OnLineDown,
    pub drag: OnLineDrag,
    /// Where a drag past the edge of the diff, which the pointer then isn't over, extends
    /// the selection to on the line level with it.
    pub follow: Option<Point<Pixels>>,
}

pub type OnLineDown = Rc<dyn Fn(usize, &MouseDownEvent, &mut Window, &mut App)>;
pub type OnLineDrag = Rc<dyn Fn(usize, &mut Window, &mut App)>;
pub type OnToggle = Rc<dyn Fn(&mut Window, &mut App)>;
/// A press on a line's number, with its modifiers; `true` while the pointer drags on over the
/// numbers from an earlier press.
pub type OnPick = Rc<dyn Fn(Modifiers, bool, &mut Window, &mut App)>;

/// A line's row by its file, hunk and index in the hunk, as a number unique to each row
/// for its element ids.
fn row_id((file, hunk, line): (usize, usize, usize)) -> usize {
    (file << 40) | (hunk << 20) | line
}

/// The sides and ground of a file's card, of which each of its rows draws a slice. A `flat`
/// file has the ground alone.
pub fn card(el: gpui::Div, flat: bool, theme: &Theme) -> gpui::Div {
    el.w_full()
        .when(!flat, |el| el.border_l_1().border_r_1())
        .border_color(theme.border)
        .bg(theme.background)
}

/// What blinks over a diff's rows and headers as they're copied: a light wash of pop, at most a
/// fifth of it, which shows on green and red lines without drowning them out.
pub fn copy_wash(theme: &Theme) -> gpui::Hsla {
    theme.highlight(Highlight::Copy)
}

/// Five squares split between green and red as a file's changed lines are, as but-ui-react's
/// ChangeScale does: a side that changed anything keeps a square.
pub fn change_scale(added: u32, removed: u32, theme: &Theme) -> Option<gpui::Div> {
    let total = added + removed;
    if total == 0 {
        return None;
    }
    let green = ((added as f32 / total as f32 * 5.).round() as usize)
        .clamp(usize::from(added > 0), 5 - usize::from(removed > 0));
    Some(
        h_flex()
            .flex_none()
            .gap(fixed(1.))
            .children((0..5).map(|ix| {
                div().size(dp(5.)).bg(if ix < green {
                    theme.success_mark
                } else {
                    theme.danger_mark
                })
            })),
    )
}

/// The header at the top of the card of file `ix`, as but.dev draws it: the fold
/// chevron, the file's mark, name and folder, and the lines it changed.
pub fn file_header(
    ix: usize,
    file: &FileDiff,
    theme: &Theme,
    decor: HeaderDecor,
    cx: &App,
) -> AnyElement {
    let (name, dir) = split_path(&file.file.path);
    let (added, removed) = file.stats();
    // Under the cursor, as a list's selected row: solid with its text inverted while the diff
    // has the keys, faint while they're elsewhere.
    let on = decor.current && decor.solid;
    let soft = |color| {
        if on {
            theme.inverse_muted_foreground
        } else {
            color
        }
    };
    let titled = decor.titled;
    card(h_flex(), decor.flat, theme)
        .id(("diff-file", ix))
        .role(Role::Heading)
        .aria_label(SharedString::from(file.file.path.clone()))
        .h(dp(file_header_height(titled, theme)))
        .pl(dp(if titled { 16. } else { 10. }))
        .pr(dp(8.))
        .gap(dp(8.))
        .when(!titled, |el| el.border_t_1())
        .border_b_1()
        .when(titled, |el| el.border_color(theme.border_subtle))
        .when(!decor.flat, |el| {
            el.rounded_t(dp(theme.shape.card))
                .when(decor.folded, |el| el.rounded_b(dp(theme.shape.card)))
        })
        // On the card's ground, as the header's own is solid rather than over the card.
        // A title is marked only while the keys act on it.
        .when(decor.current && (decor.solid || !titled), |el| {
            el.bg(match decor.solid {
                true => theme.inverse,
                false => theme.selected_on_card(),
            })
        })
        .when_some(decor.blink, |el, n| {
            let shape = (div().absolute().inset_0().rounded_t(dp(theme.shape.card)))
                .when(decor.folded, |el| el.rounded_b(dp(theme.shape.card)));
            el.relative()
                .child(blink_once(("blink", n), shape, copy_wash(theme)))
        })
        .when(!titled, |el| {
            let open = !(decor.folded || decor.closing);
            // As tall as the header and out to the card's edge, so it's easy to hit.
            let chevron = h_flex()
                .id(("fold", ix))
                .flex_none()
                .h_full()
                .ml(dp(-10.))
                .pl(dp(10.))
                .pr(dp(4.))
                .mr(dp(-4.))
                .child(fold::chevron("fold", open, soft(theme.muted_foreground)));
            el.child(match decor.fold {
                Some(fold) => chevron
                    .role(Role::Button)
                    .aria_label(if open { "Fold" } else { "Unfold" })
                    .on_click(move |_, window, cx| {
                        cx.stop_propagation();
                        fold(window, cx)
                    })
                    .into_any_element(),
                None => chevron.into_any_element(),
            })
        })
        .child(
            h_flex()
                .flex_1()
                .min_w_0()
                .gap(dp(6.))
                .overflow_hidden()
                .child(file_icon(&file.file.path, cx))
                .child(
                    div()
                        .flex_none()
                        .when(titled, |el| el.text_14().semibold())
                        .text_color(if on {
                            theme.inverse_foreground
                        } else {
                            theme.foreground
                        })
                        .child(name.to_owned()),
                )
                // Cut in the middle, as the folder's end tells two files of one name apart.
                .child(
                    div()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis_middle()
                        .text_color(soft(theme.subtle_foreground))
                        .child(match &file.file.previous_path {
                            Some(previous) => format!("{dir}  ← {previous}"),
                            None => dir.to_owned(),
                        }),
                )
                // Here rather than under it, as it can come with changed lines too; cut off
                // before the name is.
                .children((file.file.mode_change()).map(|mode| {
                    faint(mode, theme)
                        .flex_none()
                        .text_color(soft(theme.subtle_foreground))
                })),
        )
        .when(file.file.conflicted, |el| el.child(conflicted_badge(theme)))
        .when(!decor.uncounted, |el| {
            el.child(diff_stats(added, removed, on, theme))
                .children(change_scale(added, removed, theme))
        })
        // Parts what the file changed from what can be done to it.
        .when(decor.trailing.is_some(), |el| {
            el.child(
                div()
                    .flex_none()
                    .w(fixed(1.))
                    .h(dp(20.))
                    .mx(dp(2.))
                    .bg(match on {
                        true => theme.inverse_soft,
                        false => theme.border_subtle,
                    }),
            )
        })
        .children(decor.trailing)
        .into_any_element()
}

/// How many unchanged lines come between hunk `ix` of `hunks` and the hunk before it, or the
/// file's start, past the lines their scopes show: the ones a file shown whole fills in there.
pub fn unmodified_before(hunks: &[Hunk], ix: usize) -> u32 {
    let Some((hunk, before)) = hunks.get(..=ix).and_then(<[Hunk]>::split_last) else {
        return 0;
    };
    let from = before.last().map_or(1, |previous| {
        let (tail, previous) = (previous.tail.len() as u32, previous.key.0);
        previous.new_start + previous.new_lines + tail
    });
    let lead = hunk.lead.len() as u32;
    hunk.key
        .0
        .new_start
        .saturating_sub(lead)
        .saturating_sub(from)
}

/// The scopes hunk `ix` of `hunks` names in its header: the ones it changes, less those on
/// screen already. These are the outer ones the hunk before shares when none of the lines
/// between them are left out, as `unmodified` counts them, and the inner ones whose first
/// line shows above the hunk's changes. `around` says whether [`rows`] draws the lines a
/// scope adds around each hunk, as it doesn't among conflicts; without them it names all.
pub fn named_scopes(hunks: &[Hunk], ix: usize, unmodified: u32, around: bool) -> &[String] {
    let Some(hunk) = hunks.get(ix) else {
        return &[];
    };
    if !around {
        return &hunk.scope;
    }
    let shared = match ix.checked_sub(1).and_then(|previous| hunks.get(previous)) {
        Some(previous) if unmodified == 0 => (hunk.scope.iter())
            .zip(&previous.scope)
            .take_while(|(scope, previous)| scope == previous)
            .count(),
        _ => 0,
    };
    let before_changes = (hunk.lines.iter()).take_while(|line| line.kind == LineKind::Context);
    let above: Vec<&str> = (hunk.lead.iter().chain(before_changes))
        .map(|line| scope_name(&line.text))
        .collect();
    let rest = hunk.scope.get(shared..).unwrap_or_default();
    let shown = (rest.iter().rev())
        .take_while(|scope| above.contains(&scope.as_str()))
        .count();
    rest.get(..rest.len() - shown).unwrap_or_default()
}

/// Above a hunk's lines, as @pierre/diffs parts hunks: a grey box saying how many
/// `unmodified` lines before it aren't shown, with the scopes `named` of those it changes.
pub fn hunk_header(
    hunk: &Hunk,
    unmodified: u32,
    named: &[String],
    theme: &Theme,
    decor: HeaderDecor,
) -> AnyElement {
    // Under the cursor, as a list's selected row: solid with its text inverted while the diff
    // has the keys, faint while they're elsewhere.
    let on = decor.current && decor.solid;
    let soft = |color| {
        if on {
            theme.inverse_muted_foreground
        } else {
            color
        }
    };
    let title = match (unmodified, scopes(named, on, theme)) {
        // Nothing hidden and no scope to name: the `@@` header says where the hunk is,
        // unless the lines around it name its scopes.
        (0, None) if hunk.scope.is_empty() => Some(
            div()
                .font_family(theme.diff_font.clone())
                .font_features(theme.diff_features.clone())
                .child(hunk.header.clone())
                .into_any_element(),
        ),
        (0, scopes) => scopes,
        (n, scopes) => Some(
            h_flex()
                .min_w_0()
                .gap(dp(6.))
                .child(
                    div()
                        .flex_none()
                        .child(plural(n as usize, "unmodified line")),
                )
                .when_some(scopes, |el, scopes| {
                    el.child(
                        div()
                            .flex_none()
                            .text_color(soft(theme.subtle_foreground))
                            .child("·"),
                    )
                    .child(scopes)
                })
                .into_any_element(),
        ),
    };
    card(h_flex(), decor.flat, theme)
        .px(dp(8.))
        .py(dp(6.))
        .child(
            h_flex()
                .flex_1()
                .min_w_0()
                .h(dp(theme.sizes.control))
                .pl(dp(10. + theme.sizes.padding))
                .pr(dp(3.))
                .gap(dp(8.))
                .rounded(dp(theme.shape.card))
                // The rest fainter than one under the cursor while the keys are elsewhere.
                .bg(match (decor.current, decor.solid) {
                    (true, true) => theme.inverse,
                    (true, false) => theme.selected_inactive,
                    (false, _) => theme.hover,
                })
                .text_12()
                .text_color(soft(theme.derived.diff_line_number))
                .overflow_hidden()
                .whitespace_nowrap()
                .when_some(decor.blink, |el, n| {
                    let shape = div().absolute().inset_0().rounded(dp(theme.shape.card));
                    el.relative()
                        .child(blink_once(("blink", n), shape, copy_wash(theme)))
                })
                // The owner shows the hidden lines on a click.
                .when(unmodified > 0, |el| {
                    el.hover(|el| {
                        el.text_color(if on {
                            theme.inverse_foreground
                        } else {
                            theme.foreground
                        })
                    })
                })
                .children(decor.leading)
                .child(div().flex_1().min_w_0().overflow_hidden().children(title))
                .when(decor.excluded, |el| {
                    el.child(
                        div()
                            .flex_none()
                            .text_color(soft(theme.subtle_foreground))
                            .child("not included"),
                    )
                })
                .children(decor.trailing),
        )
        .into_any_element()
}

/// What a conflicted file says before its actions, as but-ui-react's warn `Badge`.
fn conflicted_badge(theme: &Theme) -> gpui::Div {
    badge(BadgeVariant::Warn, BadgeSize::Regular, theme).child("Conflicted")
}

/// In place of the lines of a file without any to show: why there's nothing.
pub fn note(file: &FileDiff, flat: bool, theme: &Theme) -> AnyElement {
    let text = match &file.body {
        // How big, where it's known, as a server's limit on what it takes goes by it.
        // An image's sides are drawn by `image_diff`.
        DiffBody::Binary | DiffBody::Image { .. } => match file.file.size {
            Some(bytes) if bytes >= 1_000_000 => {
                format!("Binary file ({:.1} MB)", bytes as f64 / 1_000_000.)
            }
            _ => "Binary file".to_owned(),
        },
        DiffBody::TooLarge { bytes } => {
            format!("Too large to show ({:.1} MB)", *bytes as f64 / 1_000_000.)
        }
        DiffBody::Unresolvable(why) => why.clone(),
        DiffBody::Empty | DiffBody::Hunks { .. } => match file.file.kind {
            ChangeKind::Renamed => "Renamed without changes".to_owned(),
            _ if let Some(submodule) = file.file.submodule() => submodule,
            // Git couldn't read it, as when it isn't readable.
            _ if matches!(file.body, DiffBody::Empty) => "Can't show its content".to_owned(),
            ChangeKind::Added => "Empty file".to_owned(),
            // As a mode change alone, which the header says.
            _ => "No content changes".to_owned(),
        },
    };
    // Wrapped, as the reason a file can't be resolved here can run long.
    card(h_flex(), flat, theme)
        .min_h(dp(36.))
        .px(dp(12.))
        .py(dp(9.))
        .gap(dp(6.))
        .when(!flat, |el| el.border_b_1().rounded_b(dp(theme.shape.card)))
        .text_12()
        .text_color(theme.muted_foreground)
        .child(
            small_icon(Icon::File)
                .flex_none()
                .text_color(theme.subtle_foreground),
        )
        .child(div().min_w_0().child(text))
        .into_any_element()
}

/// How a line of `kind` looks: its ground, its numbers' ground and colour, its changed words'
/// ground, and the bar down its edge, which tells an addition from a removal without colour.
#[derive(Clone)]
pub(super) struct Look {
    pub bg: Option<Hsla>,
    pub number: Hsla,
    pub emph: Hsla,
    pub bar: Option<Background>,
}

/// With `plain`, a changed line keeps the card's ground.
pub(super) fn look(kind: LineKind, plain: bool, theme: &Theme) -> Look {
    match kind {
        LineKind::Context => Look {
            bg: None,
            number: theme.derived.diff_line_number,
            emph: theme.background,
            bar: None,
        },
        LineKind::Added => Look {
            bg: (!plain).then_some(theme.derived.diff_added_line),
            number: theme.derived.diff_added,
            emph: theme.derived.diff_added_words,
            bar: Some(theme.derived.diff_added.into()),
        },
        LineKind::Removed => Look {
            bg: (!plain).then_some(theme.derived.diff_removed_line),
            number: theme.derived.diff_removed,
            emph: theme.derived.diff_removed_words,
            // Hatched: stripes two device pixels wide and apart.
            bar: Some(pattern_slash(theme.derived.diff_removed, 2., 2.)),
        },
    }
}

pub fn digit_width(theme: &Theme) -> f32 {
    theme.code_text * theme.diff_digit
}

/// A line's number, in a column that fits `digits`, at least three, as on but.dev: with two
/// digits' room on the left, where the bar goes, and one on the right. With `toggle`, a press
/// on it puts the line in the next commit or takes it out. In the `last` row of a card, its
/// ground and bar round to the curve inside the card's border, as GPUI clips to the card's
/// bounds, not its rounded corners.
pub(super) fn number_cell(
    n: Option<u32>,
    digits: usize,
    look: &Look,
    toggle: Option<OnPick>,
    gutter: Option<Gutter>,
    last: bool,
    theme: &Theme,
) -> gpui::Div {
    let digit = digit_width(theme);
    let picked = gutter.as_ref().is_some_and(|gutter| gutter.picked);
    let press = toggle.or_else(|| Some(gutter.as_ref()?.pick.clone()));
    let bar = match picked {
        true => Some(theme.primary_text.into()),
        false => look.bar,
    };
    div()
        .relative()
        .flex_none()
        .w(dp((digit * (digits.max(3) + 3) as f32).round()))
        .pr(dp(digit))
        .flex()
        .items_start()
        .justify_end()
        .text_color(if picked {
            theme.primary_text
        } else {
            look.number
        })
        .when(last, |el| el.rounded_bl(dp(theme.shape.card - 1.)))
        .when(picked, |el| {
            el.bg(theme.highlight(Highlight::Picked)).semibold()
        })
        .when_some(press, |el, press| {
            let drag = press.clone();
            // The arrow over the line's I-beam, as over any control.
            el.cursor(CursorStyle::Arrow)
                .on_mouse_down(MouseButton::Left, move |event, window, cx| {
                    cx.stop_propagation();
                    press(event.modifiers, false, window, cx)
                })
                .on_mouse_move(move |event, window, cx| {
                    if event.pressed_button == Some(MouseButton::Left) {
                        drag(event.modifiers, true, window, cx)
                    }
                })
        })
        .when_some(gutter, |el, Gutter { grip, .. }| {
            el.child(
                div()
                    .absolute()
                    .left(dp(4.))
                    .top_0()
                    .h_full()
                    .flex()
                    .items_center()
                    // Faded rather than hidden, so a press lands on it even before a
                    // frame has drawn it under the pointer.
                    .opacity(0.)
                    .group_hover(LINE_GROUP, |style| style.opacity(1.))
                    .child(grip),
            )
        })
        .when_some(bar, |el, bar| {
            // GPUI rounds a corner by at most half the bar's width, short of the card's
            // curve, so the last row's bar is cut from a wider shape that rounds in full.
            let shape = div().absolute().left_0().top_0().bottom_0();
            el.child(
                (div().absolute().left_0().top_0().bottom_0())
                    .w(dp(4.))
                    .overflow_hidden()
                    .child(match last {
                        true => shape
                            .w(dp(10.))
                            .rounded_bl(dp(theme.shape.card - 1.))
                            .bg(bar),
                        false => shape.right_0().bg(bar),
                    }),
            )
        })
        .child(n.map(|n| n.to_string()).unwrap_or_default())
}

/// A line's text with its syntax, changed words, Find's matches and the selection marked.
pub(super) fn line_text(
    line: &DiffLine,
    emph_bg: Hsla,
    found: Vec<(Range<usize>, bool)>,
    selected: Option<Range<usize>>,
    theme: &Theme,
) -> StyledText {
    let syntax = line
        .spans
        .iter()
        .map(|(range, token)| (range.clone(), HighlightStyle::from(theme.token(*token))));
    // Grounds painted in order, as overlapping ones combined would show either: the changed
    // words, then what Find matched, then the selection, blue like the system's, apart from
    // the green and red of the change itself.
    // Most lines have none, and are drawn every frame.
    let len = match line.emph.is_empty() && found.is_empty() && selected.is_none() {
        true => 0,
        false => line.text.len(),
    };
    let mut grounds: Vec<Option<Hsla>> = vec![None; len];
    let mut paint = |range: &Range<usize>, color: Hsla| {
        for at in grounds.iter_mut().take(range.end).skip(range.start) {
            *at = Some(color);
        }
    };
    line.emph.iter().for_each(|range| paint(range, emph_bg));
    for (range, current) in &found {
        paint(
            range,
            theme.highlight(match current {
                true => Highlight::FoundHere,
                false => Highlight::Found,
            }),
        );
    }
    if let Some(range) = &selected {
        // The words changed on a conflict's incoming side are that blue already.
        let incoming = theme.highlight(Highlight::Incoming);
        for at in grounds.iter_mut().take(range.end).skip(range.start) {
            *at = Some(theme.highlight(match *at == Some(incoming) {
                true => Highlight::WordsIncoming,
                false => Highlight::Words,
            }));
        }
    }
    let mut runs = Vec::new();
    let mut start = 0;
    let here = theme.highlight(Highlight::FoundHere);
    for run in grounds.chunk_by(|a, b| a == b) {
        let end = start + run.len();
        if let Some(Some(color)) = run.first() {
            // The match the keys are on is solid, its words in the ink that reads there.
            let style = match *color == here {
                true => HighlightStyle {
                    color: Some(theme.warning_foreground),
                    ..ground(*color)
                },
                false => ground(*color),
            };
            runs.push((start..end, style));
        }
        start = end;
    }
    StyledText::new(SharedString::from(line.text.clone()))
        .with_highlights(combine_highlights(syntax, runs))
}

/// The text of a line, after its numbers. Unless it wraps, it scrolls sideways, as far as its
/// file's widest line on that side and a digit's room after it.
pub(super) fn text_cell(
    id: ElementId,
    text: StyledText,
    wrap: bool,
    sideways: &Sideways,
    theme: &Theme,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex_1()
        .min_w_0()
        .pl(dp(8.))
        .text_color(theme.foreground)
        .map(|el| match wrap {
            true => el.overflow_hidden().child(text),
            // Every line of the side as wide, so they all scroll as far.
            false => el
                .overflow_x_scroll()
                .restrict_scroll_to_axis()
                .track_scroll(&sideways.scroll)
                .child(
                    div()
                        .whitespace_nowrap()
                        .min_w(dp((sideways.columns + 1) as f32 * digit_width(theme)))
                        .child(text),
                ),
        })
}

/// A row of a file's card, a line tall or taller when wrapping.
pub(super) fn line_card(
    id: ElementId,
    last: bool,
    layout: &Layout,
    theme: &Theme,
) -> gpui::Stateful<gpui::Div> {
    let wrap = layout.wrap;
    card(h_flex(), layout.flat, theme)
        .id(id)
        .map(|el| {
            if wrap {
                el.items_stretch().min_h(dp(theme.code_line))
            } else {
                el.h(dp(theme.code_line))
            }
        })
        .line_height(dp(theme.code_line))
        .font_family(theme.diff_font.clone())
        .font_features(theme.diff_features.clone())
        .text_off_scale(theme.code_text)
        .when(last, |el| el.border_b_1().rounded_b(dp(theme.shape.card)))
        .overflow_hidden()
}

/// A few lines of a diff quoted where they're talked about, as a pull request's thread quotes
/// them: numbered and tinted as the diff draws them, long ones wrapping.
pub fn excerpt(lines: &[DiffLine], theme: &Theme) -> gpui::Div {
    excerpt_flat(lines, theme)
        .rounded(dp(theme.shape.card))
        .border_1()
        .border_color(theme.border_subtle)
        .overflow_hidden()
}

/// An [`excerpt`] with no edge of its own, for inside a card.
pub fn excerpt_flat(lines: &[DiffLine], theme: &Theme) -> gpui::Div {
    excerpt_found(lines, |_| Vec::new(), theme)
}

/// As [`excerpt_flat`], with what a search found on each line marked, each match with whether
/// it's the current one.
pub fn excerpt_found(
    lines: &[DiffLine],
    found: impl Fn(usize) -> Vec<(Range<usize>, bool)>,
    theme: &Theme,
) -> gpui::Div {
    let widest = (lines.iter())
        .filter_map(|line| line.new.or(line.old))
        .max();
    let digits = widest.map_or(1, |n| n.to_string().len());
    v_flex()
        .font_family(theme.diff_font.clone())
        .font_features(theme.diff_features.clone())
        .text_off_scale(theme.code_text)
        .line_height(dp(theme.code_line))
        .children(lines.iter().enumerate().map(|(ix, line)| {
            let look = look(line.kind, false, theme);
            let number = match line.kind {
                LineKind::Removed => line.old,
                LineKind::Added | LineKind::Context => line.new,
            };
            h_flex()
                .items_stretch()
                .min_h(dp(theme.code_line))
                .when_some(look.bg, |el, bg| el.bg(bg))
                .child(number_cell(
                    number,
                    digits,
                    &look,
                    None,
                    None,
                    ix + 1 == lines.len(),
                    theme,
                ))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .px(dp(8.))
                        .text_color(theme.foreground)
                        .child(line_text(line, look.emph, found(ix), None, theme)),
                )
        }))
}

/// An [`excerpt`] laid out as the diff pane lays out its lines, so a preview of the diff's
/// settings shows them: long lines wrapping or cut off at the edge, and the old lines beside
/// the new ones when `split`.
pub fn excerpt_as(lines: &[DiffLine], wrap: bool, split: bool, theme: &Theme) -> gpui::Div {
    let widest = (lines.iter())
        .filter_map(|line| line.new.or(line.old))
        .max();
    let digits = widest.map_or(1, |n| n.to_string().len());
    let half = |line: Option<&DiffLine>, corner: bool| {
        let Some(line) = line else {
            return (div().flex_1().min_w_0().self_stretch()).bg(pattern_slash(
                theme.border_subtle,
                1.,
                6.,
            ));
        };
        let look = look(line.kind, false, theme);
        let number = match line.kind {
            LineKind::Removed => line.old,
            LineKind::Added | LineKind::Context => line.new,
        };
        h_flex()
            .flex_1()
            .min_w_0()
            .items_stretch()
            .min_h(dp(theme.code_line))
            .when_some(look.bg, |el, bg| el.bg(bg))
            .child(number_cell(
                number, digits, &look, None, None, corner, theme,
            ))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .px(dp(8.))
                    .text_color(theme.foreground)
                    .when(!wrap, |el| el.whitespace_nowrap().overflow_hidden())
                    .child(line_text(line, look.emph, Vec::new(), None, theme)),
            )
    };
    let rows: Vec<gpui::Div> = match split {
        true => {
            let pairs = pair_lines(lines);
            let count = pairs.len();
            (pairs.into_iter().enumerate())
                .map(|(ix, (old, new))| {
                    let last = ix + 1 == count;
                    h_flex()
                        .items_stretch()
                        .child(half(old.and_then(|ix| lines.get(ix)), last))
                        .child(
                            div()
                                .flex_none()
                                .w(fixed(1.))
                                .self_stretch()
                                .bg(theme.border_subtle),
                        )
                        .child(half(new.and_then(|ix| lines.get(ix)), false))
                })
                .collect()
        }
        false => (lines.iter().enumerate())
            .map(|(ix, line)| {
                h_flex()
                    .items_stretch()
                    .child(half(Some(line), ix + 1 == lines.len()))
            })
            .collect(),
    };
    v_flex()
        .font_family(theme.diff_font.clone())
        .font_features(theme.diff_features.clone())
        .text_off_scale(theme.code_text)
        .line_height(dp(theme.code_line))
        .rounded(dp(theme.shape.card))
        .border_1()
        .border_color(theme.border_subtle)
        .overflow_hidden()
        .children(rows)
}

/// Where in `text`, `line`'s, the pointer is, once the text has been laid out.
pub(super) fn pointed_at(
    text: &StyledText,
    line: &DiffLine,
) -> impl Fn(Point<Pixels>) -> usize + use<> {
    let (layout, chars) = (text.layout().clone(), line.text.clone());
    move |position| text_index(&layout, &chars, position)
}

/// `el`, a line or its side, with the pointer selecting its text, where `at` says it is in it.
pub(super) fn selectable<E: InteractiveElement + ParentElement>(
    el: E,
    LineSelect { down, drag, follow }: LineSelect,
    at: impl Fn(Point<Pixels>) -> usize + 'static,
) -> E {
    let at = Rc::new(at);
    let (at_down, at_drag, on_drag) = (at.clone(), at.clone(), drag.clone());
    el.on_mouse_down(MouseButton::Left, move |event, window, cx| {
        down(at_down(event.position), event, window, cx)
    })
    .on_mouse_move(move |event, window, cx| {
        if event.pressed_button == Some(MouseButton::Left) {
            on_drag(at_drag(event.position), window, cx)
        }
    })
    // Where the text is shows only once it's laid out, and a change while painting is
    // dropped, so the selection moves as the next frame starts.
    .children(follow.map(|follow| {
        canvas(
            |_, _, _| {},
            move |bounds, _, window, _| {
                if (bounds.top()..bounds.bottom()).contains(&follow.y) {
                    let (ix, drag) = (at(follow), drag.clone());
                    window.on_next_frame(move |window, cx| drag(ix, window, cx));
                }
            },
        )
        .absolute()
        .size_full()
    }))
}

/// A line of the diff inside its file's card, numbered on the old side for a removal and the
/// new for the rest. `place` is the line's file, hunk and index in the hunk, which tell rows
/// apart.
pub fn line_row(
    line: &DiffLine,
    place: (usize, usize, usize),
    last: bool,
    theme: &Theme,
    layout: &Layout,
    decor: LineDecor,
) -> AnyElement {
    let LineDecor {
        excluded,
        toggle,
        select,
        selected,
        found,
        gutter,
    } = decor;
    let outline = gutter.as_ref().and_then(|gutter| gutter.outline);
    let id = row_id(place);
    let look = look(line.kind, layout.plain, theme);
    let number = match line.kind {
        LineKind::Removed => line.old,
        LineKind::Added | LineKind::Context => line.new,
    };
    let text = line_text(line, look.emph, found, selected, theme);
    let at = pointed_at(&text, line);
    line_card(("diff-line", id).into(), last, layout, theme)
        .role(Role::Label)
        .aria_label(SharedString::from(line.text.clone()))
        .aria_description(match line.kind {
            LineKind::Added => "added",
            LineKind::Removed => "removed",
            LineKind::Context => "unchanged",
        })
        .group(LINE_GROUP)
        .when_some(look.bg, |el, bg| el.bg(bg))
        .child(number_cell(
            number,
            layout.digits,
            &look,
            toggle,
            gutter,
            last,
            theme,
        ))
        .child(text_cell(
            ("line-text", id).into(),
            text,
            layout.wrap,
            &layout.sideways[1],
            theme,
        ))
        .when_some(outline, |el, edges| {
            el.relative().child(outline_box(edges, theme))
        })
        .when_some(select, |el, select| {
            selectable(el.cursor(CursorStyle::IBeam), select, at)
        })
        .when(excluded, |el| el.opacity(0.45))
        .into_any_element()
}

/// An unchanged line of a file shown whole, from the file's new side, at `new`; split, on
/// both sides, at `old` and `new`, each with its half of what the owner adds.
pub fn context_row(
    line: &DiffLine,
    file: usize,
    (old, new): (u32, u32),
    last: bool,
    theme: &Theme,
    layout: &Layout,
    halves: [LineDecor; 2],
) -> AnyElement {
    // Apart from the hunks' lines, which number their hunk below 2^20.
    let place = (file, 0xfffff, new as usize);
    if layout.split {
        let sides = [Some((line, Some(old))), Some((line, Some(new)))];
        return pair_row(sides, halves, place, last, theme, layout);
    }
    let [_, decor] = halves;
    line_row(line, place, last, theme, layout, decor)
}

/// A side-by-side row: a line from the old side on the left and one from the new on the
/// right, each with its number on that side, and what the owner adds to it. `place` tells rows
/// apart, as for [`line_row`].
pub fn pair_row(
    [left, right]: [Option<(&DiffLine, Option<u32>)>; 2],
    [left_half, right_half]: [LineDecor; 2],
    place: (usize, usize, usize),
    last: bool,
    theme: &Theme,
    layout: &Layout,
) -> AnyElement {
    let id = row_id(place);
    let wrap = layout.wrap;
    let side = |line: Option<(&DiffLine, Option<u32>)>,
                half: LineDecor,
                sideways: &Sideways,
                name: &'static str,
                corner: bool| {
        let Some((line, number)) = line else {
            // Nothing on this side: a hatched gap the other side's lines line up against.
            // It stretches rather than taking `h_full`: a wrapped row sets only a minimum
            // height, so a share of its height comes to nothing.
            // A selection passes over it, and a press on it starts one.
            return (div().flex_1().min_w_0().self_stretch())
                .bg(pattern_slash(theme.border_subtle, 1., 6.))
                .when_some(half.select, |el, select| selectable(el, select, |_| 0));
        };
        let look = look(line.kind, layout.plain, theme);
        let text = line_text(line, look.emph, half.found, half.selected, theme);
        let at = pointed_at(&text, line);
        let outline = half.gutter.as_ref().and_then(|gutter| gutter.outline);
        h_flex()
            .group(LINE_GROUP)
            .relative()
            .flex_1()
            .min_w_0()
            .when(wrap, |el| el.items_stretch())
            .when_some(look.bg, |el, bg| el.bg(bg))
            .child(number_cell(
                number,
                layout.digits,
                &look,
                half.toggle,
                half.gutter,
                corner,
                theme,
            ))
            .child(text_cell((name, id).into(), text, wrap, sideways, theme))
            .when_some(half.select, |el, select| {
                selectable(el.cursor(CursorStyle::IBeam), select, at)
            })
            .when(half.excluded, |el| el.opacity(0.45))
            .when_some(outline, |el, edges| el.child(outline_box(edges, theme)))
    };
    let [old_side, new_side] = &layout.sideways;
    // GPUI clips to the card's bounds, not its rounded corners, so the sides of its last row
    // round their ground to the curve inside its border.
    let (left, right) = (
        side(left, left_half, old_side, "pair-left-text", last),
        side(right, right_half, new_side, "pair-right-text", false),
    );
    line_card(("diff-pair", id).into(), last, layout, theme)
        .child(left.when(last, |el| el.rounded_bl(dp(theme.shape.card - 1.))))
        .child(
            div()
                .flex_none()
                .w(fixed(1.))
                .self_stretch()
                .bg(theme.border_subtle),
        )
        .child(right.when(last, |el| el.rounded_br(dp(theme.shape.card - 1.))))
        .into_any_element()
}

/// Whether the outline around the `taken` lines has a top and a bottom edge at row `ix`, on
/// `side` of it: where the row above or below shows none of them on that side. None when the
/// row's own line there isn't taken.
pub fn outline_edges(
    rows: &[DiffRow],
    ix: usize,
    side: usize,
    taken: impl Fn((usize, usize, usize)) -> bool,
) -> Option<(bool, bool)> {
    let taken_at = |ix: usize| {
        (rows.get(ix))
            .and_then(|row| row.line_on(side))
            .is_some_and(&taken)
    };
    taken_at(ix).then(|| (ix == 0 || !taken_at(ix - 1), !taken_at(ix + 1)))
}

/// A dashed box over a line, part of what the grip under the pointer takes: closed at the
/// top where that starts and at the bottom where it ends.
fn outline_box((top, bottom): (bool, bool), theme: &Theme) -> gpui::Div {
    div()
        .absolute()
        .inset_0()
        .border_dashed()
        .border_color(theme.primary_text)
        .border_l_1()
        .border_r_1()
        .when(top, |el| el.border_t_1())
        .when(bottom, |el| el.border_b_1())
}

/// The scopes a hunk names, as a breadcrumb that keeps the innermost one readable, `on` a
/// solid selection. None when it names none.
fn scopes(scope: &[String], on: bool, theme: &Theme) -> Option<AnyElement> {
    let (inner, outer) = scope.split_last()?;
    let breadcrumb = h_flex()
        .flex_1()
        .min_w_0()
        .gap(dp(6.))
        .overflow_hidden()
        .font_family(theme.diff_font.clone())
        .font_features(theme.diff_features.clone())
        .children(outer.iter().map(|scope| {
            h_flex()
                .flex_shrink(1.)
                .min_w_0()
                .gap(dp(6.))
                .text_color(if on {
                    theme.inverse_muted_foreground
                } else {
                    theme.subtle_foreground
                })
                .child(div().min_w_0().truncate().child(scope.clone()))
                .child("›")
        }))
        .child(
            div()
                .flex_none()
                .text_color(if on {
                    theme.inverse_foreground
                } else {
                    theme.foreground
                })
                .child(inner.clone()),
        );
    Some(breadcrumb.into_any_element())
}

/// A highlight that only colours the ground behind the text.
fn ground(color: Hsla) -> HighlightStyle {
    HighlightStyle {
        background_color: Some(color),
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::DiffRow::{Context, File, Gap, Line, Note, Pair};
    use super::{MOVING_ROWS, moving_rows, outline_edges, pair_lines};
    use crate::backend::{DiffLine, LineKind};

    #[test]
    fn a_moving_file_keeps_the_rows_after_those_it_leaves_out() {
        let line = |file, line| Line {
            file,
            hunk: 0,
            line,
        };
        let file = |ix: usize| {
            let lines = (0..MOVING_ROWS + 10).map(move |n| line(ix, n));
            std::iter::once(File(ix)).chain(lines).chain([Gap])
        };
        let rows: Vec<_> = file(0).chain(file(1)).collect();
        let kept = moving_rows(rows, |file| (file == 0).then_some(3));
        let first: Vec<_> = kept.iter().take_while(|row| **row != Gap).collect();
        assert_eq!(
            (first.get(1), first.len()),
            (Some(&&line(0, 3)), MOVING_ROWS + 1),
            "the file moving keeps its header and the rows that move, from the fourth"
        );
        assert_eq!(
            kept.len(),
            first.len() + 1 + MOVING_ROWS + 12,
            "the file at rest keeps every row"
        );
    }

    #[test]
    fn same_place_finds_a_row_again_after_a_rebuild_or_in_the_other_layout() {
        let line = |line| Line {
            file: 1,
            hunk: 2,
            line,
        };
        let pair = |left, right| Pair {
            file: 1,
            hunk: 2,
            left,
            right,
        };
        let context = |old, new| Context { file: 1, old, new };
        let same = [
            (pair(Some(4), None), pair(Some(4), None)),
            // A removed line on the left of its pair, an added one on the right, either way round.
            (line(4), pair(Some(4), Some(6))),
            (line(6), pair(Some(4), Some(6))),
            (pair(Some(4), Some(6)), line(6)),
            // An unchanged line by its new-side number, as the hunks above move its old one.
            (context(9, 12), context(7, 12)),
            (File(1), File(1)),
            (Note(1), Note(1)),
        ];
        for (a, b) in same {
            assert!(a.same_place(b), "{a:?} shows what {b:?} showed");
        }
        let in_other_hunk = Pair {
            file: 1,
            hunk: 3,
            left: Some(4),
            right: None,
        };
        let in_other_file = Context {
            file: 2,
            old: 9,
            new: 12,
        };
        let different = [
            (line(4), line(5)),
            (pair(Some(4), Some(6)), pair(Some(4), None)),
            (pair(Some(4), Some(6)), line(5)),
            (line(4), in_other_hunk),
            (context(9, 12), context(9, 13)),
            (context(9, 12), in_other_file),
            // An unchanged line of a file shown whole is no hunk's line.
            (context(4, 4), line(4)),
            (File(1), File(2)),
            (Gap, File(1)),
        ];
        for (a, b) in different {
            assert!(!a.same_place(b), "{a:?} shows something other than {b:?}");
        }
    }

    #[test]
    fn what_a_grip_takes_is_outlined_on_each_side_of_its_own() {
        let (file, hunk) = (0, 0);
        let pair = |left, right| Pair {
            file,
            hunk,
            left,
            right,
        };
        // Three removals beside two additions, between unchanged lines.
        let split = [
            pair(Some(0), Some(0)),
            pair(Some(1), Some(4)),
            pair(Some(2), Some(5)),
            pair(Some(3), None),
            pair(Some(6), Some(6)),
        ];
        let run = |(_, _, line): (usize, usize, usize)| (1..=5).contains(&line);
        let edges = |side| [0, 1, 2, 3, 4].map(|ix| outline_edges(&split, ix, side, run));
        assert_eq!(
            edges(0),
            [
                None,
                Some((true, false)),
                Some((false, false)),
                Some((false, true)),
                None
            ],
            "the removals are closed at the bottom"
        );
        assert_eq!(
            edges(1),
            [None, Some((true, false)), Some((false, true)), None, None],
            "the additions are closed at the top, and end above the gap"
        );

        let unified = [0, 1, 2, 3, 4, 5, 6].map(|line| Line { file, hunk, line });
        assert_eq!(
            [1, 3, 4, 5].map(|ix| outline_edges(&unified, ix, 1, run)),
            [
                Some((true, false)),
                Some((false, false)),
                Some((false, false)),
                Some((false, true))
            ],
            "one below the other, they're in one box"
        );
    }

    #[test]
    fn pairs_removals_with_the_additions_after_them() {
        let lines: Vec<DiffLine> = [
            LineKind::Context,
            LineKind::Removed,
            LineKind::Removed,
            LineKind::Added,
            LineKind::Context,
            LineKind::Added,
        ]
        .into_iter()
        .map(|kind| DiffLine::new(kind, None, None, ""))
        .collect();
        assert_eq!(
            pair_lines(&lines),
            vec![
                (Some(0), Some(0)),
                (Some(1), Some(3)),
                (Some(2), None),
                (Some(4), Some(4)),
                (None, Some(5)),
            ],
            "the first removal faces the addition, the second has nothing opposite, and a \
             lone addition faces a gap"
        );
    }
}

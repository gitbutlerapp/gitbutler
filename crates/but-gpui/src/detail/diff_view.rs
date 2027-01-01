//! The diff column: every changed file as a card, built row by row so only what's on
//! screen is laid out.

use std::borrow::Cow;
use std::cell::Cell;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use gpui::{
    Action, AnyElement, App, Bounds, ClickEvent, Context, CursorStyle, DispatchPhase, Div, Entity,
    HitboxBehavior, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, Pixels, Point,
    ScrollDelta, ScrollEvent, ScrollHandle, SharedString, Stateful, Subscription, WeakEntity,
    Window, anchored, canvas, deferred, div, list, point, prelude::*, relative,
};

use super::blame::Blamed;
use super::composer::LinePress;
use super::file_list::At;
use super::find::Spot;
use super::lines::Pick;
use super::{
    Copied, Cursor, Detail, Entry, FILES_POPOVER_DELAY, FileLines, FoldRows, Glide, LoadedDiff,
    Stop, TextPoint, ToggleFiles, TogglePlainLines, ToggleSplit, ToggleWrap,
};
use crate::backend::{
    self, Branch, ChangeKind, DiffBody, DiffLine, DiffSource, Drawing, FileDiff, HunkKey, Lane,
    LineKind, PushState, Workspace,
};
use crate::overlays::{MenuItem, has_keys};
use crate::state::{Part, Prefs, ProjectId, Selection};
use crate::theme::{Theme, tokens};
use crate::transfer::{Changes, Dragged};
use crate::ui::Text;
use crate::ui::change_marks::{RAIL, change_marks};
use crate::ui::conflict::{self, Selecting};
use crate::ui::diff::{self, DiffRow, HeaderDecor, LineDecor, LineSelect};
use crate::ui::diff_stats;
use crate::ui::fold::{MOVING_ROWS, clipped, curtain};
use crate::ui::illustration::Illustration;
use crate::ui::image_diff::image_diff;
use crate::ui::scrollbar::{Scroll, scrollbar, shown_scrollbar};
use crate::ui::{
    Icon, Tooltip, blink_once, checkbox, commit_title, count_badge, dp, empty_state, fixed, h_flex,
    icon, icon_button, icon_toggle, segmented, selected_part, shortcut, small_icon, toggle_group,
    v_flex,
};

/// The diff, drawn by a view of its own over the space [`Detail`] leaves for it. A scrolled
/// list notifies the view that drew it, and GPUI draws everything inside a notified view again,
/// so as part of `Detail` every scroll frame laid out the file list too.
pub struct DiffPane {
    detail: WeakEntity<Detail>,
    /// The files of the diff drawn last. Another diff is drawn a frame after the rest of the
    /// detail, so the new file list and the new diff don't share one frame's budget.
    shown: Option<Arc<Vec<FileDiff>>>,
    /// Waiting for that frame: until it comes, what changes is drawn then.
    deferred: bool,
    /// Where the diff was scrolled to when drawn last. gpui settles a scroll asked for past
    /// the end only as it lays the list out, after the sticky header was worked out, so
    /// a change draws once more.
    top: (usize, Pixels),
    _observe: Subscription,
}

impl DiffPane {
    pub fn new(detail: &Entity<Detail>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self {
            detail: detail.downgrade(),
            shown: None,
            deferred: false,
            top: (0, Pixels::ZERO),
            // Whatever changes the detail can change the diff; scrolling only notifies this.
            _observe: cx.observe_in(detail, window, |this, detail, window, cx| {
                if this.deferred {
                    return;
                }
                let files = (detail.read(cx).diff.as_ref()).map(|diff| diff.files.clone());
                if this.shown.as_ref().map(Arc::as_ptr) == files.as_ref().map(Arc::as_ptr) {
                    return cx.notify();
                }
                this.shown = files;
                this.deferred = true;
                // GPUI runs these as a frame starts, before drawing it: the outer one runs
                // as the detail's frame starts and puts the diff in the frame after.
                let pane = cx.entity().downgrade();
                window.on_next_frame(move |window, _| {
                    window.on_next_frame(move |_, cx| {
                        (pane.update(cx, |this, cx| {
                            this.deferred = false;
                            cx.notify()
                        }))
                        .ok();
                    })
                });
            }),
        }
    }
}

/// How much of a diff row shows while its file folds or unfolds, whether it's on its way out,
/// and where among its file's moving rows to keep how tall it's drawn.
struct FoldClip {
    height: Pixels,
    closing: bool,
    heights: Rc<[Cell<Pixels>]>,
    at: usize,
}

impl Render for DiffPane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::get(cx).clone();
        let drawn = self.detail.update(cx, |detail, cx| {
            detail.follow_alone(cx);
            detail.follow_folds(window, cx);
            detail.follow_glide(window, cx);
            detail.follow_scroll(cx);
            detail.follow_drag(window, cx);
            let top = detail.list.logical_scroll_top();
            (
                (top.item_ix, top.offset_in_item),
                detail.focus.clone(),
                detail.render_diff_tools(&theme, cx),
                detail.render_diff(window, &theme, cx),
                detail.render_find(window, &theme, cx),
            )
        });
        let Ok((top, focus, tools, diff, find)) = drawn else {
            return v_flex();
        };
        if top != self.top {
            self.top = top;
            window.request_animation_frame();
        }
        // A press in the diff, as on its scrollbar, stops a glide, which would move the diff
        // from under the pointer.
        let stop_glide = self.detail.clone();
        // The file list's resizer lies over the diff's edge, and claims its presses before the
        // diff hears of them. The diff's own controls prevent the default only after.
        let on_resizer = Rc::new(Cell::new(false));
        let claimed = on_resizer.clone();
        v_flex()
            .size_full()
            .capture_any_mouse_down(move |_, window, cx| {
                claimed.set(window.default_prevented());
                (stop_glide.update(cx, |detail, _| detail.glide = None)).ok();
            })
            // Keys go to the detail, as when the diff was drawn inside it.
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                if !on_resizer.get() {
                    window.focus(&focus, cx)
                }
            })
            .children(tools)
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .relative()
                    .child(diff)
                    .children(find),
            )
    }
}

impl Detail {
    /// `file`'s lines, while it's shown whole and they were read for its patch as it is now.
    /// Until they're read again after an edit, the file shows only its hunks.
    pub(super) fn whole_lines(&self, file: &FileDiff) -> Option<&FileLines> {
        match self.whole.get(&file.file.path) {
            Some(Some(lines)) if lines.0 == file.fingerprint => Some(lines),
            _ => None,
        }
    }

    /// What hunk `hunk` of `file`'s box says: how many lines before it are left out, unless
    /// the file shown whole has them above, and the scopes it names.
    fn hunk_title<'a>(&self, file: &'a FileDiff, hunk: usize) -> (u32, &'a [String]) {
        let (hunks, whole) = (file.hunks(), self.whole_lines(file).is_some());
        let unmodified = if whole {
            0
        } else {
            diff::unmodified_before(hunks, hunk)
        };
        // As `diff::rows` leaves a scope's lines out among conflicts.
        let around = whole || file.conflicts().is_empty();
        let named = diff::named_scopes(hunks, hunk, unmodified, around);
        (unmodified, named)
    }

    /// Whether hunk `hunk` of `file` goes without a box: nothing before it is left out, so the
    /// row above runs straight on into its lines, as in a file shown whole. Not in the
    /// composer, where the box holds its checkbox.
    pub(super) fn boxless(&self, file: &FileDiff, hunk: usize) -> bool {
        !self.composes() && self.hunk_title(file, hunk).0 == 0
    }

    /// The file and hunk whose changes `row` shows part of: the lines from the hunk's first
    /// change to its last, the unchanged ones between them too, but not those around them.
    pub(super) fn changes_at(&self, row: DiffRow) -> Option<(usize, usize)> {
        let (file, hunk, lines) = match row {
            DiffRow::Line { file, hunk, line } => (file, hunk, [Some(line), None]),
            DiffRow::Pair {
                file,
                hunk,
                left,
                right,
            } => (file, hunk, [left, right]),
            _ => return None,
        };
        let hunk_lines = &self
            .diff
            .as_ref()?
            .files
            .get(file)?
            .hunks()
            .get(hunk)?
            .lines;
        let changed = |line: &DiffLine| line.kind != LineKind::Context;
        let changes =
            hunk_lines.iter().position(changed)?..=hunk_lines.iter().rposition(changed)?;
        (lines.into_iter().flatten())
            .any(|line| changes.contains(&line))
            .then_some((file, hunk))
    }

    /// What the cursor stops on at row `row`, showing `entry`: a file's header, the box above a
    /// hunk where it has one, and the first row of a hunk's changes.
    pub(super) fn stop_at(&self, row: usize, entry: DiffRow) -> Option<Stop> {
        match entry {
            DiffRow::Message => Some(Stop::Message),
            DiffRow::File(_) => Some(Stop::File),
            DiffRow::Hunk { file, hunk } => {
                let file_diff = self.diff.as_ref()?.files.get(file)?;
                (!self.boxless(file_diff, hunk)).then_some(Stop::Gap(hunk))
            }
            _ => {
                let changes = self.changes_at(entry)?;
                let above = row
                    .checked_sub(1)
                    .and_then(|row| self.diff.as_ref()?.rows.get(row));
                (above.and_then(|above| self.changes_at(*above)) != Some(changes))
                    .then_some(Stop::Hunk(changes.1))
            }
        }
    }

    /// The rows, first and last, that the keys bring into view with the cursor on `cursor`:
    /// its file's card; a hunk's lines, the unchanged ones around its changes too; or the box
    /// above a hunk with the hunk's lines under it.
    pub(super) fn extent(&self, cursor: Cursor) -> Option<(usize, usize)> {
        let rows = &self.diff.as_ref()?.rows;
        let file = cursor.file;
        let in_hunk = |hunk| {
            move |row: &DiffRow| match *row {
                DiffRow::Line {
                    file: f, hunk: h, ..
                }
                | DiffRow::Pair {
                    file: f, hunk: h, ..
                } => (f, h) == (file, hunk),
                _ => false,
            }
        };
        match cursor.at {
            Stop::Message => {
                let row = rows.iter().position(|row| *row == DiffRow::Message)?;
                Some((row, row))
            }
            Stop::File => {
                let first = rows.iter().position(|row| *row == DiffRow::File(file))?;
                let card = (rows.iter().skip(first)).take_while(|row| **row != DiffRow::Gap);
                Some((first, first + card.count().saturating_sub(1)))
            }
            Stop::Gap(hunk) => {
                let first = rows
                    .iter()
                    .position(|row| *row == DiffRow::Hunk { file, hunk })?;
                Some((first, rows.iter().rposition(in_hunk(hunk)).unwrap_or(first)))
            }
            Stop::Hunk(hunk) => Some((
                rows.iter().position(in_hunk(hunk))?,
                rows.iter().rposition(in_hunk(hunk))?,
            )),
        }
    }

    /// Whether `row` shows part of the changes of the hunk the cursor is on, which carry the
    /// cursor's tab and tint.
    fn marks(&self, row: DiffRow) -> bool {
        self.changes_at(row)
            .is_some_and(|(file, hunk)| self.cursor == Cursor::on_hunk(file, hunk))
    }

    /// Which blink row `ix`, showing `row`, is in while what y copied blinks: the selected
    /// text's rows, or while the diff has the keys, the changes of the hunk the cursor is on.
    /// With the side that blinks, where `split` shows two and the text is on one.
    fn blinks_at(
        &self,
        ix: usize,
        row: DiffRow,
        solid: bool,
        split: bool,
    ) -> Option<(usize, Option<usize>)> {
        let text = self
            .selected_in_row(ix)
            .and_then(|_| self.blink(Copied::Text));
        let hunk = || (solid && self.marks(row)).then(|| self.blink(Copied::Cursor));
        text.map(|n| (n, split.then_some(self.text_side)))
            .or_else(|| Some((hunk().flatten()?, None)))
    }

    /// The text that can be selected at `row`: its line's, or all the lines kept of a conflict,
    /// which one row draws.
    fn text_at(&self, row: usize) -> Option<Cow<'_, str>> {
        let diff = self.diff.as_ref()?;
        match *diff.rows.get(row)? {
            DiffRow::Conflict {
                file,
                conflict,
                part,
            } => {
                let file = diff.files.get(file)?;
                let found = file.conflicts().get(conflict)?;
                let kept =
                    (part == conflict::Part::Result).then(|| self.kept(&file.file.path, found));
                conflict::text(found, part, kept.flatten().as_ref())
            }
            _ => Some(Cow::Borrowed(self.line_at(row)?.text.as_ref())),
        }
    }

    /// The line at `row`, side by side the one on the side text is selected on.
    fn line_at(&self, row: usize) -> Option<&DiffLine> {
        let diff = self.diff.as_ref()?;
        self.line_of(match *diff.rows.get(row)? {
            DiffRow::Conflict {
                file,
                conflict,
                part,
            } => {
                let found = diff.files.get(file)?.conflicts().get(conflict)?;
                return conflict::line(found, part);
            }
            DiffRow::Pair {
                file,
                hunk,
                left,
                right,
            } => DiffRow::Line {
                file,
                hunk,
                line: (*[left, right].get(self.text_side)?)?,
            },
            row => row,
        })
    }

    pub(super) fn line_of(&self, row: DiffRow) -> Option<&DiffLine> {
        let diff = self.diff.as_ref()?;
        match row {
            DiffRow::Line {
                file, hunk, line, ..
            } => diff.files.get(file)?.hunks().get(hunk)?.lines.get(line),
            // An unchanged line, from its new side: of the file shown whole, or else of the
            // scope a hunk shows around it.
            DiffRow::Context { file, new, .. } => {
                let file = diff.files.get(file)?;
                match self.whole_lines(file) {
                    Some((_, lines, _)) => lines.get((new as usize).checked_sub(1)?),
                    None => (file.hunks().iter())
                        .flat_map(|hunk| hunk.lead.iter().chain(&hunk.tail))
                        .find(|line| line.new == Some(new)),
                }
            }
            _ => None,
        }
    }

    /// How `file`'s rows lay out with `prefs`. Its numbers fit its last hunk's, or with the
    /// file shown whole, its length on either side. Its lines scroll sideways on each side,
    /// or unified, both sides as one.
    fn layout(&self, file: &FileDiff, prefs: &Prefs) -> diff::Layout {
        let mut layout = diff::Layout {
            wrap: prefs.wrap,
            plain: prefs.plain_lines,
            split: prefs.split,
            flat: self.single_file_shown(),
            ..Default::default()
        };
        let DiffBody::Hunks {
            hunks,
            added,
            removed,
            widest,
            ..
        } = &file.body
        else {
            return layout;
        };
        // The highest line number shown, from the last hunk's header and the scope's lines
        // after it, not a scan of its lines on every row drawn.
        let last = hunks.last().map_or(0, |hunk| {
            let h = hunk.key.0;
            (h.old_start + h.old_lines)
                .max(h.new_start + h.new_lines)
                .saturating_sub(1)
                + hunk.tail.len() as u32
        });
        let (length, whole_columns) = match self.whole_lines(file) {
            Some((_, lines, columns)) => {
                let new = lines.len() as u32;
                (new.max((new + removed).saturating_sub(*added)), *columns)
            }
            None => (0, 0),
        };
        layout.digits = last.max(length).to_string().len();
        let columns = widest.map(|side| side.max(whole_columns));
        let [old, new] = self
            .sideways
            .get(&file.file.path)
            .cloned()
            .unwrap_or_default();
        let sideways = |scroll, columns| diff::Sideways { scroll, columns };
        layout.sideways = match prefs.split {
            true => [sideways(old, columns[0]), sideways(new, columns[1])],
            false => {
                let both = sideways(new, columns[0].max(columns[1]));
                [both.clone(), both]
            }
        };
        layout
    }

    /// The selection in order, unless it's empty.
    fn text_range(&self) -> Option<(TextPoint, TextPoint)> {
        let (anchor, head) = self.text_selection?;
        let (start, end) = if anchor <= head {
            (anchor, head)
        } else {
            (head, anchor)
        };
        (start != end).then_some((start, end))
    }

    fn selected_in_row(&self, row: usize) -> Option<Range<usize>> {
        let range = self.text_range()?;
        // Most rows are outside it, and a conflict's text is put together to be read.
        if !(range.0.0..=range.1.0).contains(&row) {
            return None;
        }
        selected_part(&self.text_at(row)?, row, range)
    }

    /// What selecting text adds to the line at row `ix` on `side`.
    fn text_decor(&self, ix: usize, side: usize, entity: WeakEntity<Self>) -> LineDecor {
        LineDecor {
            select: Some(line_select(ix, Some(side), entity, self.follow)),
            selected: self.selected_in_row(ix).filter(|_| self.text_side == side),
            ..Default::default()
        }
    }

    /// The selected text, one line per diff line, without the `+` and `-` signs.
    pub fn selected_text(&self) -> Option<String> {
        let (start, end) = self.text_range()?;
        let lines: Vec<String> = (start.0..=end.0)
            .filter_map(|row| {
                let text = self.text_at(row)?;
                let part = selected_part(&text, row, (start, end)).unwrap_or(0..0);
                text.get(part).map(str::to_owned)
            })
            .collect();
        Some(lines.join("\n"))
    }

    /// The pointer went down on a line, on `side`: start selecting there, take the word on a
    /// double click and the line on a triple, or reach to it with shift held.
    fn start_text_selection(
        &mut self,
        at: TextPoint,
        side: usize,
        clicks: usize,
        extend: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let row = at.0;
        let old = self.text_selection.filter(|_| self.text_side == side);
        self.text_side = side;
        let text = self.text_at(row).unwrap_or_default();
        let selection = match clicks {
            // What's kept of a conflict is several lines in one row.
            3.. => {
                let line = line_around(&text, at.1);
                ((row, line.start), (row, line.end))
            }
            _ => pressed(old, at, &text, clicks, extend),
        };
        self.text_selection = Some(selection);
        self.selecting = true;
        // The keys then act on what was pressed: its hunk, or an unchanged line's file.
        let cursor = match (self.diff.as_ref()).and_then(|diff| diff.rows.get(row)) {
            Some(&(DiffRow::Line { file, hunk, .. } | DiffRow::Pair { file, hunk, .. })) => {
                Some(Cursor::on_hunk(file, hunk))
            }
            Some(&(DiffRow::Context { file, .. } | DiffRow::Conflict { file, .. })) => {
                Some(Cursor::on_file(file))
            }
            _ => None,
        };
        if let Some(cursor) = cursor {
            self.cursor = cursor;
        }
        window.focus(&self.focus, cx);
        cx.notify();
    }

    /// The side a press at `position` selects on, on a row that spans both, as a conflict's do:
    /// with the sides beside each other, the one it's over, or with `extend`, the selection's.
    fn side_pressed(&self, position: Point<Pixels>, extend: bool, cx: &App) -> usize {
        if !self.store.read(cx).prefs.split {
            return 1;
        }
        if extend && self.text_selection.is_some() {
            return self.text_side;
        }
        usize::from(position.x >= self.list.viewport_bounds().center().x)
    }

    fn drag_text_selection(&mut self, at: TextPoint, side: usize, cx: &mut Context<Self>) {
        if let (true, Some((_, head))) = (self.selecting, &mut self.text_selection)
            && self.text_side == side
            && *head != at
        {
            *head = at;
            cx.notify();
        }
    }

    /// Where a drag selects text without scrolling: the diff's height, and the width the
    /// lines of the selection end's file show their text in, on its side, with the scroll that
    /// moves that text sideways unless it wraps. Lines that span both sides, as `spans` says,
    /// scroll as the new one.
    fn drag_area(&self, spans: bool, cx: &App) -> Option<(Bounds<Pixels>, Option<ScrollHandle>)> {
        let (_, (row, _)) = self.text_selection?;
        let diff = self.diff.as_ref()?;
        let path = &diff.files.get(diff.rows.get(row)?.file()?)?.file.path;
        let prefs = &self.store.read(cx).prefs;
        let mut area = self.list.viewport_bounds();
        let side = if spans { 1 } else { self.text_side };
        if prefs.split && !spans {
            area.size.width /= 2.;
            area.origin.x += area.size.width * self.text_side as f32;
        }
        let sideways = (self.sideways.get(path))
            .and_then(|sides| sides.get(side).cloned())
            .filter(|_| !prefs.wrap);
        // These are the bounds of the line drawn last. On the new side that can be one that
        // spans both, which starts further left.
        let text = (sideways.as_ref().map(ScrollHandle::bounds))
            .filter(|text| text.size.width > Pixels::ZERO);
        if let Some(text) = text {
            let left = match spans {
                true => area.left(),
                false => area.left().max(text.left()),
            };
            (area.origin.x, area.size.width) = (left, text.right() - left);
        }
        Some((area, sideways))
    }

    /// Whether a drag can select at `row`. Side by side, the line can be missing on its side.
    fn selects_at(&self, row: usize) -> bool {
        let row_at = (self.diff.as_ref()).and_then(|diff| diff.rows.get(row));
        matches!(row_at, Some(DiffRow::Pair { .. })) || self.text_at(row).is_some()
    }

    /// Whether the line level with `pointer` spans both sides, as a conflict's do side by side.
    /// Between lines and past the diff's top or bottom, it's the line the selection ends on.
    fn spans_sides(&self, pointer: Point<Pixels>, cx: &App) -> bool {
        let (Some(diff), Some((_, (end, _)))) = (&self.diff, self.text_selection) else {
            return false;
        };
        let level = (self.list.logical_scroll_top().item_ix..diff.rows.len())
            .map_while(|ix| Some((ix, self.list.bounds_for_item(ix)?)))
            .find(|(_, row)| (row.top()..row.bottom()).contains(&pointer.y))
            .filter(|(ix, _)| self.selects_at(*ix))
            .map_or(end, |(ix, _)| ix);
        self.store.read(cx).prefs.split
            && matches!(diff.rows.get(level), Some(DiffRow::Conflict { .. }))
    }

    /// Draw the files folding or unfolding as far as they've got, and once one's there, the
    /// rows it has then: its header alone, or all its lines.
    pub(super) fn follow_folds(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.file_folds.frame() {
            // A file that turned back open gets the rows it left out back above the lines
            // that stayed, which stay where they are.
            let back = self.reopened();
            let moving = &self.file_folds;
            (self.fold_rows).retain(|path, _| moving.openness(path).is_some());
            self.rebuild_rows(cx);
            if let Some((file, left_out, top)) = back
                && let Some(header) = self.row_of(|row| *row == DiffRow::File(file))
            {
                self.glide = None;
                let by = top - self.list.viewport_bounds().top();
                let at = self.place_after((header + 1 + left_out) as f32, -by, cx);
                self.list.scroll_to(self.list_offset(at, cx));
            }
        }
        if !self.file_folds.any() {
            return;
        }
        window.request_animation_frame();
        // How far the diff shows below each header, as last drawn, here, as a row can't ask
        // the list while it draws.
        let (Some(diff), view) = (&self.diff, self.list.viewport_bounds()) else {
            return;
        };
        for (path, rows) in &mut self.fold_rows {
            let file = diff.files.iter().position(|f| f.file.path == *path);
            let header = file
                .and_then(|file| (diff.rows.iter()).position(|row| *row == DiffRow::File(file)));
            rows.room = (header.and_then(|row| self.list.bounds_for_item(row)))
                .map(|header| (view.bottom() - header.bottom()).max(Pixels::ZERO));
        }
    }

    /// The rows under file `file`'s header past the first `passed`, as many as move when it
    /// folds, as tall as they're drawn, or as they're guessed to be before they are.
    pub(super) fn moving_rows_of(&self, file: usize, passed: usize, cx: &App) -> FoldRows {
        let rows = self
            .diff
            .as_ref()
            .map_or(&[][..], |diff| diff.rows.as_slice());
        let heights: Rc<[Cell<Pixels>]> =
            match rows.iter().position(|row| *row == DiffRow::File(file)) {
                Some(header) => (rows.iter().enumerate().skip(header + 1))
                    .take_while(|(_, row)| row.file() == Some(file))
                    .skip(passed)
                    .take(MOVING_ROWS)
                    .map(|(ix, _)| Cell::new(self.row_height(ix, cx)))
                    .collect(),
                None => Rc::new([]),
            };
        FoldRows {
            heights,
            room: None,
            left_out: 0,
        }
    }

    /// Where file `file` closes from, if it's in sight: how many rows under its header it
    /// leaves out, as they're above the diff's top or under its header stuck there, and with
    /// its header stuck there, how far above the top the header goes for the lines left to
    /// stay where they are. None while neither the file's header nor its lines show.
    pub(super) fn close_from(&self, file: usize, cx: &App) -> Option<(usize, Option<Pixels>)> {
        let diff = self.diff.as_ref()?;
        let view = self.list.viewport_bounds();
        let header = (diff.rows.iter()).position(|row| *row == DiffRow::File(file))?;
        if let Some(bounds) = self.list.bounds_for_item(header)
            && bounds.top() >= view.top()
        {
            return (bounds.top() < view.bottom()).then_some((0, None));
        }
        let (stuck, lift) = self.sticky_header(diff, cx)?;
        if stuck != header {
            return None;
        }
        let tall = self.file_header_height(cx);
        // The first line that shows below it, as the rows above the list's top have no place.
        let under = view.top() + tall + lift;
        let from = self.list.logical_scroll_top().item_ix.max(header + 1);
        let (first, line) = (diff.rows.iter().enumerate().skip(from))
            .take_while(|(_, row)| row.file() == Some(file))
            .find_map(|(ix, _)| {
                let line = self.list.bounds_for_item(ix)?;
                (line.bottom() > under).then_some((ix, line))
            })?;
        let above = (view.top() + tall - line.top()).clamp(Pixels::ZERO, tall);
        Some((first - header - 1, Some(above)))
    }

    /// A file that just got back open after leaving rows out: which, how many it left out, and
    /// where the first line it kept is on screen.
    fn reopened(&self) -> Option<(usize, usize, Pixels)> {
        let diff = self.diff.as_ref()?;
        let (path, rows) = (self.fold_rows.iter()).find(|(path, rows)| {
            rows.left_out > 0
                && self.file_folds.openness(path).is_none()
                && !(self.page.files()).is_some_and(|files| files.folded.contains(*path))
        })?;
        let file = (diff.files.iter()).position(|f| f.file.path == *path)?;
        let header = self.row_of(|row| *row == DiffRow::File(file))?;
        let kept = self.list.bounds_for_item(header + 1)?;
        Some((file, rows.left_out, kept.top()))
    }

    /// How much of diff row `ix` shows while its file folds or unfolds, and whether it's on its
    /// way out: the lines under the header move as one curtain, as far as the diff shows them.
    fn fold_clip(&self, ix: usize) -> Option<FoldClip> {
        let diff = self.diff.as_ref()?;
        let row = *diff.rows.get(ix)?;
        let file = match row {
            DiffRow::File(_) => return None,
            row => row.file()?,
        };
        let path = &diff.files.get(file)?.file.path;
        let open = self.file_folds.openness(path)?;
        let FoldRows { heights, room, .. } = self.fold_rows.get(path)?;
        let header = (diff.rows.get(..ix)?.iter()).rposition(|row| *row == DiffRow::File(file))?;
        let at = ix.checked_sub(header + 1)?;
        let sum =
            |heights: &[Cell<Pixels>]| (heights.iter()).fold(0., |sum, h| sum + f32::from(h.get()));
        let (top, extent) = (sum(heights.get(..at)?), sum(heights));
        // Lines below the diff's bottom go or come at once, so what's seen moves all the way.
        let extent = room.map_or(extent, |room| extent.min(f32::from(room)));
        let shown = curtain(open, extent, top, f32::from(heights.get(at)?.get()));
        Some(FoldClip {
            height: Pixels::from(shown),
            closing: self.file_folds.closing(path),
            heights: heights.clone(),
            at,
        })
    }

    /// Scroll a share of the way left to where the keys sent the diff, as each frame draws, by
    /// how long since the last: it sets out quickly and eases in, however often frames come.
    /// Going down, it stops once the diff's end is on screen, as no row can come higher.
    ///
    /// One that reveals what the cursor's on aims afresh each frame, and is done once that's in
    /// view: the rows it passes are drawn as it goes and their heights known, where they were
    /// only guessed at when it set out, as wrapped lines' are short.
    pub(super) fn follow_glide(&mut self, window: &mut Window, cx: &App) {
        let Some(&Glide {
            mut to,
            last,
            reveal,
        }) = self.glide.as_ref()
        else {
            return;
        };
        let at = self.scrolled_to();
        let view = self.list.viewport_bounds();
        let end = (self.diff.as_ref()).map_or(0, |diff| diff.rows.len().saturating_sub(1));
        let end_shown =
            (self.list.bounds_for_item(end)).is_some_and(|item| item.bottom() <= view.bottom());
        if to > at && end_shown {
            self.glide = None;
            return;
        }
        if reveal {
            match self.reveal_target(cx) {
                Some(aim) if (aim - at).abs() > 0.01 => to = aim,
                // In view, or as near as it gets, as against the diff's top.
                _ => {
                    self.glide = None;
                    return;
                }
            }
        }
        let now = Instant::now();
        let share = 1. - (-(now - last).as_secs_f32() / super::GLIDE.as_secs_f32()).exp();
        // Within a hundredth of a row, it's there.
        let next = match (to - at).abs() * (1. - share) < 0.01 {
            true => to,
            false => at + (to - at) * share,
        };
        self.list.scroll_to(self.list_offset(next, cx));
        // A reveal looks again once there, as the rows there are drawn then.
        match next == to && !reveal {
            true => self.glide = None,
            false => {
                self.glide = Some(Glide {
                    to,
                    last: now,
                    reveal,
                });
                window.request_animation_frame();
            }
        }
    }

    /// While a drag selects text past the edge of the diff, scroll toward the pointer, the
    /// faster the further past it is, and again each frame, so holding still keeps it going.
    /// The line level with the pointer then takes the selection's end.
    pub(super) fn follow_drag(&mut self, window: &mut Window, cx: &App) {
        let pointer = window.mouse_position();
        let area = (self.selecting)
            .then(|| self.drag_area(self.spans_sides(pointer, cx), cx))
            .flatten();
        self.follow =
            (area.filter(|(area, _)| !area.contains(&pointer))).and_then(|(area, sideways)| {
                let step = |at: Pixels, start: Pixels, end: Pixels| {
                    let past = if at < start {
                        at - start
                    } else {
                        (at - end).max(Pixels::ZERO)
                    };
                    (past / 4.).clamp(-fixed(40.), fixed(40.))
                };
                let to = |at: Pixels, max: Pixels, by: Pixels| (at + by).clamp(Pixels::ZERO, max);
                let y = -self.list.scroll_px_offset_for_scrollbar().y;
                let max = self.list.max_offset_for_scrollbar().y;
                let by = to(y, max, step(pointer.y, area.top(), area.bottom())) - y;
                self.list.scroll_by(by);
                let mut scrolled = by != Pixels::ZERO;
                if let Some(handle) = sideways {
                    let (offset, max) = (handle.offset(), handle.max_offset().x);
                    let x = to(-offset.x, max, step(pointer.x, area.left(), area.right()));
                    scrolled |= x != -offset.x;
                    handle.set_offset(point(-x, offset.y));
                }
                if scrolled {
                    window.request_animation_frame();
                }
                let inside = area.bottom_right() - point(fixed(1.), fixed(1.));
                let at = pointer.clamp(&area.origin, &inside);
                // The edge can fall on a header, or below the last line, which take no
                // selection, so the line drawn nearest it does.
                let rows = &self.diff.as_ref()?.rows;
                let off =
                    |bounds: Bounds<Pixels>| (bounds.top() - at.y).max(at.y - bounds.bottom());
                let (ix, line) = (self.list.logical_scroll_top().item_ix..rows.len())
                    .map_while(|ix| Some((ix, self.list.bounds_for_item(ix)?)))
                    .take_while(|(_, bounds)| bounds.top() < area.bottom())
                    .filter(|(ix, _)| self.selects_at(*ix))
                    .min_by_key(|(_, bounds)| off(*bounds))?;
                // Half a line in from its edges, as what's kept of a conflict is one row with
                // several lines, under a heading.
                let half = super::code_line(cx) / 2.;
                let heading = match rows.get(ix) {
                    Some(DiffRow::Conflict {
                        part: conflict::Part::Result,
                        ..
                    }) => Theme::get(cx).scaled(conflict::HEADING),
                    _ => Pixels::ZERO,
                };
                let y = (at.y.min(line.bottom() - half)).max(line.top() + heading + half);
                Some(point(at.x, y))
            });
    }

    /// Drop the text selection, the diff's or the pull request's, saying whether there was one
    /// in sight.
    pub fn clear_text_selection(&mut self, cx: &mut Context<Self>) -> bool {
        let had =
            self.text_range().is_some() || (self.over_changes(cx) && self.note_range().is_some());
        self.text_selection = None;
        self.note_selection = None;
        cx.notify();
        had
    }

    fn render_diff(&self, window: &Window, theme: &Theme, cx: &Context<Self>) -> AnyElement {
        let ground = || div().flex_1().min_w_0().h_full().bg(theme.background);
        if let Some(err) = &self.diff_error {
            let message = empty_state(
                Some(Illustration::Papers),
                "Couldn't load the diff",
                err.clone(),
                theme,
                cx,
            );
            return ground().child(message).into_any_element();
        }
        let Some(diff) = self.shown_diff() else {
            // Another machine's branch, until it's here.
            if let Some(Selection::Mesh(project, id, pick)) = &self.selection()
                && !self.loading.is_some()
            {
                let message = self.machine_placeholder(project, id, pick, theme, cx);
                return ground().child(message).into_any_element();
            }
            // Loading is said once the wait is long, as `shown_diff` decides, so a quick read
            // doesn't flash it. Not with `loading_state`: its fade redraws this pane every
            // frame, which would draw the new diff in the same frame as the detail.
            let message = match (self.loading.is_some(), self.nothing_committed(cx)) {
                (true, _) if self.slow_to_load() => {
                    empty_state(None, "Loading diff…", "", theme, cx)
                }
                (false, Some(line)) => empty_state(Some(Illustration::Cactus), "", line, theme, cx),
                _ => empty_state(None, "", "", theme, cx),
            };
            return ground().child(message).into_any_element();
        };
        if let Some(dir) = self.cursor_folder(cx) {
            return self.render_folder_summary(dir, theme, cx);
        }
        let message = diff.rows.first() == Some(&DiffRow::Message);
        if diff.files.is_empty() && !message {
            // A clean worktree is good news, as but.dev greets it; a commit with nothing in
            // it is a list with nothing in it.
            let (drawing, title, detail): (_, _, SharedString) = match diff.key.source {
                DiffSource::Worktree | DiffSource::Linked(_) => (
                    Some(Illustration::Waving),
                    "No uncommitted changes",
                    "Edits show up here as soon as they're saved".into(),
                ),
                // The header above says what it did instead. History compares what's
                // committed, so a discard's files, which restoring brings back, aren't listed.
                DiffSource::Snapshot { .. } => (None, "", "It changed no committed files".into()),
                _ => (Some(Illustration::Cactus), "", self.changes_nothing(cx)),
            };
            return ground()
                .child(empty_state(drawing, title, detail, theme, cx))
                .into_any_element();
        }
        let no_files = !diff.rows.iter().any(|row| matches!(row, DiffRow::File(_)));
        if no_files && !diff.files.is_empty() && self.filtering {
            let filter = self.file_filter.read(cx).text();
            let title = format!("No files match \"{}\"", filter.trim());
            return ground()
                .child(empty_state(
                    Some(Illustration::Papers),
                    title,
                    "Escape shows them all again",
                    theme,
                    cx,
                ))
                .into_any_element();
        }
        let entity = cx.entity().downgrade();
        // A copy of the header of the file at the top, while the file scrolls under it, as a
        // navigator card's top edge holds while its rows pass under it. Once the card's end
        // comes up to it, the card thins from the bottom over the header to nothing, its top
        // edge never cut.
        let header_height = self.file_header_height(cx);
        let flat = self.single_file_shown();
        let sticky = self.sticky_header(diff, cx).map(|(ix, lift)| {
            let height = header_height + lift;
            div()
                .absolute()
                .top_0()
                .left_0()
                .right_0()
                .h(height)
                .overflow_hidden()
                .child(
                    div()
                        .id("sticky-header")
                        .absolute()
                        .top_0()
                        .left_0()
                        .right_0()
                        // The pane's ground, so the lines under it don't show past the header's
                        // rounded corners.
                        .bg(theme.background)
                        .block_mouse_except_scroll()
                        .child(self.render_diff_row(ix, entity.clone(), window, cx)),
                )
                .when(lift < Pixels::ZERO && !flat, |el| {
                    el.children(card_end(height, theme))
                })
        });
        // Beside the marks, the thumb shows where among them the diff is.
        let scroll = Scroll::List(self.list.clone());
        let scrollbar = match diff.marks {
            Some(_) => {
                shown_scrollbar("diff-scrollbar", scroll, theme).map(|bar| bar.into_any_element())
            }
            None => scrollbar("diff-scrollbar", scroll, theme).map(|bar| bar.into_any_element()),
        };
        let marks = (diff.marks.clone()).map(|marks| change_marks(marks, theme));
        // One file at a time, a wheel's notch scrolls three lines, as deltoids does. Laid out
        // after the list, its listener runs before the list's, which takes what this leaves.
        let wheel = self.single_file_shown().then(|| {
            let entity = entity.clone();
            canvas(
                |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
                move |_, hitbox, window, _| {
                    // Only the diff's pane redraws, as for the list's own scrolling: the file
                    // list and the rest of the detail stay as they are.
                    let pane = window.current_view();
                    window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
                        if phase != DispatchPhase::Bubble || !hitbox.should_handle_scroll(window) {
                            return;
                        }
                        let Some(lines) = wheel_lines(event) else {
                            return;
                        };
                        (entity.update(cx, |detail, cx| detail.scroll_diff_lines(lines, cx))).ok();
                        cx.notify(pane);
                        cx.stop_propagation();
                    });
                },
            )
            .absolute()
            .inset_0()
        });
        // One file's header holds the top, there or stuck, so the marks and the scrollbar run
        // beside its lines, below it.
        let rail_top = match diff.alone {
            Some(Entry::File(_)) => header_height,
            Some(Entry::Message) | None => Pixels::ZERO,
        };
        // A drag that selects past the edge, out of the window too, draws the pane again,
        // which scrolls toward the pointer. It's the edge of its own side, as a drag can go on
        // from a line that spans both to one that doesn't.
        let dragged = self.selecting.then(|| self.drag_area(false, cx)).flatten();
        let past_edge = dragged.map(|(area, _)| {
            canvas(
                |_, _, _| {},
                move |_, _, window, _| {
                    let pane = window.current_view();
                    window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                        if phase == DispatchPhase::Bubble
                            && event.dragging()
                            && !area.contains(&event.position)
                        {
                            cx.notify(pane);
                        }
                    });
                },
            )
            .absolute()
        });
        // gpui forgets every row's height when the list's width changes, its first layout
        // too, and counts the rows it hasn't drawn since as nothing, so the scrollbar took the
        // diff for what had been drawn. Laid out after the list, this counts them a line tall
        // again. That also takes the drawn rows' bounds, which reveals and the sticky header
        // read: the next frame lays the rows out again, after its sticky header was worked out
        // without them, so the one after draws it from them.
        let estimate = {
            let (list, width, line) = (
                self.list.clone(),
                self.estimated_width.clone(),
                super::code_line(cx),
            );
            canvas(
                move |_, window, _| {
                    let drawn = list.viewport_bounds().size.width;
                    if width.get() != Some(drawn) {
                        width.set(Some(drawn));
                        list.with_uniform_item_height(line);
                        let pane = window.current_view();
                        window.on_next_frame(move |window, cx| {
                            cx.notify(pane);
                            window.on_next_frame(move |_, cx| cx.notify(pane));
                        });
                    }
                },
                |_, _, _, _| {},
            )
            .absolute()
        };
        ground()
            // As far under the bar as the file list's rows start under its heading. A title
            // starts at the pane's top, beside the file list's heading.
            .when(!self.titled_header(cx), |el| el.pt(dp(tokens::SPACE_XL)))
            // A press anywhere ends the last drag; one on a line starts a new one after this.
            .capture_any_mouse_down(cx.listener(|this, _, _, _| this.selecting = false))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.let_go(cx)),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.let_go(cx)),
            )
            .child(
                div()
                    .relative()
                    .size_full()
                    .child(
                        list(self.list.clone(), move |ix, window, cx| {
                            let Some(entity) = entity.upgrade() else {
                                return div().into_any_element();
                            };
                            let detail = entity.read(cx);
                            let row = |detail: &Detail| {
                                detail.render_diff_row(ix, entity.downgrade(), window, cx)
                            };
                            match detail.fold_clip(ix) {
                                // Under the curtain, a line isn't drawn at all: a file opening
                                // starts with all of its under it.
                                Some(clip) if clip.height <= Pixels::ZERO => {
                                    div().into_any_element()
                                }
                                Some(FoldClip {
                                    height,
                                    closing,
                                    heights,
                                    at,
                                }) => {
                                    let drawn = canvas(
                                        move |bounds, _, _| {
                                            if let Some(cell) = heights.get(at) {
                                                cell.set(bounds.size.height)
                                            }
                                        },
                                        |_, _, _, _| {},
                                    );
                                    let row = (div().relative().child(row(detail)))
                                        .child(drawn.absolute().inset_0());
                                    clipped(row, height, closing).into_any_element()
                                }
                                None => row(detail),
                            }
                        })
                        .size_full(),
                    )
                    .child(estimate)
                    .children(wheel)
                    .children(sticky)
                    .child(
                        div()
                            .absolute()
                            .top(rail_top)
                            .bottom_0()
                            .left_0()
                            .right_0()
                            .children(marks)
                            .children(scrollbar),
                    ),
            )
            .children(past_edge)
            .into_any_element()
    }

    /// For a selected branch or stack with no commits, what but.dev's branch page says.
    fn nothing_committed(&self, cx: &App) -> Option<SharedString> {
        let store = self.store.read(cx);
        let selection = self.selection()?;
        let project = selection.project()?;
        let made = (store.new_branch(project)).map(|(new, _)| {
            (
                &new.branch,
                store.making_lane(project, new.branch.ref_name.as_ref()),
            )
        });
        nothing_committed_in(store.workspace(project)?, &selection, made)
    }

    /// What a diff of commits with no changes in it says, as but.dev's branch page does: a
    /// branch the target already has changes nothing against it.
    fn changes_nothing(&self, cx: &App) -> SharedString {
        let store = self.store.read(cx);
        let Some(selection) = self.selection() else {
            return "No changes".into();
        };
        let selection = &selection;
        let workspace = selection.project().and_then(|id| store.workspace(id));
        let branches: Vec<_> = match selection {
            // As when a merge's rename detection conflicts with no file to show for it.
            Selection::Commit(project, id)
                if (store.find_commit(project, *id))
                    .is_some_and(|(_, commit)| commit.conflicted) =>
            {
                return "GitButler marked this commit conflicted, but Git names no file to \
                        resolve. Operations history can restore to before what conflicted it"
                    .into();
            }
            Selection::Commit(..) => return "This commit changes no files".into(),
            // A stack's branches all, as it has no branch of its own.
            Selection::Stack(_, bottom) => (workspace.and_then(|ws| ws.lane(bottom.as_ref())))
                .map_or_else(Vec::new, |lane| lane.branches.iter().collect()),
            Selection::Branch(..) => store.branch_for(selection).into_iter().collect(),
            _ => return "No changes".into(),
        };
        let target =
            (workspace.and_then(|ws| ws.target.as_ref())).map_or("the target", |t| t.name.as_str());
        let what = match selection {
            Selection::Stack(..) => "stack",
            _ => "branch",
        };
        // A conflicted commit's tree leaves out what it changes until it's resolved.
        if (branches.iter()).any(|b| b.commits.iter().any(|commit| commit.conflicted)) {
            return format!(
                "This {what}'s conflicted commits show their changes once they're resolved"
            )
            .into();
        }
        match !branches.is_empty() && branches.iter().all(|b| b.push == PushState::Integrated) {
            true => format!(
                "{target} already has these commits, so the {what} changes nothing against it"
            ),
            false => format!("Nothing changed against {target}"),
        }
        .into()
    }

    /// The button came up: what a press began ends. A grip held without being dragged lets
    /// go of its outline too, which hovering it again brings back.
    pub(super) fn let_go(&mut self, cx: &mut Context<Self>) {
        self.selecting = false;
        self.picking_lines = false;
        if std::mem::take(&mut self.grip_held) {
            self.grip_over = None;
            cx.notify();
        }
    }

    /// The pointer came onto the files button, or left it. The popover of its files opens
    /// once it rests there a moment, so passing over the button on the way elsewhere doesn't;
    /// back on the button from the popover, it stays.
    fn hover_files_button(&mut self, hovered: bool, cx: &mut Context<Self>) {
        self.files_hover.0 = hovered.then(|| match self.files_popover_shown.get() {
            true => Instant::now()
                .checked_sub(FILES_POPOVER_DELAY)
                .unwrap_or_else(Instant::now),
            false => Instant::now(),
        });
        if hovered {
            self._files_popover_delay = cx.spawn(async move |this, cx| {
                cx.background_executor().timer(FILES_POPOVER_DELAY).await;
                this.update(cx, |_, cx| cx.notify()).ok();
            });
        }
        cx.notify();
    }

    /// Whether the diff shows one file, filling the pane without a card around it.
    pub(super) fn single_file_shown(&self) -> bool {
        self.diff.as_ref().is_some_and(|diff| diff.alone.is_some())
    }

    /// Whether the one file shown alone has its header as the pane's title, with the diff's controls hidden.
    pub(super) fn titled_header(&self, cx: &App) -> bool {
        let alone = self.diff.as_ref().and_then(|diff| diff.alone);
        matches!(alone, Some(Entry::File(_)))
            && !(self.store.read(cx).prefs).shows(Part::FileHeaderControls)
    }

    /// How tall a file's header draws, as [`diff::file_header_height`] says for this diff.
    pub(super) fn file_header_height(&self, cx: &App) -> Pixels {
        let theme = Theme::get(cx);
        theme.scaled(diff::file_header_height(self.titled_header(cx), theme))
    }

    /// The bar over the diff, as but.dev's: the file list's toggle, which counts the files and
    /// their lines while the list isn't beside the diff and lists them on hover, then how
    /// long lines show and where the sides go. A page whose column is its own list toggles the
    /// files beside it, when it has any; else it has only the count and the list on hover.
    /// Files pinned beside the diff go without the toggle.
    fn render_diff_tools(&self, theme: &Theme, cx: &Context<Self>) -> Option<AnyElement> {
        // A folder's summary has no file to show the controls of.
        if self.cursor_folder(cx).is_some() {
            return None;
        }
        let diff = self.shown_diff()?;
        let prefs = &self.store.read(cx).prefs;
        let (added, removed) = diff::total_stats(diff.files.iter());
        // To the detail's own handlers, wherever focus is.
        let act = |action: &'static dyn Action| {
            let focus = self.focus.clone();
            move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                focus.dispatch_action(action, window, cx)
            }
        };
        let list_page = self.list_page();
        let toggles = !list_page || self.has_files_beside(cx);
        // The files aren't beside the diff: hidden, or a list page has none.
        let hidden = match list_page {
            true => !self.beside_files_shown(cx),
            false => !self.files_shown(cx),
        };
        // Hidden controls leave the bar out once the files it'd toggle are beside the diff, as keys
        // switch the rest.
        let controls = prefs.shows(Part::DiffTools);
        if !controls && !hidden {
            return None;
        }
        let files_key = shortcut(&ToggleFiles, cx);
        let glyph = match (toggles, hidden) {
            (false, _) => Icon::FileDiff,
            (true, _) => Icon::SidebarFiles,
        };
        let counts = hidden.then_some((diff.files.len(), added, removed));
        // Hidden, the list opens on hover, which says more than a tooltip would, unless it
        // would be empty.
        let lists = hidden && !diff.files.is_empty();
        let tip = match hidden {
            true => "Show the files",
            false => "Hide the files",
        };
        let toggle = files_toggle("diff-files", glyph, counts, theme)
            .on_hover(
                cx.listener(|this, hovered: &bool, _, cx| this.hover_files_button(*hovered, cx)),
            )
            .when(toggles && !lists, |el| {
                el.tooltip(Tooltip::keyed(tip, files_key))
            })
            .when(toggles, |el| el.on_click(act(&ToggleFiles)));
        // Under the button, with a strip of its own above it that keeps it open on the way
        // from the button to it.
        let rested = (self.files_hover.0).is_some_and(|at| at.elapsed() >= FILES_POPOVER_DELAY);
        let open = lists && (rested || self.files_hover.1);
        self.files_popover_shown.set(open);
        let list = open.then(|| {
            div().absolute().top(dp(28.)).left_0().child(
                deferred(
                    anchored().snap_to_window_with_margin(fixed(8.)).child(
                        div()
                            .id("files-popover")
                            .pt(dp(4.))
                            .occlude()
                            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                                this.files_hover.1 = *hovered;
                                cx.notify();
                            }))
                            .child(self.render_files_popover(theme, cx)),
                    ),
                )
                .with_priority(1),
            )
        });
        // Pinned, the files show beside the diff and nothing toggles them.
        let files = (hidden || !self.single_file_diff(cx))
            .then(|| div().relative().child(toggle).children(list));
        let flag = |id: &'static str, glyph, tip, on, action: &'static dyn Action| {
            icon_toggle(id, glyph, tip, shortcut(action, cx), on, theme).on_click(act(action))
        };
        // A way to lay the diff out, which `action` switches to when it isn't already.
        let layout = |id: &'static str,
                      label: &'static str,
                      tip: &'static str,
                      on: bool,
                      action: &'static dyn Action| {
            let segment = (div().id(id).child(label))
                .tooltip(Tooltip::keyed(tip, shortcut(action, cx)))
                .when(!on, |el| el.on_click(act(action)));
            (segment, on)
        };
        let (wrap, split, plain) = (prefs.wrap, prefs.split, prefs.plain_lines);
        Some(
            h_flex()
                .flex_none()
                // Its controls 12px down, level with the file list's heading beside it.
                .h(dp(tokens::PADDING_PANEL + theme.sizes.control))
                .pt(dp(tokens::PADDING_PANEL))
                .px(dp(tokens::PADDING_PANEL))
                .gap(dp(8.))
                .bg(theme.background)
                .children(files)
                .child(div().flex_1())
                .when(controls, |el| {
                    el.child(toggle_group(
                        theme,
                        [
                            flag(
                                "diff-wrap",
                                Icon::TextWrap,
                                "Wrap long lines",
                                wrap,
                                &ToggleWrap,
                            ),
                            flag(
                                "diff-backgrounds",
                                Icon::TextBlock,
                                "Toggle diff backgrounds",
                                !plain,
                                &TogglePlainLines,
                            ),
                        ],
                    ))
                    .child(segmented(
                        false,
                        theme,
                        [
                            layout("diff-split", "Split", "Side by side", split, &ToggleSplit),
                            layout(
                                "diff-unified",
                                "Unified",
                                "One above the other",
                                !split,
                                &ToggleSplit,
                            ),
                        ],
                    ))
                })
                .into_any_element(),
        )
    }

    /// The header to keep at the top of the diff while its file scrolls under it, by row, and
    /// how far the file's end has pushed it up. Nothing while a header is at the top itself.
    fn sticky_header(&self, diff: &LoadedDiff, cx: &App) -> Option<(usize, Pixels)> {
        let top = self.list.logical_scroll_top();
        let row = *diff.rows.get(top.item_ix)?;
        let file = row.file()?;
        if row == DiffRow::File(file) && top.offset_in_item <= Pixels::ZERO {
            return None;
        }
        let header =
            (diff.rows.get(..=top.item_ix)?.iter()).rposition(|row| *row == DiffRow::File(file))?;
        // It holds while any of the file shows under it, as a navigator card's top edge does,
        // and the card's end pushes it out once it reaches it, the card thinning to nothing.
        let same_file =
            (diff.rows.iter().skip(top.item_ix)).take_while(|row| row.file() == Some(file));
        let last = top.item_ix + same_file.count() - 1;
        let past = self.list.bounds_for_item(last).map_or(Pixels::MAX, |last| {
            let room = last.bottom() - self.list.viewport_bounds().top();
            room - self.file_header_height(cx)
        });
        Some((header, past.min(Pixels::ZERO)))
    }

    fn render_diff_row(
        &self,
        ix: usize,
        entity: WeakEntity<Detail>,
        window: &Window,
        cx: &App,
    ) -> AnyElement {
        let theme = Theme::get(cx);
        let Some(diff) = &self.diff else {
            return div().into_any_element();
        };
        let Some(&row) = diff.rows.get(ix) else {
            return div().into_any_element();
        };
        let file_diff = row.file().and_then(|file| diff.files.get(file));
        let flat = self.single_file_shown();
        // A folded file's header ends its card too. A flat file has no card to end.
        let ends = diff::ends_card(&diff.rows, ix);
        let last = ends && !flat;
        // The file list's and the message's keys don't act on the diff's cursor.
        let solid = has_keys(&self.focus, window, cx);
        let store = self.store.read(cx);
        // Every file has its path to copy, even where nothing can change it.
        let menu = |menu: Option<(ProjectId, Changes)>,
                    file: &FileDiff,
                    hunk: Option<HunkKey>,
                    entity: WeakEntity<Detail>| {
            let path = file.file.path.clone();
            let line = hunk.map(|key| key.0.new_start);
            move |position: Point<Pixels>, cx: &mut App| {
                let at = At::File(path.clone(), line);
                (entity.update(cx, |detail, cx| {
                    let blamed = hunk.map(Blamed::Hunk);
                    detail.changes_menu(menu.clone(), at, blamed, false, position, cx)
                }))
                .ok();
            }
        };
        // The margin between the cards and the sides of the pane. A flat file runs from side
        // to side, its lines clear of the marks and the scrollbar, which start below its header.
        let padded = match (flat, row) {
            (false, _) => div().w_full().px(dp(tokens::PADDING_PANEL)),
            (true, DiffRow::Message | DiffRow::File(_)) => div().w_full(),
            (true, _) => div().w_full().pr(fixed(RAIL)),
        };
        match (row, file_diff) {
            (DiffRow::File(file), Some(file_diff)) => {
                // Not while one of its hunks is, so one mark says what the keys act on.
                let current = self.cursor == Cursor::on_file(file);
                // Its controls on the solid ground it then has, as a list's selected row's.
                let on = current && solid;
                let whole = self.whole_button(ix, file, file_diff, on, entity.clone());
                let drawn = self.drawing_button(ix, file, file_diff, on, entity.clone());
                let toggle = entity.clone();
                // What right-clicking the header offers, behind a ⋯ as well, for the file alone,
                // which the cursor goes to and the diff takes the keys for, as the commands act
                // there.
                let changes = self.diff_changes(file, None, cx);
                let carried = changes.clone();
                let open = {
                    let (open, entity) = (
                        menu(changes, file_diff, None, entity.clone()),
                        entity.clone(),
                    );
                    move |position: Point<Pixels>, window: &mut Window, cx: &mut App| {
                        (entity.update(cx, |detail, cx| {
                            detail.right_click_on(Cursor::on_file(file), cx);
                            window.focus(&detail.focus, cx);
                        }))
                        .ok();
                        open(position, cx)
                    }
                };
                let open = std::rc::Rc::new(open);
                let more = icon_button(("file-more", ix), Icon::Kebab)
                    .small()
                    .inverted(on)
                    .on_click({
                        let open = open.clone();
                        move |event, window, cx| open(event.position(), window, cx)
                    });
                // In a diff of several commits, the one it's from, where its changes are taken
                // from, or how many of a branch's it's from, which it's taken from whole. One
                // the branch's commits can't be named for says so, as nothing is taken from it
                // here.
                let from = match &*file_diff.made_by {
                    [only] => (store.workspace(&diff.key.project))
                        .and_then(|workspace| workspace.find_commit(*only))
                        .map(|(_, commit)| (commit_title(&commit.title), None)),
                    [] => matches!(diff.key.source, DiffSource::Range { .. }).then(|| {
                        let why = "Open one of its commits to move or take out its changes";
                        ("Several commits".into(), Some(Tooltip::text(why)))
                    }),
                    several => {
                        let why = "Moved or taken out whole, from all of them";
                        let label = format!("{} commits", several.len()).into();
                        Some((label, Some(Tooltip::text(why))))
                    }
                };
                let from = from.map(|(label, why): (SharedString, _)| {
                    div()
                        .id(("file-from", ix))
                        .max_w(dp(220.))
                        .truncate()
                        .text_11()
                        .text_color(match on {
                            true => theme.inverse_muted_foreground,
                            false => theme.subtle_foreground,
                        })
                        .child(label)
                        .when_some(why, |el, why| el.tooltip(why))
                });
                // Hidden controls leave the counts and buttons to the menu and the keys.
                let controls = store.prefs.shows(Part::FileHeaderControls);
                let has_trailing = controls || from.is_some();
                let trailing = h_flex()
                    .flex_none()
                    .gap(dp(4.))
                    .children(from)
                    // The toggle last but one: showing text adds the whole-file button, which
                    // mustn't move it from under the pointer.
                    .when(controls, |el| {
                        el.children(whole).children(drawn).child(more)
                    });
                let header = diff::file_header(
                    file,
                    file_diff,
                    theme,
                    HeaderDecor {
                        trailing: has_trailing.then(|| trailing.into_any_element()),
                        current,
                        solid,
                        folded: ends,
                        fold: Some(std::rc::Rc::new(move |_, cx| {
                            toggle
                                .update(cx, |detail, cx| detail.toggle_fold(file, cx))
                                .ok();
                        })),
                        flat,
                        uncounted: !controls,
                        titled: self.titled_header(cx),
                        closing: self.file_folds.closing(&file_diff.file.path),
                        blink: (current && solid)
                            .then(|| self.blink(Copied::Cursor))
                            .flatten(),
                        ..Default::default()
                    },
                    cx,
                );
                let dragged = entity.clone();
                padded
                    .id(("file-header", ix))
                    .child(header)
                    .on_mouse_down(
                        MouseButton::Left,
                        press_off(entity, Some(Cursor::on_file(file))),
                    )
                    .on_mouse_down(MouseButton::Right, move |event, window, cx| {
                        open(event.position, window, cx)
                    })
                    .when_some(carried, |el, carried| {
                        let label: SharedString = carried.1.describe().into();
                        let carried = Dragged::from(carried);
                        el.on_drag(carried, self.patch_drag_preview(label, false, dragged))
                    })
                    .into_any_element()
            }
            (DiffRow::Hunk { file, hunk }, Some(file_diff)) => {
                let hunks = file_diff.hunks();
                let Some(found) = hunks.get(hunk) else {
                    return padded.into_any_element();
                };
                // The lines run on from the hunk above, with nothing between to say.
                if self.boxless(file_diff, hunk) {
                    return padded.into_any_element();
                }
                let (key, path) = (found.key, &file_diff.file.path);
                let at = Cursor {
                    file,
                    at: Stop::Gap(hunk),
                };
                let current = self.cursor == at;
                let composing = self.composes();
                let leading = composing.then(|| {
                    let check = self.checks.hunk_check(path, key);
                    let (path, entity) = (path.clone(), entity.clone());
                    checkbox(("hunk-check", ix), check, theme)
                        .on_click(move |_, _, cx| {
                            // Not a click on the hunk, which shows its file whole.
                            cx.stop_propagation();
                            entity
                                .update(cx, |detail, cx| detail.toggle_hunk(&path, key, cx))
                                .ok();
                        })
                        .into_any_element()
                });
                let (unmodified, named) = self.hunk_title(file_diff, hunk);
                let header = diff::hunk_header(
                    found,
                    unmodified,
                    named,
                    theme,
                    HeaderDecor {
                        leading,
                        excluded: composing && !self.checks.hunk_checked(path, key),
                        current,
                        solid,
                        flat,
                        blink: (current && solid)
                            .then(|| self.blink(Copied::Cursor))
                            .flatten(),
                        ..Default::default()
                    },
                );
                let carried = self.diff_changes(file, Some(vec![key]), cx);
                let (whole, dragged) = (entity.clone(), entity.clone());
                padded
                    .id(("hunk", ix))
                    .child(header)
                    // The file's, as an unchanged line's is: the box sits between two hunks.
                    // The cursor goes to the box, off a hunk the menu doesn't act on.
                    .on_mouse_down(MouseButton::Right, {
                        let changes = self.diff_changes(file, None, cx);
                        let open = menu(changes, file_diff, None, entity.clone());
                        move |event, _, cx| {
                            (entity.update(cx, |detail, cx| detail.right_click_on(at, cx))).ok();
                            open(event.position, cx)
                        }
                    })
                    .when(unmodified > 0, |el| {
                        el.tooltip(Tooltip::text("Show the whole file")).on_click(
                            move |_, _, cx| {
                                whole
                                    .update(cx, |detail, cx| {
                                        detail.toggle_whole(file, Some(hunk), cx)
                                    })
                                    .ok();
                            },
                        )
                    })
                    .on_mouse_down(MouseButton::Left, press_off(dragged.clone(), Some(at)))
                    .when_some(carried, |el, carried| {
                        let lines: Vec<_> = (0..found.lines.len()).map(|l| (hunk, l)).collect();
                        let label = self.lines_label(file, &lines);
                        let carried = Dragged::from(carried);
                        el.on_drag(carried, self.patch_drag_preview(label, false, dragged))
                    })
                    .into_any_element()
            }
            (DiffRow::Line { file, hunk, line }, Some(file_diff)) => {
                let Some(text) = self.line_at(ix) else {
                    return padded.into_any_element();
                };
                let menu = line_menu(ix, entity.clone());
                let place = (file, hunk, line);
                let (excluded, toggle) = self.line_check(diff, place, &entity);
                let decor = LineDecor {
                    excluded,
                    toggle,
                    gutter: self.line_gutter(place, (ix, 1), &entity, cx),
                    found: self.found_on(Spot::Line(place)),
                    ..self.text_decor(ix, 1, entity)
                };
                let layout = self.layout(file_diff, &store.prefs);
                let element = diff::line_row(text, place, last, theme, &layout, decor);
                let blink = self.blinks_at(ix, row, solid, false);
                padded
                    .relative()
                    .child(element)
                    .when(self.marks(row), |el| {
                        el.children(hunk_marks(solid, last, theme))
                    })
                    .children(blink.map(|n| row_blink(n, last, theme)))
                    .on_mouse_down(MouseButton::Right, menu)
                    .into_any_element()
            }
            (
                DiffRow::Pair {
                    file,
                    hunk,
                    left,
                    right,
                },
                Some(file_diff),
            ) => {
                let Some(lines) = file_diff.hunks().get(hunk).map(|h| &h.lines) else {
                    return padded.into_any_element();
                };
                let half = |line: Option<usize>, side| {
                    let decor = self.text_decor(ix, side, entity.clone());
                    let Some(line) = line else {
                        return decor;
                    };
                    let (excluded, toggle) = self.line_check(diff, (file, hunk, line), &entity);
                    diff::LineDecor {
                        excluded,
                        toggle,
                        found: self.found_on(Spot::Line((file, hunk, line))),
                        gutter: self.line_gutter((file, hunk, line), (ix, side), &entity, cx),
                        ..decor
                    }
                };
                let sides = [
                    (left.and_then(|l| lines.get(l))).map(|line| (line, line.old)),
                    (right.and_then(|r| lines.get(r))).map(|line| (line, line.new)),
                ];
                // Each line is on one row only, so the right one, or the left where there's
                // none, tells rows apart.
                let place = (file, hunk, right.or(left).unwrap_or_default());
                let halves = [half(left, 0), half(right, 1)];
                let layout = self.layout(file_diff, &store.prefs);
                let pair = diff::pair_row(sides, halves, place, last, theme, &layout);
                let menu = line_menu(ix, entity);
                let blink = self.blinks_at(ix, row, solid, true);
                padded
                    .relative()
                    .child(pair)
                    .when(self.marks(row), |el| {
                        el.children(hunk_marks(solid, last, theme))
                    })
                    .children(blink.map(|n| row_blink(n, last, theme)))
                    .on_mouse_down(MouseButton::Right, menu)
                    .into_any_element()
            }
            (DiffRow::Context { file, old, new }, Some(file_diff)) => {
                let Some(line) = self.line_at(ix) else {
                    return padded.into_any_element();
                };
                let menu = line_menu(ix, entity.clone());
                // What Find matched shows on both sides, as the line is on both.
                let halves = [0, 1].map(|side| LineDecor {
                    found: self.found_on(Spot::Unchanged(file, new)),
                    ..self.text_decor(ix, side, entity.clone())
                });
                let layout = self.layout(file_diff, &store.prefs);
                let element =
                    diff::context_row(line, file, (old, new), last, theme, &layout, halves);
                let blink = self.blinks_at(ix, row, solid, layout.split);
                padded
                    .relative()
                    .child(element)
                    .children(blink.map(|n| row_blink(n, last, theme)))
                    .on_mouse_down(MouseButton::Right, menu)
                    .into_any_element()
            }
            (DiffRow::Conflict { conflict, part, .. }, Some(file_diff)) => {
                let Some(found) = file_diff.conflicts().get(conflict) else {
                    return padded.into_any_element();
                };
                let layout = self.layout(file_diff, &store.prefs);
                let path = &file_diff.file.path;
                // Its lines span both sides, so a selection on either takes them.
                let selecting = Selecting {
                    select: line_select(ix, None, entity.clone(), self.follow),
                    selected: self.selected_in_row(ix),
                };
                let menu = line_menu(ix, entity.clone());
                let element = self.conflict_row(
                    path, found, part, &layout, last, selecting, entity, window, cx,
                );
                let blink = self.blinks_at(ix, row, solid, false);
                // Its own id, as every conflict's bar names its buttons alike, and GPUI takes
                // a click by the id: unnamed, a click on the second conflict's went nowhere.
                padded
                    .id(("conflict-row", ix))
                    .relative()
                    .child(element)
                    .children(blink.map(|n| row_blink(n, last, theme)))
                    .on_mouse_down(MouseButton::Right, menu)
                    .into_any_element()
            }
            (DiffRow::Note(_), Some(file_diff)) => {
                let (before, after) = match (self.drawing_of(file_diff), &file_diff.body) {
                    (Some(Drawing { before, after }), _)
                    | (None, DiffBody::Image { before, after }) => {
                        (before.as_ref(), after.as_ref())
                    }
                    _ => {
                        let note = diff::note(file_diff, flat, theme);
                        return padded.child(note).into_any_element();
                    }
                };
                let path = file_diff.file.path.clone();
                let views = self.page.files().map(|files| &files.image_views);
                let view = (views.and_then(|views| views.get(&path)).copied()).unwrap_or_default();
                // Only the diff shows it, so only the diff is drawn again as it's dragged.
                let pane = window.current_view();
                let on_view = move |view, cx: &mut App| {
                    (entity.update(cx, |detail, _| {
                        if let Some(files) = detail.page.files_mut() {
                            files.image_views.insert(path.clone(), view);
                        }
                    }))
                    .ok();
                    cx.notify(pane);
                };
                let images = image_diff(ix, before, after, view, on_view, theme);
                padded
                    .child(diff::card(images, flat, theme))
                    .into_any_element()
            }
            (DiffRow::Message, _) => padded
                .on_mouse_down(
                    MouseButton::Left,
                    press_off(entity.clone(), Some(Cursor::on_message())),
                )
                .child(self.render_message(flat, entity, theme, cx))
                .into_any_element(),
            (DiffRow::Gap, _) => padded.h(dp(10.)).into_any_element(),
            // A row whose file is gone draws nothing.
            (_, None) => padded.into_any_element(),
        }
    }

    /// On a changed file's header: show the unchanged lines around its hunks, or hide them.
    /// `on` the header's solid selection.
    fn whole_button(
        &self,
        ix: usize,
        file: usize,
        file_diff: &FileDiff,
        on: bool,
        entity: WeakEntity<Detail>,
    ) -> Option<AnyElement> {
        let has_context = matches!(file_diff.body, DiffBody::Hunks { .. })
            && self.drawing_of(file_diff).is_none()
            && matches!(
                file_diff.file.kind,
                ChangeKind::Modified | ChangeKind::Renamed
            );
        if !has_context {
            return None;
        }
        let whole = self.whole.contains_key(&file_diff.file.path);
        let (icon, tip) = if whole {
            (Icon::CollapseVertical, "Show only the changes")
        } else {
            (Icon::ExpandVertical, "Show the whole file")
        };
        Some(
            icon_button(("whole", ix), icon)
                .small()
                .inverted(on)
                .tooltip(tip)
                .on_click(move |_, _, cx| {
                    entity
                        .update(cx, |detail, cx| detail.toggle_whole(file, None, cx))
                        .ok();
                })
                .into_any_element(),
        )
    }

    /// On an SVG's header: show its lines rather than its drawing, or the drawing again. `on`
    /// the header's solid selection.
    fn drawing_button(
        &self,
        ix: usize,
        file: usize,
        file_diff: &FileDiff,
        on: bool,
        entity: WeakEntity<Detail>,
    ) -> Option<AnyElement> {
        file_diff.drawing.as_ref()?;
        let path = &file_diff.file.path;
        let text = (self.page.files()).is_some_and(|files| files.svg_text.contains(path));
        Some(
            icon_button(("drawing", ix), Icon::TextCode)
                .small()
                .inverted(on)
                .selected(text)
                .tooltip(if text {
                    "Show the drawing"
                } else {
                    "Show as text"
                })
                .on_click(move |_, _, cx| {
                    (entity.update(cx, |detail, cx| detail.toggle_drawing(file, cx))).ok();
                })
                .into_any_element(),
        )
    }

    /// The drawing `file` shows in place of its lines: an SVG's, unless it's shown as text.
    pub(super) fn drawing_of<'a>(&self, file: &'a FileDiff) -> Option<&'a Drawing> {
        (file.drawing.as_ref()).filter(|_| {
            !(self.page.files()).is_some_and(|files| files.svg_text.contains(&file.file.path))
        })
    }

    /// Show `file`'s lines rather than its drawing, or the drawing again.
    fn toggle_drawing(&mut self, file: usize, cx: &mut Context<Self>) {
        let Some(path) = self.diff_path(file) else {
            return;
        };
        let Some(files) = self.page.files_mut() else {
            return;
        };
        if !files.svg_text.remove(&path) {
            files.svg_text.insert(path);
        }
        self.rebuild_rows(cx);
    }

    /// Show every line of `file`, or only its hunks again. Asked by the header of its `hunk`,
    /// that hunk stays where it is on screen, the lines above it coming in above.
    fn toggle_whole(&mut self, file: usize, hunk: Option<usize>, cx: &mut Context<Self>) {
        let Some(path) = self.diff_path(file) else {
            return;
        };
        self.whole_anchor = None;
        if self.whole.remove(&path).is_none() {
            let top = self.list.logical_scroll_top().item_ix;
            self.whole_anchor = (hunk.zip(self.diff.as_ref())).and_then(|(hunk, diff)| {
                let at = (diff.rows.iter()).position(|r| *r == DiffRow::Hunk { file, hunk })?;
                Some((path.clone(), hunk, at.checked_sub(top)?))
            });
            self.whole.insert(path, None);
            self.load_whole(file, cx);
        }
        self.rebuild_rows(cx);
    }

    /// Read the lines of `file`, shown whole, as its current patch has them.
    pub(super) fn load_whole(&mut self, file: usize, cx: &mut Context<Self>) {
        let Some(diff) = &self.diff else {
            return;
        };
        let Some(root) = self.store.read(cx).path(&diff.key.project) else {
            return;
        };
        let Some(file) = diff.files.get(file) else {
            return;
        };
        let (change, fingerprint) = (file.file.clone(), file.fingerprint);
        // A commit's are read from the repository, which every checkout shares.
        let worktree = diff.key.checkout().unwrap_or_default();
        let path = change.path.clone();
        // One read at a time: the one under way reads again when it lands stale.
        if !self.whole_reading.insert(path.clone()) {
            return;
        }
        cx.spawn(async move |this, cx| {
            let lines =
                backend::run(move || backend::file_lines(&root, worktree.linked(), &change)).await;
            this.update(cx, |this, cx| {
                this.whole_reading.remove(&path);
                if !this.whole.contains_key(&path) {
                    return;
                }
                let now = (this.diff.as_ref()).and_then(|diff| {
                    (diff.files.iter().enumerate())
                        .find(|(_, f)| f.file.path == path)
                        .map(|(ix, f)| (ix, f.fingerprint))
                });
                let file = match now {
                    Some((ix, now)) if now == fingerprint => ix,
                    // The file changed while it was read: read it again as it is now.
                    Some((ix, _)) => return this.load_whole(ix, cx),
                    None => return,
                };
                let anchor = this.whole_anchor.take_if(|(asked, ..)| *asked == path);
                match lines {
                    Ok(Some((lines, widest))) => {
                        this.whole
                            .insert(path, Some((fingerprint, Arc::new(lines), widest)));
                    }
                    Ok(None) => {
                        this.whole.remove(&path);
                    }
                    Err(err) => {
                        this.whole.remove(&path);
                        this.store.update(cx, |store, cx| {
                            store.failed("Couldn't read the file", &err, cx)
                        });
                    }
                }
                this.rebuild_rows(cx);
                this.finish_reopening();
                if let Some((_, hunk, down)) = anchor
                    && let Some(at) = (this.diff.as_ref()).and_then(|diff| {
                        (diff.rows.iter()).position(|r| *r == DiffRow::Hunk { file, hunk })
                    })
                {
                    let top = this.list.logical_scroll_top();
                    (this.list).scroll_to(gpui::ListOffset {
                        item_ix: at.saturating_sub(down),
                        ..top
                    });
                }
            })
            .ok();
        })
        .detach();
    }

    /// Whether a hunk's line is left out of the next commit, and while composing, for a
    /// changed line, what pressing its numbers does.
    fn line_check(
        &self,
        diff: &LoadedDiff,
        (file, hunk, line): (usize, usize, usize),
        entity: &WeakEntity<Detail>,
    ) -> (bool, Option<diff::OnPick>) {
        let cursor = Cursor::on_hunk(file, hunk);
        let Some(file_diff) = diff.files.get(file) else {
            return (false, None);
        };
        let Some(hunk) = file_diff.hunks().get(hunk) else {
            return (false, None);
        };
        let Some(kind) = hunk.lines.get(line).map(|line| line.kind) else {
            return (false, None);
        };
        if !self.composes() {
            return (false, None);
        }
        let (path, key) = (file_diff.file.path.clone(), hunk.key);
        if kind == LineKind::Context {
            return (!self.checks.hunk_checked(&path, key), None);
        }
        let excluded = !self.checks.line_checked(&path, key, line);
        let entity = entity.clone();
        let toggle = Rc::new(
            move |modifiers: Modifiers, dragging, window: &mut Window, cx: &mut App| {
                (entity.update(cx, |detail, cx| {
                    let press = match dragging {
                        true if !detail.picking_lines => return,
                        true => LinePress::Drag,
                        false if modifiers.shift => LinePress::ShiftClick,
                        false => LinePress::Click,
                    };
                    if !dragging {
                        // With the diff's keys, as a press on the line's text: they then act
                        // on its hunk, rather than typing into the message.
                        detail.picking_lines = true;
                        window.focus(&detail.focus, cx);
                    }
                    if detail.check_line(&path, (key, line), press, cx) {
                        detail.cursor = cursor;
                    }
                }))
                .ok();
            },
        );
        (excluded, Some(toggle))
    }

    /// What line `place` (its file, hunk and index in the hunk) offers in its numbers outside
    /// the composer: picking it, and a grip that drags what it takes. None for an unchanged
    /// line, and for a file whose changes can't move line by line, like one several commits
    /// of a branch changed, which moves whole. It's drawn at `row`, on `side` of it when side
    /// by side.
    fn line_gutter(
        &self,
        place: (usize, usize, usize),
        (row, side): (usize, usize),
        entity: &WeakEntity<Detail>,
        cx: &App,
    ) -> Option<diff::Gutter> {
        let (file, hunk, line) = place;
        let diff_file = self.diff.as_ref()?.files.get(file)?;
        let (key, lines) = diff_file.hunks().get(hunk).map(|h| (h.key, &h.lines))?;
        let changed = (lines.get(line)).is_some_and(|line| line.kind != LineKind::Context);
        // The composer's checks own the numbers while it's open.
        if !changed || self.composes() {
            return None;
        }
        // Lines of a file nothing can be taken from have no grip, nor numbers to pick.
        let alone = || match &*diff_file.made_by {
            [only] => Some(*only),
            _ => None,
        };
        self.taken_from(self.diff.as_ref()?, alone, cx)?;
        let picked = self.line_picked(&diff_file.file.path, key, line);
        // What a grip takes is worked out for the one under the pointer only, afresh as lines
        // get picked or the diff changes: it can be a whole file's lines, too many to work out
        // for every line drawn.
        let over = (self.grip_over.as_ref()).filter(|(at, _)| at.0 == file);
        let outline = over.and_then(|(_, lines)| {
            diff::outline_edges(&self.diff.as_ref()?.rows, row, side, |at| {
                at.0 == file && lines.binary_search(&(at.1, at.2)).is_ok()
            })
        });
        let drag = (over.is_some_and(|(at, _)| *at == place))
            .then(|| self.grip_takes(place))
            .and_then(|takes| {
                let changes = self.lines_changes(file, takes.iter().copied(), cx)?;
                Some((changes, self.lines_label(file, &takes)))
            });
        let picking = entity.clone();
        let pick = Rc::new(
            move |modifiers, dragging, window: &mut Window, cx: &mut App| {
                (picking.update(cx, |detail, cx| match dragging {
                    // Dragging on down the numbers from a press on one runs the pick along.
                    true if detail.picking_lines && detail.page.line_picks().is_some() => {
                        detail.pick_line(place, Pick::Run, cx)
                    }
                    true => {}
                    // With the diff's keys, so they act on what's picked.
                    false => {
                        detail.picking_lines = true;
                        window.focus(&detail.focus, cx);
                        detail.pick_line(place, Pick::from(modifiers, cx), cx)
                    }
                }))
                .ok();
            },
        );
        let hover = entity.clone();
        // As tall as the line and a little wider than its glyph, to land on easily.
        let grip = div()
            .id(("line-grip", (file << 40) | (hunk << 20) | line))
            .h_full()
            .px(dp(2.))
            .flex()
            .items_center()
            .cursor(CursorStyle::OpenHand)
            .child(small_icon(Icon::DragVertical).text_color(Theme::get(cx).muted_foreground))
            // Not a press on the number, which would pick the line, nor the start of
            // dragging over the numbers to pick more.
            .on_mouse_down(MouseButton::Left, {
                let pressed = entity.clone();
                move |_, window, cx| {
                    cx.stop_propagation();
                    (pressed.update(cx, |detail, cx| {
                        window.focus(&detail.focus, cx);
                        detail.picking_lines = false;
                        detail.grip_held = true;
                    }))
                    .ok();
                }
            })
            .on_hover(move |hovered, _, cx| {
                (hover.update(cx, |detail, cx| {
                    let ours = detail
                        .grip_over
                        .as_ref()
                        .is_some_and(|(at, _)| *at == place);
                    match (*hovered, ours) {
                        (true, false) => detail.grip_over = Some((place, detail.grip_takes(place))),
                        // GPUI calls a pressed element unhovered as soon as the pointer moves,
                        // before it's moved far enough to start a drag. Letting go of the grip
                        // then would take its drag away, so a held one stays.
                        (false, true) if !detail.grip_held => detail.grip_over = None,
                        _ => return,
                    }
                    cx.notify();
                }))
                .ok();
            })
            .when_some(drag, |el, (changes, label)| {
                let dragged = Dragged::from(changes);
                el.on_drag(
                    dragged,
                    self.patch_drag_preview(label, picked, entity.clone()),
                )
            })
            .into_any_element();
        Some(diff::Gutter {
            picked,
            pick,
            grip,
            outline,
        })
    }
}

/// A press on a row off its line numbers: see [`Detail::press_off_picks`]. With `cursor`, the
/// cursor goes there, so the keys act on what was pressed.
fn press_off(
    entity: WeakEntity<Detail>,
    cursor: Option<Cursor>,
) -> impl Fn(&MouseDownEvent, &mut Window, &mut App) {
    move |_, _, cx| {
        (entity.update(cx, |detail, cx| {
            detail.press_off_picks(cx);
            if let Some(cursor) = cursor {
                detail.cursor = cursor;
                cx.notify();
            }
        }))
        .ok();
    }
}

/// What marks a row of the changes of the hunk the cursor is on: a tab inside the card's
/// border past the row's padding, over the bar a changed line has there, faint while the keys
/// are elsewhere, and while the diff has them, a tint over the card, grey as a list's
/// selection is so removals stay red. The rows' tabs and tints meet in one; the tint rounds
/// with the card's `last` row.
fn hunk_marks(solid: bool, last: bool, theme: &Theme) -> impl Iterator<Item = gpui::Div> {
    let tab = div()
        .absolute()
        .top_0()
        .bottom_0()
        .left(dp(tokens::PADDING_PANEL))
        .ml(fixed(1.))
        .w(dp(4.))
        .bg(match solid {
            true => theme.inverse,
            false => theme.border,
        });
    let tint = div()
        .absolute()
        .top_0()
        .bottom_0()
        .left(dp(tokens::PADDING_PANEL))
        .right(dp(tokens::PADDING_PANEL))
        .bg(theme.selected_inactive)
        .when(last, |el| el.rounded_b(dp(theme.shape.card)));
    solid.then_some(tint).into_iter().chain([tab])
}

/// A diff card's rounded end over a sticky header `height` tall, which the card's end has come
/// up to: the pane's ground outside the end's rounding, a ring as wide as it cut to the end's
/// rows so only its corners show, then the card's edge around it all.
fn card_end(height: Pixels, theme: &Theme) -> [Div; 2] {
    let reach = theme.scaled(theme.shape.card);
    let round = reach.min(height / 2.);
    let side = dp(tokens::PADDING_PANEL);
    let mut ring = div()
        .absolute()
        .left(-reach)
        .right(-reach)
        .bottom(-reach)
        .top(-(reach + round))
        .rounded(reach + round)
        .border_color(theme.background);
    ring.style().border_widths = gpui::EdgesRefinement {
        top: Some(reach.into()),
        right: Some(reach.into()),
        bottom: Some(reach.into()),
        left: Some(reach.into()),
    };
    [
        (div().absolute().bottom_0().left(side).right(side).h(round))
            .overflow_hidden()
            .child(ring),
        (div().absolute().top_0().bottom_0().left(side).right(side))
            .rounded(round)
            .border_1()
            .border_color(theme.border),
    ]
}

/// The blink `n` over a row of the diff's card, or over one `side` of it, where the hunk's tint
/// lies, but over the line's own ground: see [`crate::ui::blink_once`].
fn row_blink((n, side): (usize, Option<usize>), last: bool, theme: &Theme) -> impl IntoElement {
    let (old, new) = (side != Some(1), side != Some(0));
    let edge = |shown: bool| match shown {
        true => dp(tokens::PADDING_PANEL).into(),
        false => relative(0.5),
    };
    let shape = (div().absolute().top_0().bottom_0())
        .left(edge(old))
        .right(edge(new))
        .when(last && old, |el| el.rounded_bl(dp(theme.shape.card)))
        .when(last && new, |el| el.rounded_br(dp(theme.shape.card)));
    blink_once(("blink", n), shape, diff::copy_wash(theme))
}

/// Right-clicking the line at row `ix`: see [`Detail::line_menu`].
fn line_menu(
    ix: usize,
    entity: WeakEntity<Detail>,
) -> impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static {
    move |event, window, cx| {
        (entity.update(cx, |detail, cx| {
            detail.line_menu(ix, event.position, window, cx)
        }))
        .ok();
    }
}

impl Detail {
    /// What right-clicking the line at `row` offers. Across selected text: copying it,
    /// finding it when it's on one line outside a conflict, and opening the file at the line.
    /// Otherwise what can be done to its hunk, which the cursor goes to, or to the picked lines
    /// when it's one of them; to its file for an unchanged line outside the hunks.
    fn line_menu(
        &mut self,
        row: usize,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(diff) = &self.diff else {
            return;
        };
        // Side by side, a row holds a line of each side: the one picked, else the new one.
        let paired = match diff.rows.get(row) {
            Some(&DiffRow::Pair {
                file,
                hunk,
                left,
                right,
            }) => {
                let Some(file_diff) = diff.files.get(file) else {
                    return;
                };
                let key = file_diff.hunks().get(hunk).map(|h| h.key);
                let path = &file_diff.file.path;
                let picked = (key.into_iter())
                    .flat_map(|key| [left, right].into_iter().flatten().map(move |l| (key, l)))
                    .find(|(key, l)| self.line_picked(path, *key, *l))
                    .map(|(_, l)| l);
                picked.or(right).or(left).map(|line| (file, hunk, line))
            }
            _ => None,
        };
        let (file, hunk) = match (diff.rows.get(row), paired) {
            (_, Some((file, hunk, _))) => (file, Some(hunk)),
            (Some(DiffRow::Line { file, hunk, .. }), _) => (*file, Some(*hunk)),
            (Some(DiffRow::Context { file, .. } | DiffRow::Conflict { file, .. }), _) => {
                (*file, None)
            }
            _ => return,
        };
        let Some(file_diff) = diff.files.get(file) else {
            return;
        };
        let line_of = |(file, hunk, line): (usize, usize, usize)| {
            diff.files.get(file)?.hunks().get(hunk)?.lines.get(line)
        };
        let line =
            (paired.and_then(line_of).or(self.line_at(row))).and_then(|line| line.new.or(line.old));
        let selected = (self.text_range())
            .filter(|(start, end)| (start.0..=end.0).contains(&row))
            .and_then(|_| self.selected_text());
        let conflict = matches!(diff.rows.get(row), Some(DiffRow::Conflict { .. }));
        let Some(text) = selected else {
            // What can be done to a conflict is in its bar.
            if conflict {
                return;
            }
            let place = match diff.rows.get(row) {
                Some(&DiffRow::Line { file, hunk, line }) => Some((file, hunk, line)),
                _ => paired,
            };
            let changed = place
                .filter(|place| line_of(*place).is_some_and(|line| line.kind != LineKind::Context));
            let key = hunk.and_then(|hunk| Some(file_diff.hunks().get(hunk)?.key));
            let picked = changed.zip(key).is_some_and(|((_, _, line), key)| {
                self.line_picked(&file_diff.file.path, key, line)
            });
            let menu = match picked {
                true => self.lines_changes(file, self.picked_lines(file), cx),
                false => self.diff_changes(file, key.map(|key| vec![key]), cx),
            };
            let added = (changed.and_then(line_of))
                .filter(|line| line.kind == LineKind::Added)
                .and_then(|line| line.new);
            let blamed = added.map(Blamed::Line).or(key.map(Blamed::Hunk));
            let at = At::File(file_diff.file.path.clone(), line);
            self.clear_text_selection(cx);
            // So the hunk shows marked as what the menu acts on, without picks elsewhere,
            // which its commands would act on instead.
            let cursor = Cursor {
                file,
                at: hunk.map_or(Stop::File, Stop::Hunk),
            };
            match picked {
                true => self.cursor = cursor,
                false => self.right_click_on(cursor, cx),
            }
            self.changes_menu(menu, at, blamed, false, position, cx);
            return;
        };
        let (project, worktree) = (
            diff.key.project.clone(),
            diff.files_checkout(self.store.read(cx)),
        );
        let path = file_diff.file.path.clone();
        // Copy acts where the focus is: on the diff's selection.
        window.focus(&self.focus, cx);
        let query = text.trim().to_owned();
        let items = move |this: &mut Self, cx: &mut Context<Self>| {
            let mut items = vec![MenuItem::action("Copy", &crate::app::CopySelection, cx)];
            // Find doesn't search conflicts, so it would miss the very words picked.
            if !conflict && !query.is_empty() && !query.contains('\n') {
                let label = format!("Find {}", crate::ui::quoted(&query));
                let entity = cx.entity().downgrade();
                items.push(MenuItem::new(label, move |_, window, cx| {
                    (entity.update(cx, |detail, cx| detail.find_text(&query, window, cx))).ok();
                }));
            }
            let label = crate::open_in::editor_label(this.store.read(cx));
            items.push(
                MenuItem::keyed(
                    label,
                    &crate::open_in::OpenInEditor,
                    cx,
                    move |this, _, cx| {
                        let (file, worktree) = (Some(path.clone()), worktree.clone());
                        this.open_in_editor(&project, worktree, file, line, position, cx)
                    },
                )
                .separated(),
            );
            items
        };
        self.open_menu(position, items, cx);
    }
}

/// The selection a press at `at` on `text`, its row's, makes: from there, the word around it
/// on a double click and the whole row on a triple, or with `extend`, as shift held, on from
/// where `old` started.
pub(super) fn pressed(
    old: Option<(TextPoint, TextPoint)>,
    (row, ix): TextPoint,
    text: &str,
    clicks: usize,
    extend: bool,
) -> (TextPoint, TextPoint) {
    // The text may have changed since it was drawn.
    let ix = (0..=ix.min(text.len()))
        .rev()
        .find(|ix| text.is_char_boundary(*ix))
        .unwrap_or(0);
    match clicks {
        2 => {
            let word = word_at(text, ix);
            ((row, word.start), (row, word.end))
        }
        3.. => ((row, 0), (row, text.len())),
        _ => match old {
            Some((anchor, _)) if extend => (anchor, (row, ix)),
            _ => ((row, ix), (row, ix)),
        },
    }
}

/// What the pointer does to the text of the line at row `ix`, on `side`: select from where
/// it's pressed, and extend as it drags, to `follow` too while a drag scrolls past the edge.
/// With no `side`, the line spans both, so a selection on either goes on over it.
fn line_select(
    ix: usize,
    side: Option<usize>,
    entity: WeakEntity<Detail>,
    follow: Option<Point<Pixels>>,
) -> LineSelect {
    let (down, drag) = (entity.clone(), entity);
    LineSelect {
        down: Rc::new(move |at, event, window, cx| {
            let (count, shift) = (event.click_count, event.modifiers.shift);
            down.update(cx, |detail, cx| {
                detail.press_off_picks(cx);
                let side = side.unwrap_or_else(|| detail.side_pressed(event.position, shift, cx));
                detail.start_text_selection((ix, at), side, count, shift, window, cx)
            })
            .ok();
        }),
        drag: Rc::new(move |at, _, cx| {
            (drag.update(cx, |detail, cx| {
                let side = side.unwrap_or(detail.text_side);
                detail.drag_text_selection((ix, at), side, cx)
            }))
            .ok();
        }),
        follow,
    }
}

/// The line around byte `ix` of `text`, without its ending.
fn line_around(text: &str, ix: usize) -> Range<usize> {
    let Some((before, after)) = text.split_at_checked(ix) else {
        return 0..text.len();
    };
    let start = before.rfind('\n').map_or(0, |at| at + 1);
    let end = after.find('\n').map_or(text.len(), |at| ix + at);
    start..end
}

/// The word around byte `ix` of `text`, or an empty range when `ix` isn't in one.
fn word_at(text: &str, ix: usize) -> Range<usize> {
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    let Some((before, after)) = text.split_at_checked(ix) else {
        return ix..ix;
    };
    let start = before
        .char_indices()
        .rev()
        .take_while(|(_, c)| is_word(*c))
        .last()
        .map_or(ix, |(at, _)| at);
    let end = after
        .char_indices()
        .find(|(_, c)| !is_word(*c))
        .map_or(text.len(), |(at, _)| ix + at);
    start..end
}

/// The file list's toggle over a diff, or over a checkout's overview where a diff's would be:
/// `glyph`, then while the list's hidden its files' `counts`, how many and their lines.
pub(super) fn files_toggle(
    id: &'static str,
    glyph: Icon,
    counts: Option<(usize, u32, u32)>,
    theme: &Theme,
) -> Stateful<Div> {
    h_flex()
        .id(id)
        .flex_none()
        .h(dp(28.))
        .px(dp(6.))
        .gap(dp(6.))
        .rounded(dp(theme.shape.control))
        .hover(|el| el.bg(theme.hover))
        .child(icon(glyph).text_color(theme.muted_foreground))
        .when_some(counts, |el, (n, added, removed)| {
            el.child(count_badge(n, theme))
                .child(diff_stats(added, removed, false, theme))
        })
}

/// `made` is a branch being made, not listed yet, with the lane it shows in and its place there.
fn nothing_committed_in(
    workspace: &Workspace,
    selection: &Selection,
    made: Option<(&Branch, Option<(&Lane, usize)>)>,
) -> Option<SharedString> {
    let target = workspace
        .target
        .as_ref()
        .map_or("the target", |t| t.name.as_str());
    let (branches, what, below): (Vec<&Branch>, _, _) = match selection {
        Selection::Branch(_, ref_name) => {
            // A branch stacked on another starts where that one ends, and a lane's bottom
            // branch where what the lane rests on does.
            // One being made starts where the branch in its place now does.
            let (branch, place) = match workspace.lane_of(ref_name.as_ref()) {
                Some((lane, at)) => (lane.branches.get(at)?, Some((lane, at + 1))),
                None => made.filter(|(made, _)| made.ref_name == *ref_name)?,
            };
            let below = place
                .and_then(|(lane, at)| workspace.chain_from(lane, at).find_map(|link| link.top()));
            (vec![branch], "this branch", below)
        }
        Selection::Stack(_, bottom) => {
            let lane = workspace.lane(bottom.as_ref())?;
            let below = workspace.beneath(lane).find_map(|link| link.top());
            (lane.branches.iter().collect(), "these branches", below)
        }
        _ => return None,
    };
    let base = below.map_or_else(
        || target.to_owned(),
        |(branch, from)| match from {
            Some(id) => format!("{} at {}", branch.name, workspace.short_reference(id)),
            None => branch.name.clone(),
        },
    );
    (branches.iter().all(|branch| branch.commits.is_empty()))
        .then(|| format!("No commits above {base} on {what}").into())
}

/// How a platform counts a notch of a mouse's wheel in the lines of its scroll events.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WheelLines {
    /// One event a notch, of a tenth of a line turned slowly and more turned fast, as macOS
    /// accelerates it.
    Accelerated,
    /// A line a notch, or fractions of one over several events from a wheel that reports finer
    /// steps, as Linux sends them.
    PerNotch,
    /// The lines the system's own setting gives a notch, three unless changed, as Windows
    /// counts them.
    Set,
}

impl WheelLines {
    const HERE: WheelLines = if cfg!(target_os = "macos") {
        WheelLines::Accelerated
    } else if cfg!(target_os = "windows") {
        WheelLines::Set
    } else {
        WheelLines::PerNotch
    };
}

/// How many lines a wheel's `event` scrolls the single file diff, down from positive: three
/// for a notch, as deltoids and terminals scroll. None for what the list scrolls by itself: a
/// trackpad's or a smooth wheel's pixels, which have no notches, a sideways scroll, which long
/// lines take, and a scroll with a modifier held.
fn wheel_lines(event: &ScrollEvent) -> Option<f32> {
    wheel_lines_on(event, WheelLines::HERE)
}

fn wheel_lines_on(event: &ScrollEvent, counted: WheelLines) -> Option<f32> {
    let ScrollDelta::Lines(delta) = event.delta else {
        return None;
    };
    if delta.x != 0. || delta.y == 0. || event.modifiers.modified() {
        return None;
    }
    let lines = match counted {
        // Each event is a notch: a slow one's tenth of a line is three lines too, and a fast
        // spin's acceleration still counts.
        WheelLines::Accelerated => 3. * delta.y.abs().max(1.),
        WheelLines::PerNotch => 3. * delta.y.abs(),
        WheelLines::Set => delta.y.abs(),
    };
    // The wheel turned toward the user, up, moves the content down.
    Some(-delta.y.signum() * lines)
}

#[cfg(test)]
mod tests {
    use gpui::{Modifiers, ScrollDelta, ScrollEvent, point};

    use super::WheelLines::{Accelerated, PerNotch, Set};
    use super::{line_around, nothing_committed_in, wheel_lines, wheel_lines_on};
    use crate::backend::FullName;
    use crate::backend::model::build::{branch, full, workspace, worktree};
    use crate::state::{ProjectId, Selection};

    fn wheel(delta: ScrollDelta, modifiers: Modifiers) -> ScrollEvent {
        ScrollEvent {
            delta,
            modifiers,
            ..Default::default()
        }
    }

    #[test]
    fn a_line_is_found_among_the_lines_of_one_row() {
        assert_eq!(
            line_around("one", 1),
            0..3,
            "a row of one line is all of it"
        );
        let text = "one\ntwo\n\nfour";
        assert_eq!(line_around(text, 3), 0..3, "at a line's end, that line");
        assert_eq!(line_around(text, 4), 4..7, "at a line's start, that line");
        assert_eq!(line_around(text, 8), 8..8, "an empty line has nothing");
        assert_eq!(line_around(text, 13), 9..13, "the last has no ending");
    }

    #[test]
    fn a_wheel_notch_scrolls_three_lines_however_the_platform_counts_it() {
        let notch = |y, counted| {
            let event = wheel(ScrollDelta::Lines(point(0., y)), Modifiers::default());
            wheel_lines_on(&event, counted)
        };
        // macOS: a notch turned slowly, as a mouse sent it, and a fast spin's accelerated ones.
        assert_eq!(
            notch(-0.1, Accelerated),
            Some(3.),
            "turned away, the content moves up"
        );
        assert_eq!(
            notch(0.1, Accelerated),
            Some(-3.),
            "turned toward the user, it moves down"
        );
        assert_eq!(notch(-0.9996, Accelerated), Some(3.));
        assert_eq!(
            notch(-4., Accelerated),
            Some(12.),
            "a fast spin's acceleration counts"
        );
        // Linux: a line a notch, or a quarter of one from a finer wheel's four events.
        assert_eq!(notch(-1., PerNotch), Some(3.));
        assert_eq!(
            notch(-0.25, PerNotch),
            Some(0.75),
            "four of them make a notch"
        );
        // Windows: the lines its setting gives a notch.
        assert_eq!(notch(-3., Set), Some(3.));
        assert_eq!(notch(0., Accelerated), None, "nothing to scroll");
    }

    #[test]
    fn the_list_scrolls_what_isnt_a_notch() {
        let plain = Modifiers::default();
        let sideways = wheel(ScrollDelta::Lines(point(1., 0.)), plain);
        assert_eq!(
            wheel_lines(&sideways),
            None,
            "long lines scroll sideways themselves"
        );
        let pixels = wheel(
            ScrollDelta::Pixels(point(crate::ui::fixed(0.), crate::ui::fixed(-30.))),
            plain,
        );
        assert_eq!(
            wheel_lines(&pixels),
            None,
            "a trackpad scrolls as the list does"
        );
        let held = Modifiers {
            platform: true,
            ..Default::default()
        };
        let modified = wheel(ScrollDelta::Lines(point(0., -1.)), held);
        assert_eq!(
            wheel_lines(&modified),
            None,
            "a modifier leaves it to the list"
        );
    }

    #[test]
    fn an_empty_lane_bottom_starts_on_what_its_lane_rests_on() {
        let ws = workspace(
            vec![
                vec![branch("top", &[1]), branch("middle", &[2, 3])],
                vec![branch("upper", &[]), branch("lower", &[])],
            ],
            vec![
                worktree("wt", Some(3), vec![branch("wt", &[])]),
                worktree("outside", None, vec![branch("outside", &[])]),
                worktree("on-top", Some(1), vec![branch("on-top", &[])]),
            ],
        );
        let said = |kind: &str,
                    of: fn(ProjectId, Option<FullName>) -> Selection,
                    names: &[&str]| {
            (names.iter())
                .map(|name| {
                    let selection = of("project".into(), Some(full(&format!("refs/heads/{name}"))));
                    let said = nothing_committed_in(&ws, &selection, None);
                    format!("{kind}({name}): {said:?}\n")
                })
                .collect::<String>()
        };
        let said = said(
            "Branch",
            Selection::Branch,
            &["upper", "wt", "outside", "on-top"],
        ) + &said("Stack", Selection::Stack, &["lower", "wt"]);
        snapbox::assert_data_eq!(
            said,
            snapbox::str![[r#"
Branch(upper): Some("No commits above lower on this branch")
Branch(wt): Some("No commits above middle at key3 on this branch")
Branch(outside): Some("No commits above the target on this branch")
Branch(on-top): Some("No commits above top on this branch")
Stack(lower): Some("No commits above the target on these branches")
Stack(wt): Some("No commits above middle at key3 on these branches")

"#]]
        );
    }
}

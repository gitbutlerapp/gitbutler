//! The window's footer, as but-ui-react's `StatusBar`, `StatusNote`, `StatusAlert`,
//! `StatusLocation`, `StatusText`, `StatusHint` and `StatusOperation`: what needs attention at
//! the start, what you can do at the end.

use gpui::{AnyElement, Div, ElementId, Role, SharedString, Stateful, div, prelude::*};

use crate::theme::{Hue, Theme};
use crate::*;

/// The window's footer, as React's `StatusBar`: `start` holds what needs attention, notes first,
/// or one [`status_operation`] while something is under way; `end` holds [`status_hint`]s, then
/// the note that opens the commands, then at most one small outline button of the window's own.
///
/// A note that doesn't fit drops whole from the end of the start, so put them in the order they
/// matter. An operation doesn't drop: its subject and place are ellipsed instead.
pub fn status_bar(
    start: impl IntoIterator<Item = AnyElement>,
    end: impl IntoIterator<Item = AnyElement>,
    theme: &Theme,
) -> Div {
    h_flex()
        .px(dp(12.))
        .py(dp(8.))
        .gap(dp(10.))
        .bg(theme.canvas)
        .child(status_start(start, theme))
        .child(h_flex().flex_none().gap(dp(12.)).children(end))
}

/// The start of a [`status_bar`], one line tall: what wraps to a second line is out of sight, so
/// a note that doesn't fit drops whole rather than in half.
pub fn status_start(items: impl IntoIterator<Item = AnyElement>, theme: &Theme) -> Div {
    h_flex()
        .flex_1()
        .min_w_0()
        .h(dp(theme.sizes.control_sm))
        .flex_wrap()
        .overflow_hidden()
        .gap(dp(6.))
        .children(items)
}

/// A [`status_note`]'s colour, as React's `StatusNote` `tone`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StatusTone {
    /// Status and the ways in: Fetched 2m ago, 1 unread, ⌘K Commands.
    #[default]
    Default,
    /// What waits on you: what an action would leave conflicted, the counts in a
    /// [`status_alert`], and a fetch to try again (Couldn't fetch).
    Warning,
    /// Something broken: CI failed.
    Danger,
}

impl StatusTone {
    fn hue(self) -> Option<Hue> {
        match self {
            StatusTone::Default => None,
            StatusTone::Warning => Some(Hue::Warn),
            StatusTone::Danger => Some(Hue::Danger),
        }
    }
}

/// A footer button, as React's `StatusNote`: quiet text/3 at rest, text/2 under the pointer, so
/// the bar stays calm until something needs attention; `Warning` and `Danger` take their colour's
/// soft fill, as a badge does, a step stronger under the pointer. Its label states a count and what it is, never a verb.
///
/// With an `icon` and no `label` it's the glyph alone, square, and `name` says what the label
/// would have. The caller adds the click and the tooltip.
pub fn status_note(
    id: impl Into<ElementId>,
    name: impl Into<SharedString>,
    note: StatusNote,
    theme: &Theme,
) -> Stateful<Div> {
    let (text, hover_text, fill, hover) = match note.tone.hue() {
        None => (
            theme.subtle_foreground,
            theme.muted_foreground,
            None,
            theme.hover,
        ),
        Some(hue) => (
            theme.on_soft(hue),
            theme.on_soft(hue),
            Some(theme.soft(hue)),
            theme.soft_hover(hue),
        ),
    };
    let glyph_only = note.label.is_none() && note.icon_end.is_none();
    let glyph = move |icon: Icon| {
        icon_at(icon, 14.)
            .text_color(text)
            .group_hover(NOTE, move |s| s.text_color(hover_text))
    };
    h_flex()
        .id(id)
        .group(NOTE)
        .role(Role::Button)
        .aria_label(name.into())
        .flex_none()
        .gap(dp(4.))
        .h(dp(theme.sizes.control_sm))
        .px(dp(if glyph_only { 4. } else { 6. }))
        .rounded(dp(theme.shape.control))
        .text_12()
        .text_color(text)
        .whitespace_nowrap()
        .when_some(fill, |el, fill| el.bg(fill))
        .hover(move |el| el.bg(hover).text_color(hover_text))
        .children(note.icon.map(glyph))
        .children(note.label)
        .children(note.icon_end.map(glyph))
}

/// The group a [`status_note`]'s glyphs take their hover colour from.
const NOTE: &str = "status-note";

/// What a [`status_note`] shows.
#[derive(Debug, Clone, Default)]
pub struct StatusNote {
    pub tone: StatusTone,
    /// The glyph before the label.
    pub icon: Option<Icon>,
    pub label: Option<SharedString>,
    /// The glyph after the label.
    pub icon_end: Option<Icon>,
}

impl StatusNote {
    pub fn new(label: impl Into<SharedString>) -> Self {
        Self {
            label: Some(label.into()),
            ..Self::default()
        }
    }

    pub fn tone(mut self, tone: StatusTone) -> Self {
        self.tone = tone;
        self
    }

    pub fn icon(mut self, icon: Icon) -> Self {
        self.icon = Some(icon);
        self
    }

    pub fn icon_end(mut self, icon: Icon) -> Self {
        self.icon_end = Some(icon);
        self
    }
}

/// What needs resolving, behind one warning glyph in the warning note's soft fill, as React's
/// `StatusAlert`: the conflicts, its `notes` warning [`status_note`]s, one per place, as
/// "3 commits" and "2 uncommitted files". Leave out a note whose count is 0, and the whole alert
/// when both are.
pub fn status_alert(notes: impl IntoIterator<Item = AnyElement>, theme: &Theme) -> Div {
    let color = theme.on_soft(Hue::Warn);
    // Drawn as a glyph-only warning note, but it names the alert rather than opening anything,
    // so it has no hover.
    let badge = h_flex()
        .id("status-alert")
        .role(Role::Image)
        .aria_label("Conflicts")
        .flex_none()
        .h(dp(theme.sizes.control_sm))
        .px(dp(4.))
        .rounded(dp(theme.shape.control))
        .bg(theme.soft(Hue::Warn))
        .child(icon_at(Icon::Warning, 14.).text_color(color));
    h_flex()
        .flex_none()
        .gap(dp(2.))
        .child(badge)
        .children(notes)
}

/// Where edits land, as React's `StatusLocation`: the worktree the workspace writes to, by its
/// name, never a path, last in the start after the notes. `verb` is "Editing in" unless said.
pub fn status_location(
    verb: Option<SharedString>,
    place: impl Into<SharedString>,
    theme: &Theme,
) -> Div {
    let color = theme.subtle_foreground;
    h_flex()
        .flex_none()
        .gap(dp(4.))
        .h(dp(theme.sizes.control_sm))
        .px(dp(6.))
        .text_12()
        .text_color(color)
        .whitespace_nowrap()
        .child(icon_at(Icon::Edit, 14.).text_color(color))
        .child(verb.unwrap_or_else(|| "Editing in".into()))
        .child(icon_at(Icon::Folder, 14.).text_color(color))
        .child(place.into())
}

/// Plain words in the start of a [`status_bar`], quiet text/3 that isn't a way in, as React's
/// `StatusText`: where you are as you step through something, as "File 12 of 36".
pub fn status_text(text: impl Into<SharedString>, theme: &Theme) -> Div {
    div()
        .flex_none()
        .text_12()
        .text_color(theme.subtle_foreground)
        .whitespace_nowrap()
        .child(text.into())
}

/// A key and what it does, in the end of a [`status_bar`], as React's `StatusHint`. It isn't
/// clickable: the key is the way in. `keys` are written as macOS writes them, which [`kbd`]
/// shows as the platform does.
pub fn status_hint(keys: &str, label: impl Into<SharedString>, theme: &Theme) -> Div {
    h_flex()
        .flex_none()
        .gap(dp(8.))
        .text_12()
        .text_color(theme.subtle_foreground)
        .whitespace_nowrap()
        .child(kbd(keys, theme))
        .child(label.into())
}

/// What a [`status_operation`] does to what it takes, as React's `StatusOperationKind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusOperationKind {
    Move,
    Squash,
    Amend,
    Commit,
    CherryPick,
    Cut,
}

impl StatusOperationKind {
    fn glyph(self) -> Icon {
        match self {
            Self::Move => Icon::ArrowRight,
            Self::Squash | Self::Amend => Icon::Absorb,
            Self::Commit => Icon::Plus,
            Self::CherryPick => Icon::Copy,
            Self::Cut => Icon::Cut,
        }
    }

    fn verb(self) -> &'static str {
        match self {
            Self::Move => "Moving",
            Self::Squash => "Squashing",
            Self::Amend => "Amending",
            Self::Commit => "Committing",
            Self::CherryPick => "Cherry-picking",
            Self::Cut => "Cut",
        }
    }
}

/// What a [`status_operation`] says.
#[derive(Debug, Clone, Default)]
pub struct StatusOperation {
    /// The glyph and the verb, in text/pop: an operation's, or the app's own for a mode React has
    /// no kind for, as arranging tiles.
    pub verb: SharedString,
    pub icon: Option<Icon>,
    /// What it takes: one commit by its title, several as "3 commits", a branch, file or worktree
    /// by its name. Commit and amend have none, as the composer shows what they take.
    pub subject: Option<SharedString>,
    pub subject_icon: Option<Icon>,
    /// Where it lands, relative to the place: "to the top of", "below", "into".
    pub at: Option<SharedString>,
    /// What it lands on or by, as a commit's title or a branch's name.
    pub place: Option<SharedString>,
    pub place_icon: Option<Icon>,
    /// Asked for and under way: a clock, and every word in text/2.
    pub running: bool,
    /// How long a running operation has taken, once that's noticeable, as "3s".
    pub elapsed: Option<SharedString>,
}

impl StatusOperation {
    /// One of React's kinds, its glyph and verb.
    pub fn new(kind: StatusOperationKind) -> Self {
        Self {
            verb: kind.verb().into(),
            icon: Some(kind.glyph()),
            ..Self::default()
        }
    }

    /// The app's own verb, for what React has no kind for, as pushing or arranging tiles.
    pub fn verb(verb: impl Into<SharedString>, icon: Option<Icon>) -> Self {
        Self {
            verb: verb.into(),
            icon,
            ..Self::default()
        }
    }

    pub fn subject(mut self, icon: Option<Icon>, subject: impl Into<SharedString>) -> Self {
        self.subject_icon = icon;
        self.subject = Some(subject.into());
        self
    }

    pub fn at(mut self, at: impl Into<SharedString>) -> Self {
        self.at = Some(at.into());
        self
    }

    pub fn place(mut self, icon: Option<Icon>, place: impl Into<SharedString>) -> Self {
        self.place_icon = icon;
        self.place = Some(place.into());
        self
    }

    pub fn running(mut self, elapsed: Option<SharedString>) -> Self {
        self.running = true;
        self.elapsed = elapsed;
        self
    }
}

/// What's under way, in the start of a [`status_bar`] in place of its notes, as React's
/// `StatusOperation`: the glyph and verb in text/pop, then what it takes and where it lands in
/// text/2. Once asked for it's `running`: a clock in place of the glyph, the verb in text/2 too,
/// and the time taken in text/3. The subject and the place give way first when the bar runs out
/// of room, each ellipsed on its own.
pub fn status_operation(op: StatusOperation, theme: &Theme) -> Div {
    let muted = theme.muted_foreground;
    let lead = match op.running {
        true => muted,
        false => theme.primary_text,
    };
    let glyph = match op.running {
        true => Some(Icon::Clock),
        false => op.icon,
    };
    let icon = |icon: Icon, color| icon_at(icon, 14.).flex_none().text_color(color);
    let name = |text: SharedString| div().min_w_0().flex_shrink(1.).truncate().child(text);
    h_flex()
        .flex_shrink(1.)
        .min_w_0()
        .gap(dp(6.))
        .text_12()
        .text_color(muted)
        .whitespace_nowrap()
        .children(glyph.map(|glyph| icon(glyph, lead)))
        .child(div().flex_none().text_color(lead).child(op.verb))
        .children(op.subject_icon.map(|glyph| icon(glyph, muted)))
        .children(op.subject.map(name))
        .children(op.at.map(|at| div().flex_none().child(at)))
        .children(op.place_icon.map(|glyph| icon(glyph, muted)))
        .children(op.place.map(name))
        .children((op.elapsed.filter(|_| op.running)).map(|elapsed| {
            div()
                .flex_none()
                .text_color(theme.subtle_foreground)
                .child(elapsed)
        }))
}

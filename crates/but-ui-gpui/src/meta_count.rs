//! A glyph and a short value in a row's meta, as but-ui-react's `MetaCount`, and where something
//! that runs has got to, as its `MetaStatus`.

use gpui::{AnyElement, Div, Hsla, SharedString, div, prelude::*};

use crate::theme::Theme;
use crate::*;

/// What a [`meta_count`] counts, which sets its glyph and its colour, as React's `MetaCountType`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MetaCountType {
    /// Commits on the target the branch doesn't have: waiting on you, in amber.
    Behind,
    /// How many of a branch's commits are conflicted: waiting on you, in amber.
    Conflicts,
    /// Commits to send, in blue.
    Unpushed,
    /// Pushed commits rewritten since, the unpushed arrow in grey.
    Rebased,
    Commits,
    /// A branch with no commits yet, quietest of all.
    Empty,
    /// What a worktree with nothing to list is on, quietest of all.
    Head,
    /// Uncommitted changes: waiting on you, in amber.
    Uncommitted,
    Clean,
    Age,
    Branch,
    Worktrees,
    Repos,
    /// An agent at work: it needs nothing from you, so quiet.
    AgentWorking,
    /// An agent waiting for you, in amber.
    AgentWaiting,
    /// Any other program at work in a terminal, as the terminal's dots spinner.
    Running,
    /// Where a branch sits in its stack, "1/3 in stack".
    Stack,
    /// A process's CPU use while it stays low, in green.
    Cpu,
    /// The same use once it runs high, in red.
    CpuDanger,
}

impl MetaCountType {
    fn glyph(self) -> Icon {
        match self {
            Self::Behind => Icon::ArrowDown,
            Self::Conflicts => Icon::Warning,
            Self::Unpushed | Self::Rebased => Icon::ArrowUp,
            Self::Commits | Self::Empty => Icon::Commit,
            Self::Head => Icon::Anchor,
            Self::Branch => Icon::Branch,
            Self::Uncommitted | Self::Clean => Icon::Diff,
            Self::Age => Icon::Clock,
            Self::Worktrees => Icon::Folder,
            Self::Repos => Icon::Repo,
            Self::AgentWorking | Self::AgentWaiting => Icon::Robot,
            Self::Running => Icon::Spinner,
            Self::Stack => Icon::Stack,
            Self::Cpu => Icon::Cpu,
            Self::CpuDanger => Icon::CpuDanger,
        }
    }

    /// Its colour on a row selected on the solid fill: its token's other scheme's value, as
    /// React's flips the scheme there.
    fn color_on_solid(self, theme: &Theme) -> Hsla {
        let flipped = &theme.on_solid;
        match self {
            Self::Behind | Self::Uncommitted | Self::Conflicts | Self::AgentWaiting => {
                flipped.warning_text
            }
            Self::AgentWorking | Self::Empty | Self::Head => flipped.subtle_foreground,
            Self::Unpushed => flipped.info_text,
            Self::Cpu => flipped.success_text,
            Self::CpuDanger => flipped.danger_text,
            Self::Rebased
            | Self::Commits
            | Self::Clean
            | Self::Age
            | Self::Branch
            | Self::Worktrees
            | Self::Repos
            | Self::Running
            | Self::Stack => flipped.muted_foreground,
        }
    }

    fn color(self, theme: &Theme) -> Hsla {
        match self {
            Self::Behind | Self::Uncommitted | Self::Conflicts | Self::AgentWaiting => {
                theme.warning_text
            }
            Self::AgentWorking | Self::Empty | Self::Head => theme.subtle_foreground,
            Self::Unpushed => theme.info_text,
            Self::Cpu => theme.success_text,
            Self::CpuDanger => theme.danger_text,
            Self::Rebased
            | Self::Commits
            | Self::Clean
            | Self::Age
            | Self::Branch
            | Self::Worktrees
            | Self::Repos
            | Self::Running
            | Self::Stack => theme.muted_foreground,
        }
    }
}

/// A count's box: 20px tall with 3px at its sides, so counts sit flush in a row, 6px apart from
/// glyph to glyph, and a host puts no gap between them. The value gives way first.
fn count_box(color: Hsla, glyph: AnyElement, value: Option<SharedString>) -> Div {
    h_flex()
        .flex_none()
        .min_w(dp(20.))
        .min_h(dp(20.))
        .px(dp(3.))
        .py(dp(2.))
        .gap(dp(4.))
        .text_13()
        .line_height(dp(16.))
        .text_color(color)
        .child(glyph)
        .children(value.map(|value| div().min_w_0().truncate().child(value)))
}

/// A glyph and a short value in a row's meta, as React's `MetaCount`: a count, an age, a branch's
/// name, the type setting both glyph and colour. The value is the host's to format (`12`, `3d`).
/// The glyph says nothing to a screen reader: give the count an id and a tooltip saying what it
/// counts. A count is never pressed; the step that acts on it is a small button beside it.
///
/// `AgentWorking` draws the robot still, where React's waves its eyes: a gap until the robot's
/// motion is drawn here.
pub fn meta_count(kind: MetaCountType, value: Option<SharedString>, theme: &Theme) -> Div {
    meta_count_on(kind, value, false, theme)
}

/// [`meta_count`] in a row selected on the solid fill, with `solid`: in its token's other
/// scheme's value, as React's flips its scheme there, so it stays legible and keeps its hue.
pub fn meta_count_on(
    kind: MetaCountType,
    value: Option<SharedString>,
    solid: bool,
    theme: &Theme,
) -> Div {
    counted(kind, value, solid, true, theme)
}

/// A program at work, as [`MetaCountType::Running`] draws it, its dots stepping round only
/// while `turning`, as while its window shows, so a hidden one costs nothing.
pub fn running_count(turning: bool, solid: bool, theme: &Theme) -> Div {
    counted(MetaCountType::Running, None, solid, turning, theme)
}

fn counted(
    kind: MetaCountType,
    value: Option<SharedString>,
    solid: bool,
    turning: bool,
    theme: &Theme,
) -> Div {
    let color = match solid {
        true => kind.color_on_solid(theme),
        false => kind.color(theme),
    };
    let glyph = match kind {
        MetaCountType::Running => glyph_box(running_dots(color, turning)).into_any_element(),
        // A step quieter than its value, as 🍑 But UI draws it, so the value reads first.
        _ => icon_at(kind.glyph(), 14.)
            .flex_none()
            .text_color(color)
            .opacity(0.7)
            .into_any_element(),
    };
    count_box(color, glyph, value).when(
        matches!(
            kind,
            MetaCountType::AgentWorking | MetaCountType::AgentWaiting
        ),
        // The robot fills its 14px edge to edge where the other glyphs leave air around them, so
        // it keeps 1px more from the count before it.
        |el| el.ml(dp(1.)),
    )
}

/// Where the thing a [`meta_status`] names has got to, as React's `MetaStatusVariant`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MetaStatusVariant {
    /// Under way, as checks that are running: the spinner, in amber.
    Working,
    /// Done and fine: a tick, in green.
    Passed,
    /// Done and broken: a cross, in red.
    Failed,
    /// Stopped until you act: a warning, in amber.
    Warning,
    /// No result yet: the dashed ring, in grey.
    Neutral,
}

/// Where something that runs has got to, as React's `MetaStatus`: a glyph and an optional short
/// label naming the thing ("CI"), in its state's colour. Without a label it's the glyph alone;
/// give it an id and a tooltip that names both then, "Checks running".
pub fn meta_status(variant: MetaStatusVariant, label: Option<SharedString>, theme: &Theme) -> Div {
    let color = match variant {
        MetaStatusVariant::Working | MetaStatusVariant::Warning => theme.warning_text,
        MetaStatusVariant::Passed => theme.success_text,
        MetaStatusVariant::Failed => theme.danger_text,
        MetaStatusVariant::Neutral => theme.muted_foreground,
    };
    let glyph = match variant {
        MetaStatusVariant::Working => glyph_box(spinning(color, true))
            .opacity(0.7)
            .into_any_element(),
        MetaStatusVariant::Passed => status_icon(Icon::Tick, color),
        MetaStatusVariant::Failed => status_icon(Icon::Cross, color),
        MetaStatusVariant::Warning => status_icon(Icon::Warning, color),
        MetaStatusVariant::Neutral => status_icon(Icon::Pending, color),
    };
    count_box(color, glyph, label)
}

/// A 12px spinner in a glyph's 14px box.
fn glyph_box(spinner: impl IntoElement) -> Div {
    div()
        .flex_none()
        .size(dp(14.))
        .flex()
        .items_center()
        .justify_center()
        .child(spinner)
}

/// A [`meta_status`]'s glyph, a step quieter than its label, as a MetaCount's glyph is.
fn status_icon(icon: Icon, color: Hsla) -> AnyElement {
    icon_at(icon, 14.)
        .flex_none()
        .text_color(color)
        .opacity(0.7)
        .into_any_element()
}

/// How many dots [`spinning`]'s ring has, one lit a step from the top, clockwise.
const SPIN_DOTS: usize = 6;
/// A dot of [`spinning`], and the radius its centres sit on, in a `small_icon`'s box.
const SPIN_DOT: f32 = 2.7;
const SPIN_RADIUS: f32 = 4.2;
/// How strong a dot is by how many steps it is behind the lit one: the head, its tail, then
/// the faint track the rest keep, so the ring stays whole.
const SPIN_TAIL: [f32; 3] = [1., 0.65, 0.4];
const SPIN_TRACK: f32 = 0.25;

/// A ring of dots with a lit head going round while what it stands for is under way,
/// `turning` only while it shows. It steps a [`Looping`] motion, 10 times a second, each step
/// drawing the view it's in, and with it the whole window, again: an agent's spinner turns for
/// minutes, and CI for longer.
pub fn spinning(color: Hsla, turning: bool) -> impl IntoElement {
    let at = Looping::now(SPIN_DOTS);
    let dots = (0..SPIN_DOTS).map(move |dot| {
        let behind = (at.step + SPIN_DOTS - dot) % SPIN_DOTS;
        let strength = SPIN_TAIL.get(behind).copied().unwrap_or(SPIN_TRACK);
        let angle = std::f32::consts::TAU * dot as f32 / SPIN_DOTS as f32;
        let (x, y) = (
            6. + SPIN_RADIUS * angle.sin(),
            6. - SPIN_RADIUS * angle.cos(),
        );
        div()
            .absolute()
            .left(dp(x - SPIN_DOT / 2.))
            .top(dp(y - SPIN_DOT / 2.))
            .size(dp(SPIN_DOT))
            .rounded_full()
            .bg(color)
            .opacity(strength)
    });
    div()
        .relative()
        .flex_none()
        .size(dp(12.))
        .children(dots)
        .when(turning, |el| el.child(at.next()))
}

/// The dots each step of [`running_dots`] shows, as braille's: the low three bits are the left
/// column's, top down, the next three the right's. The terminal's dots spinner, ⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏.
const BRAILLE_FRAMES: [u8; 10] = [0x0b, 0x19, 0x39, 0x38, 0x3c, 0x34, 0x26, 0x27, 0x07, 0x0f];
/// A dot of [`running_dots`], and how far apart their centres are, in a `small_icon`'s box.
const BRAILLE_DOT: f32 = 2.;
const BRAILLE_PITCH: f32 = 3.5;

/// A program at work in a terminal, as the terminal's own spinner draws it: braille's dots
/// stepping round, `turning` only while it shows, on the same [`Looping`] timer as [`spinning`].
pub fn running_dots(color: Hsla, turning: bool) -> impl IntoElement {
    let at = Looping::now(BRAILLE_FRAMES.len());
    let frame = BRAILLE_FRAMES.get(at.step).copied().unwrap_or(0);
    let left = (12. - BRAILLE_PITCH - BRAILLE_DOT) / 2.;
    let top = (12. - 2. * BRAILLE_PITCH - BRAILLE_DOT) / 2.;
    let dots = (0..6)
        .filter(move |bit| frame & (1 << bit) != 0)
        .map(move |bit| {
            let (column, row) = ((bit / 3) as f32, (bit % 3) as f32);
            div()
                .absolute()
                .left(dp(left + column * BRAILLE_PITCH))
                .top(dp(top + row * BRAILLE_PITCH))
                .size(dp(BRAILLE_DOT))
                .rounded_full()
                .bg(color)
        });
    div()
        .relative()
        .flex_none()
        .size(dp(12.))
        .children(dots)
        .when(turning, |el| el.child(at.next()))
}

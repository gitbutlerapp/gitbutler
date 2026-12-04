//! How a pull request and its CI read at a glance, shared by the navigator and the branch
//! view: a glyph and colour per state, and one short line about the checks.

use gpui::Hsla;

use super::Icon;
use crate::backend::{Checks, ReviewState};
use crate::theme::{Hue, Theme};

pub fn state_glyph(state: ReviewState, theme: &Theme) -> (Icon, Hsla) {
    let glyph = match state {
        ReviewState::Open => Icon::Pr,
        ReviewState::Draft => Icon::PrDraft,
        ReviewState::Merged => Icon::BranchMerge,
        ReviewState::Closed => Icon::PrClose,
    };
    (glyph, theme.mark(state_hue(state)))
}

/// The colour a pull request's state is tinted in.
pub fn state_hue(state: ReviewState) -> Hue {
    match state {
        ReviewState::Open => Hue::Safe,
        ReviewState::Draft => Hue::Gray,
        ReviewState::Merged => Hue::Purple,
        ReviewState::Closed => Hue::Danger,
    }
}

/// A pull request's title where it names its branch: plain while open or a draft, fainter once
/// merged or closed.
#[cfg_attr(
    not(feature = "stories"),
    expect(
        dead_code,
        reason = "only the stories name a title by it, since the Branches list became rows"
    )
)]
pub fn title_color(state: ReviewState, theme: &Theme) -> Hsla {
    match state {
        ReviewState::Open | ReviewState::Draft => theme.foreground,
        ReviewState::Merged | ReviewState::Closed => theme.subtle_foreground,
    }
}

pub fn state_label(state: ReviewState) -> &'static str {
    match state {
        ReviewState::Open => "Open",
        ReviewState::Draft => "Draft",
        ReviewState::Merged => "Merged",
        ReviewState::Closed => "Closed",
    }
}

/// The checks' glyph and colour, and what they come to: running first, since that's what
/// changes next, then failures.
pub fn checks_summary(checks: Checks, theme: &Theme) -> (Icon, Hsla, String) {
    let total = checks.total();
    if checks.running > 0 {
        let mut text = format!("{} of {total} running", checks.running);
        if checks.failed > 0 {
            text.push_str(&format!(", {} failed", checks.failed));
        }
        (Icon::Clock, theme.warning_text, text)
    } else if checks.failed > 0 {
        (
            Icon::Cross,
            theme.danger_text,
            format!("{} of {total} failed", checks.failed),
        )
    } else {
        (
            Icon::Tick,
            theme.success_text,
            "All checks passed".to_owned(),
        )
    }
}

//! Where a commit is made, at the foot of the changes it takes, as but-ui-react's `CommitBox`.
//!
//! [`commit_box_folded`] is one line, where the commit goes and Commit, and [`commit_box`] the
//! message to write under where it goes, its Commit where the folded one's was, so a double click
//! commits.

use gpui::{Div, ElementId, SharedString, div, prelude::*};

use crate::theme::Theme;
use crate::*;

const PADDING: f32 = 12.;

/// How tall the folded box is, and the unfolded one's row of buttons with the room around it.
pub fn commit_box_height(theme: &Theme) -> f32 {
    theme.sizes.control + 2. * PADDING + 1.
}

fn ground(theme: &Theme) -> Div {
    div()
        .flex()
        .flex_none()
        .p(dp(PADDING))
        .border_t_1()
        .border_color(theme.border)
        .bg(theme.background)
}

/// The box folded: `target`, where the commit goes, and `commit`, which unfolds it.
pub fn commit_box_folded(
    id: impl Into<ElementId>,
    target: impl Into<SharedString>,
    commit: Button,
    theme: &Theme,
) -> Div {
    let target: SharedString = target.into();
    ground(theme)
        .items_center()
        .gap(dp(8.))
        // In line with the title of the list above.
        .pl(dp(16.))
        .child(
            h_flex()
                .id(id)
                .flex_1()
                .min_w_0()
                .gap(dp(4.))
                .text_13()
                .semibold()
                .text_color(theme.subtle_foreground)
                .child(icon_at(Icon::Branch, 14.).text_color(theme.subtle_foreground))
                .child(div().min_w_0().truncate().child(target.clone()))
                .tooltip(move |window, cx| Tooltip::keyed(target.clone(), None)(window, cx)),
        )
        .child(commit)
}

/// The box unfolded: `target` picks where the commit goes, `message` is a
/// [`commit_message`] with `write`, the AI button, at the end of its summary, and `actions` are
/// Cancel and Commit. `note` says beside them what's under way.
pub fn commit_box(
    target: impl IntoElement,
    message: impl IntoElement,
    write: Button,
    note: Option<SharedString>,
    actions: [Button; 2],
    theme: &Theme,
) -> Div {
    ground(theme)
        .flex_col()
        .gap(dp(12.))
        .child(target)
        .child(
            div().relative().child(message).child(
                h_flex()
                    .absolute()
                    .top_0()
                    .right(dp(8.))
                    .h(dp(SUMMARY_HEIGHT))
                    .child(write),
            ),
        )
        .child(
            h_flex()
                // In a pane too narrow for both buttons, Commit keeps its place.
                .justify_end()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_12()
                        .text_color(theme.subtle_foreground)
                        .children(note),
                )
                .child(h_flex().flex_none().gap(dp(8.)).children(actions)),
        )
}

const SUMMARY_HEIGHT: f32 = 42.;

/// The box's message, its `summary` over its `body` in one frame, ringed while either has the
/// keys. Each fills its part, so all of it takes a click.
pub fn commit_message(
    summary: impl IntoElement,
    body: impl IntoElement,
    focused: bool,
    theme: &Theme,
) -> Div {
    v_flex()
        .rounded(dp(theme.shape.control))
        .border_1()
        .border_color(if focused { theme.ring } else { theme.border })
        .bg(theme.background)
        .child(
            div()
                .h(dp(SUMMARY_HEIGHT))
                .border_b_1()
                .border_color(theme.border)
                .child(summary),
        )
        .child(body)
}

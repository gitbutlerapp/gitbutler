//! A surface with nothing in it, as but-ui-react's `EmptyState`.

use gpui::{AnyElement, App, SharedString, div, prelude::*};

use crate::illustration::{Illustration, illustration};
use crate::theme::Theme;
use crate::*;

/// An empty `title` or `detail` is left out. The bottom padding lifts the block a little above
/// the middle, where it reads as centred.
pub fn empty_state(
    drawing: Option<Illustration>,
    title: impl Into<SharedString>,
    detail: impl Into<SharedString>,
    theme: &Theme,
    cx: &App,
) -> AnyElement {
    let (title, detail): (SharedString, SharedString) = (title.into(), detail.into());
    v_flex()
        .size_full()
        .overflow_hidden()
        .items_center()
        .justify_center()
        .px(dp(32.))
        .pb(dp(60.))
        .text_center()
        .child(
            v_flex()
                .max_w(dp(350.))
                // So a short pane shrinks the drawing rather than clip it.
                .min_h_0()
                .items_center()
                .gap(dp(24.))
                .children(drawing.map(|drawing| illustration(drawing, theme, cx)))
                .child(
                    v_flex()
                        .items_center()
                        .gap(dp(8.))
                        .when(!title.is_empty(), |el| {
                            el.child(
                                div()
                                    .text_14()
                                    .semibold()
                                    .text_color(theme.foreground)
                                    .child(title),
                            )
                        })
                        .when(!detail.is_empty(), |el| el.child(muted(detail, theme))),
                ),
        )
        .into_any_element()
}

/// How tall [`empty_state_tidy`] is with a title, a detail and a row of medium buttons, so a host
/// that lays out by its rows' heights, as a sidebar's drawer does, can count it.
pub const EMPTY_TIDY_HEIGHT: f32 =
    14. * crate::text::LINE_HEIGHT_BODY + 6. + 13. * crate::text::LINE_HEIGHT_BODY + 12. + 24.;

/// How tall [`empty_state_tidy`] is with no title, a detail and a row of medium buttons, as a
/// card with a missing project's folder says so under its heading.
pub const EMPTY_TIDY_DETAIL_HEIGHT: f32 = 13. * crate::text::LINE_HEIGHT_BODY + 12. + 24.;

/// How tall [`empty_state_tidy`] is with a title or not, `lines` lines of detail, and a row of
/// medium buttons or not.
pub fn empty_tidy_height(title: bool, lines: usize, actions: bool) -> f32 {
    let title = if title {
        14. * crate::text::LINE_HEIGHT_BODY
    } else {
        0.
    };
    let detail = lines as f32 * 13. * crate::text::LINE_HEIGHT_BODY;
    let between = if title > 0. && lines > 0 { 6. } else { 0. };
    let actions = if actions { 12. + 24. } else { 0. };
    title + between + detail + actions
}

/// A few rows with nothing in them, as but-ui-react's `EmptyState` with `variant="tidy"`: the
/// title and the detail closed up, 6 apart, and 12 over the `actions`, medium buttons, at most
/// two. As tall as its content and up to 320 wide, centred; the host's padding is the room
/// around it. Each line keeps to one, cut short, where React's wraps, so a host can count its
/// height ([`EMPTY_TIDY_HEIGHT`], [`empty_tidy_height`]). A `\n` in `detail` starts another
/// line, as Figma's are broken by hand.
pub fn empty_state_tidy(
    title: impl Into<SharedString>,
    detail: impl Into<SharedString>,
    actions: impl IntoIterator<Item = AnyElement>,
    theme: &Theme,
) -> gpui::Div {
    tidy(title.into(), detail.into(), actions, false, theme)
}

/// [`empty_state_tidy`] with `align="start"`, for an empty section in a list that reads from the
/// left edge, as a sidebar's stack of cards does: flush with the rows it stands in for, their
/// width, rather than centred in a measure of its own.
pub fn empty_state_tidy_start(
    title: impl Into<SharedString>,
    detail: impl Into<SharedString>,
    actions: impl IntoIterator<Item = AnyElement>,
    theme: &Theme,
) -> gpui::Div {
    tidy(title.into(), detail.into(), actions, true, theme)
}

fn tidy(
    title: SharedString,
    detail: SharedString,
    actions: impl IntoIterator<Item = AnyElement>,
    start: bool,
    theme: &Theme,
) -> gpui::Div {
    let actions: Vec<AnyElement> = actions.into_iter().collect();
    let line = || div().w_full().min_w_0().truncate();
    let column = || {
        let el = v_flex().w_full();
        match start {
            true => el.items_start(),
            false => el.items_center(),
        }
    };
    let block = column().gap(dp(12.));
    match start {
        true => block,
        false => block.max_w(dp(320.)).mx_auto().text_center(),
    }
    .child(
        column()
            .gap(dp(6.))
            .when(!title.is_empty(), |el| {
                el.child(
                    line()
                        .text_14()
                        .semibold()
                        .body()
                        .text_color(theme.foreground)
                        .child(title),
                )
            })
            .when(!detail.is_empty(), |el| {
                el.child(column().children(detail.split('\n').map(|text| {
                    line()
                        .text_13()
                        .body()
                        .text_color(theme.muted_foreground)
                        .child(SharedString::from(text.to_owned()))
                })))
            }),
    )
    .when(!actions.is_empty(), |el| {
        el.child(h_flex().gap(dp(6.)).children(actions))
    })
}

//! A closed choice from a short list, as but-ui-react's `Select`.

use gpui::{Div, ElementId, Hsla, Role, SharedString, Stateful, div, prelude::*};

use crate::theme::Theme;
use crate::*;

/// The trigger only: the list it opens is the caller's. Unlike `Select`, it's as wide as its
/// choice rather than its field.
pub fn select(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    theme: &Theme,
) -> Stateful<Div> {
    pickable(trigger(id, theme), theme)
        .child(div().min_w_0().truncate().child(label.into()))
        .child(chevron(theme))
}

/// A [`select`] as wide as its field, led by its choice's `glyph` in `ink`, as `Select` with an
/// item's `icon`. While its list is `open` its edge stays as under the pointer.
pub fn select_led(
    id: impl Into<ElementId>,
    glyph: Icon,
    ink: Hsla,
    label: impl Into<SharedString>,
    open: bool,
    theme: &Theme,
) -> Stateful<Div> {
    pickable(trigger(id, theme), theme)
        .w_full()
        .when(open, |el| el.border_color(theme.border_hover))
        .child(icon(glyph).text_color(ink))
        .child(div().flex_1().min_w_0().truncate().child(label.into()))
        .child(chevron(theme))
}

/// A [`select`] that can't be changed now, as a disabled field: a muted ground and its choice
/// in subtle text, saying `why` in its tooltip.
pub fn select_disabled(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    why: impl Into<SharedString>,
    theme: &Theme,
) -> Stateful<Div> {
    fixed_choice(trigger(id, theme), why, theme)
        .child(div().min_w_0().truncate().child(label.into()))
        .child(icon(Icon::ChevronDown).text_color(theme.subtle_foreground))
}

/// A [`select_led`] that can't be changed now, as [`select_disabled`].
pub fn select_led_disabled(
    id: impl Into<ElementId>,
    glyph: Icon,
    ink: Hsla,
    label: impl Into<SharedString>,
    why: impl Into<SharedString>,
    theme: &Theme,
) -> Stateful<Div> {
    fixed_choice(trigger(id, theme), why, theme)
        .w_full()
        .child(icon(glyph).text_color(ink))
        .child(div().flex_1().min_w_0().truncate().child(label.into()))
}

fn trigger(id: impl Into<ElementId>, theme: &Theme) -> Stateful<Div> {
    h_flex()
        .id(id)
        .role(Role::ComboBox)
        .flex_none()
        .h(dp(theme.sizes.control))
        .px(dp(8. + theme.sizes.padding))
        .gap(dp(8.))
        .rounded(dp(theme.shape.control))
        .border_1()
        .border_color(theme.border)
        .text_13()
}

fn pickable(el: Stateful<Div>, theme: &Theme) -> Stateful<Div> {
    tab_stop(el, theme)
        .bg(theme.background)
        .text_color(theme.foreground)
        .hover(|el| el.border_color(theme.border_hover))
}

fn fixed_choice(el: Stateful<Div>, why: impl Into<SharedString>, theme: &Theme) -> Stateful<Div> {
    let why: SharedString = why.into();
    el.bg(theme.muted)
        .text_color(theme.subtle_foreground)
        .tooltip(move |window, cx| Tooltip::keyed(why.clone(), None)(window, cx))
}

fn chevron(theme: &Theme) -> impl IntoElement {
    icon(Icon::ChevronDown)
        .text_color(theme.foreground)
        .opacity(0.7)
}

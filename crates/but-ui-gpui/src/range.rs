//! A number found by feel on a track, as but-ui-react's `Range` without its header, scale and
//! keys.

use std::rc::Rc;

use gpui::{
    App, CursorStyle, DispatchPhase, Div, ElementId, Entity, HitboxBehavior, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Role, SharedString, Window, canvas, div,
    prelude::*, relative,
};

use crate::theme::Theme;
use crate::*;

/// The thumb at rest, and how wide it is under the pointer or held.
const THUMB: (f32, f32) = (13., 16.);
const THUMB_WIDE: f32 = 16.;

type OnChange = Box<dyn Fn(f32, &mut Window, &mut App)>;

#[derive(IntoElement)]
pub struct Range {
    id: ElementId,
    label: SharedString,
    value: f32,
    on_change: OnChange,
}

/// A range from 0 to 1 at `value`, as wide as what it's in, `label` naming it to screen readers.
/// `on_change` hears each step of a drag, and redraws the view.
pub fn range(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    value: f32,
    on_change: impl Fn(f32, &mut Window, &mut App) + 'static,
) -> Range {
    Range {
        id: id.into(),
        label: label.into(),
        value,
        on_change: Box::new(on_change),
    }
}

impl RenderOnce for Range {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let held = window.use_keyed_state(self.id.clone(), cx, |_, _| false);
        let theme = Theme::get(cx);
        let (width, height) = THUMB;
        let line = || div().absolute().h(dp(4.)).rounded(dp(theme.shape.control));
        h_flex()
            .id(self.id)
            .role(Role::Slider)
            .aria_label(self.label)
            .aria_numeric_value(self.value.into())
            .aria_min_numeric_value(0.)
            .aria_max_numeric_value(1.)
            .relative()
            .w_full()
            .h(dp(height + 4.))
            .child(line().w_full().bg(theme.border))
            // As far as the thumb's left edge goes, so the thumb stays inside the track.
            .child(
                h_flex()
                    .absolute()
                    .left_0()
                    .right(dp(width))
                    .h_full()
                    .child(line().w(relative(self.value)).bg(theme.inverse))
                    .child(
                        h_flex()
                            .group("range-thumb")
                            .absolute()
                            .left(relative(self.value))
                            .w(dp(width))
                            .justify_center()
                            .child(range_thumb("range-thumb", *held.read(cx), theme)),
                    ),
            )
            .child(slide(
                held,
                width / 2.,
                CursorStyle::ClosedHand,
                self.on_change,
            ))
    }
}

/// A [`Range`]'s thumb, which widens and shows its grip while `held` or `group` is under the
/// pointer.
pub fn range_thumb(group: &'static str, held: bool, theme: &Theme) -> Div {
    let (width, height) = THUMB;
    h_flex()
        .flex_none()
        .justify_center()
        .w(dp(if held { THUMB_WIDE } else { width }))
        .group_hover(group, |el| el.w(dp(THUMB_WIDE)))
        .h(dp(height))
        .rounded(dp(theme.shape.xs))
        .border(fixed(1.5))
        .border_color(theme.inverse)
        .bg(theme.background)
        .child(
            div()
                .w(dp(3.))
                .h(dp(6.))
                .border_l_1()
                .border_r_1()
                .border_color(theme.subtle_foreground)
                .opacity(if held { 1. } else { 0. })
                .group_hover(group, |el| el.opacity(1.)),
        )
}

/// Laid over what it's in, it tells `on_change` how far across that the pointer is, from 0 to 1,
/// as it's pressed there and until it's let go, wherever it goes meanwhile. `inset` is how far in
/// from either side 0 and 1 are. `held` is true while pressed, with `cursor` over the window.
pub fn slide(
    held: Entity<bool>,
    inset: f32,
    cursor: CursorStyle,
    on_change: impl Fn(f32, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    canvas(
        |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
        move |bounds, hitbox, window, cx| {
            if *held.read(cx) {
                window.set_window_cursor_style(cursor);
            }
            let inset = Theme::get(cx).scaled(inset);
            let moved_to = Rc::new(move |x: Pixels, window: &mut Window, cx: &mut App| {
                let at = (x - bounds.left() - inset) / (bounds.size.width - inset * 2.);
                on_change(at.clamp(0., 1.), window, cx);
            });
            window.on_mouse_event({
                let (held, moved_to) = (held.clone(), moved_to.clone());
                move |event: &MouseDownEvent, phase, window, cx| {
                    if phase == DispatchPhase::Bubble
                        && event.button == MouseButton::Left
                        && hitbox.is_hovered(window)
                    {
                        held.write(cx, true);
                        moved_to(event.position.x, window, cx);
                    }
                }
            });
            window.on_mouse_event({
                let held = held.clone();
                move |event: &MouseMoveEvent, phase, window, cx| {
                    // First in line while dragging, so nothing under the pointer reacts.
                    if phase == DispatchPhase::Capture && *held.read(cx) && event.dragging() {
                        moved_to(event.position.x, window, cx);
                        cx.stop_propagation();
                    }
                }
            });
            window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| {
                if phase == DispatchPhase::Capture && *held.read(cx) {
                    held.write(cx, false);
                }
            });
        },
    )
    .absolute()
    .inset_0()
}

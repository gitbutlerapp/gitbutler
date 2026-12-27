//! An image's two sides in a diff: next to each other, or one over the other to swipe between
//! or fade between.

use std::rc::Rc;

use gpui::{
    App, Bounds, ContentMask, Corners, CursorStyle, Div, ElementId, Hsla, Role, Window, canvas,
    div, img, point, prelude::*, relative, size,
};

use super::{Text, dp, fixed, h_flex, range, range_thumb, segmented, slide, v_flex};
use crate::backend::Picture;
use crate::theme::Theme;

/// The most an image is drawn tall, in points.
const TALLEST: f32 = 600.;

/// What an image's frame adds around it, its padding and border on both sides.
const FRAME: f32 = 14.;

/// How an image with two sides shows them.
#[derive(Clone, Copy, Default)]
pub enum ImageView {
    /// Next to each other.
    #[default]
    TwoUp,
    /// The old side left of a divider and the new one right of it, this far across from 0 to 1.
    Swipe(f32),
    /// The new side over the old, this opaque from 0 to 1.
    OnionSkin(f32),
}

/// An image's sides as `view` shows them, `on_view` hearing another one picked or a drag in this
/// one. An added or deleted image has one side, and nothing to pick.
pub fn image_diff(
    id: usize,
    before: Option<&Picture>,
    after: Option<&Picture>,
    view: ImageView,
    on_view: impl Fn(ImageView, &mut App) + 'static,
    theme: &Theme,
) -> Div {
    let (removed, added) = (theme.derived.diff_removed, theme.derived.diff_added);
    let card = v_flex()
        .gap(dp(12.))
        .p(dp(12.))
        .border_b_1()
        .rounded_b(dp(theme.shape.card));
    let (Some(before), Some(after)) = (before, after) else {
        return card
            .children(before.map(|picture| side("Deleted", picture, removed, theme)))
            .children(after.map(|picture| side("Added", picture, added, theme)));
    };
    // Both sides together, each in the top left corner at its own size, so what's above and left
    // of a change in size still lines up.
    let whole = (
        before.width.max(after.width),
        before.height.max(after.height),
    );
    let on_view: OnView = Rc::new(on_view);
    let views = [
        ("2-up", ImageView::TwoUp),
        ("Swipe", ImageView::Swipe(0.5)),
        ("Onion skin", ImageView::OnionSkin(0.5)),
    ]
    .map(|(label, to)| {
        let on_view = on_view.clone();
        let picked = std::mem::discriminant(&to) == std::mem::discriminant(&view);
        // Picked again, it would put the divider or the slider back in the middle.
        let segment = (div().id((label, id)).child(label))
            .when(!picked, |el| el.on_click(move |_, _, cx| on_view(to, cx)));
        (segment, picked)
    });
    let shown = match view {
        ImageView::TwoUp => h_flex()
            .items_start()
            .gap(dp(16.))
            .child(side("Before", before, removed, theme))
            .child(side("After", after, added, theme)),
        ImageView::Swipe(at) => {
            let swipe = Swipe {
                id: ("swipe", id).into(),
                sides: [before.clone(), after.clone()],
                whole,
                at,
                on_view,
            };
            overlaid(whole, div().flex_1(), swipe, theme)
        }
        ImageView::OnionSkin(at) => {
            let fade = range(("onion-skin", id), "How much of After shows", at, {
                move |at, _, cx| on_view(ImageView::OnionSkin(at), cx)
            });
            let layer = |picture: &Picture, opacity: f32| {
                img(picture.image.clone())
                    .absolute()
                    .top_0()
                    .left_0()
                    .w(relative(picture.width / whole.0))
                    .h(relative(picture.height / whole.1))
                    .opacity(opacity)
            };
            // The old side goes only at the end: faded evenly with the new one, both would let
            // the ground through, and never faded, it'd show where the new one is transparent.
            let images = div()
                .size_full()
                .child(layer(before, 1. - at.powi(16)))
                .child(layer(after, at));
            overlaid(whole, fade, images, theme)
        }
    };
    card.child(h_flex().child(segmented(true, theme, views)))
        .child(shown)
}

fn label(text: &'static str, theme: &Theme) -> Div {
    div()
        .flex_none()
        .text_11()
        .text_color(theme.muted_foreground)
        .child(text)
}

/// One side in a frame of its own, under its name.
fn side(name: &'static str, picture: &Picture, tint: Hsla, theme: &Theme) -> Div {
    let drawn = img(picture.image.clone()).size_full();
    v_flex()
        .flex_1()
        .min_w_0()
        .gap(dp(6.))
        .items_center()
        .child(label(name, theme))
        .child(frame((picture.width, picture.height), drawn, tint, theme))
}

/// Both sides in one frame of `whole`'s size, under their names with `between` them.
fn overlaid(
    whole: (f32, f32),
    between: impl IntoElement,
    images: impl IntoElement,
    theme: &Theme,
) -> Div {
    let names = h_flex()
        .w_full()
        // Room for the names and what's between them over a small image.
        .max_w(dp(width_in_frame(whole).max(240.) + FRAME))
        .h(dp(20.))
        .gap(dp(10.))
        .child(label("Before", theme))
        .child(between)
        .child(label("After", theme));
    v_flex()
        .gap(dp(6.))
        .items_center()
        .child(names)
        .child(frame(whole, images, theme.border, theme))
}

/// How wide an image `width` by `height` is drawn where there's room for it.
fn width_in_frame((width, height): (f32, f32)) -> f32 {
    width.min(TALLEST * width / height)
}

/// A frame hugging what's `size`: at its own size but no taller than [`TALLEST`], and narrower as
/// the pane is, its height following its width. gpui's img alone keeps its height as the pane
/// squeezes its width.
fn frame(size: (f32, f32), child: impl IntoElement, tint: Hsla, theme: &Theme) -> Div {
    div()
        .w_full()
        .max_w(dp(width_in_frame(size) + FRAME))
        .p(dp(6.))
        .rounded(dp(theme.shape.control))
        .border_1()
        .border_color(tint)
        .child(
            div()
                .relative()
                .w_full()
                .aspect_ratio(size.0 / size.1)
                .child(child),
        )
}

type OnView = Rc<dyn Fn(ImageView, &mut App)>;

/// The old side left of a divider and the new one right of it, dragged anywhere on them.
#[derive(IntoElement)]
struct Swipe {
    id: ElementId,
    sides: [Picture; 2],
    whole: (f32, f32),
    at: f32,
    on_view: OnView,
}

impl RenderOnce for Swipe {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let held = window.use_keyed_state(self.id.clone(), cx, |_, _| false);
        let theme = Theme::get(cx);
        let (sides, whole, at, on_view) = (self.sides, self.whole, self.at, self.on_view);
        let divider = h_flex()
            .absolute()
            .top_0()
            .bottom_0()
            .left(relative(at))
            .w(fixed(0.))
            .justify_center()
            // Light between dark, or dark between light, to show on any image.
            .child(
                div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left(fixed(-1.5))
                    .w(fixed(3.))
                    .border_l_1()
                    .border_r_1()
                    .border_color(theme.inverse)
                    .bg(theme.background),
            )
            .child(range_thumb("swipe", *held.read(cx), theme));
        let images = canvas(
            |_, _, _| {},
            move |bounds, _, window, _| {
                let middle = bounds.left() + bounds.size.width * at;
                let halves = [
                    Bounds::from_corners(bounds.origin, point(middle, bounds.bottom())),
                    Bounds::from_corners(point(middle, bounds.top()), bounds.bottom_right()),
                ];
                for (picture, half) in sides.iter().zip(halves) {
                    let drawn = size(
                        bounds.size.width * (picture.width / whole.0),
                        bounds.size.height * (picture.height / whole.1),
                    );
                    let drawn = Bounds::new(bounds.origin, drawn);
                    // Masked rather than cropped, which goes by whole pixels of the image and
                    // would shift it as the divider moves.
                    window.with_content_mask(Some(ContentMask { bounds: half }), |window| {
                        let (image, corners) = (picture.image.clone(), Corners::default());
                        (window.paint_image(drawn, drawn, corners, image, 0, false)).ok();
                    });
                }
            },
        );
        div()
            .id(self.id)
            .role(Role::Slider)
            .aria_label("How much of Before shows")
            .aria_numeric_value(at.into())
            .aria_min_numeric_value(0.)
            .aria_max_numeric_value(1.)
            .group("swipe")
            .relative()
            .size_full()
            .cursor(CursorStyle::ResizeLeftRight)
            .child(images.size_full())
            .child(divider)
            .child(slide(
                held,
                0.,
                CursorStyle::ResizeLeftRight,
                move |at, _, cx| on_view(ImageView::Swipe(at), cx),
            ))
    }
}

use gpui::{Context, Div, Stateful, Window, div, prelude::*};

use super::{Example, example, page, section, variant};
use crate::theme::Theme;
use crate::ui::{Icon, count_badge, dp, icon_at, icon_segmented, segmented};

const THEMES: [(Icon, &str); 3] = [
    (Icon::ThemeSystem, "System"),
    (Icon::ThemeLight, "Light"),
    (Icon::ThemeDark, "Dark"),
];

/// The stories of `SegmentedControl.stories.tsx` this client can draw, each with its first
/// segment picked. `Fill`, `Unavailable` and `WithShortcuts` need segments that share the width,
/// a disabled one and a button's quieter keys, which GPUI's control doesn't have yet.
pub(super) const EXAMPLES: [Example; 5] = [
    Example {
        id: "components-segmentedcontrol--default",
        name: "Default",
        draw: |theme| segmented(false, theme, labels(&["Split", "Unified"])).into_any_element(),
    },
    Example {
        id: "components-segmentedcontrol--theme",
        name: "Theme",
        draw: |theme| {
            let segments = THEMES.into_iter().enumerate().map(|(ix, (glyph, label))| {
                let on = ix == 0;
                let color = if on {
                    theme.foreground
                } else {
                    theme.muted_foreground
                };
                let segment = div()
                    .id(label)
                    .gap(dp(6.))
                    .child(icon_at(glyph, 16.).text_color(color))
                    .child(label);
                (segment, on)
            });
            segmented(false, theme, segments).into_any_element()
        },
    },
    Example {
        id: "components-segmentedcontrol--icon-only",
        name: "Icon Only",
        draw: |theme| {
            let segments = THEMES.into_iter().enumerate();
            let segments = segments
                .map(|(ix, (glyph, label))| (div().id(label).aria_label(label), glyph, ix == 0));
            icon_segmented(false, theme, segments).into_any_element()
        },
    },
    Example {
        id: "components-segmentedcontrol--notifications",
        name: "Notifications",
        draw: |theme| {
            let sides = [("Humans", 2), ("Agents", 5)].into_iter().enumerate();
            let segments = sides.map(|(ix, (label, count))| {
                let segment = div()
                    .id(label)
                    .gap(dp(4.))
                    .child(label)
                    .child(count_badge(count, theme));
                (segment, ix == 0)
            });
            segmented(true, theme, segments).into_any_element()
        },
    },
    Example {
        id: "components-segmentedcontrol--time-range",
        name: "Time Range",
        draw: |theme| segmented(true, theme, labels(&["1h", "24h", "7d"])).into_any_element(),
    },
];

/// Segments of only a label, the first picked.
fn labels(labels: &[&'static str]) -> Vec<(Stateful<Div>, bool)> {
    segments(labels, 0, |label, _| div().id(label).child(label))
}

const VIEWS: [&str; 2] = ["Unified", "Split"];
const WHOSE: [&str; 3] = ["All", "Mine", "Others"];

#[derive(Default)]
pub struct SegmentedStory {
    view: usize,
    whose: usize,
}

impl Render for SegmentedStory {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::get(cx);
        let views = segments(&VIEWS, self.view, |label, ix| {
            div()
                .id(("view", ix))
                .child(label)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.view = ix;
                    cx.notify();
                }))
        });
        let whose = segments(&WHOSE, self.whose, |label, ix| {
            div()
                .id(("whose", ix))
                .child(label)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.whose = ix;
                    cx.notify();
                }))
        });
        page(
            EXAMPLES
                .into_iter()
                .map(|e| example(e, theme))
                .chain([section(
                    "Pressed, a segment is picked",
                    theme,
                    [
                        variant("Regular", theme, segmented(false, theme, views)),
                        variant("Small", theme, segmented(true, theme, whose)),
                    ],
                )]),
        )
    }
}

/// `labels` as segments built by `segment`, the one at `picked` picked.
fn segments(
    labels: &[&'static str],
    picked: usize,
    mut segment: impl FnMut(&'static str, usize) -> Stateful<Div>,
) -> Vec<(Stateful<Div>, bool)> {
    (labels.iter().enumerate())
        .map(|(ix, label)| (segment(label, ix), ix == picked))
        .collect()
}

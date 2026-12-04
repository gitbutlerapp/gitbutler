use gpui::{AnyElement, App, ClickEvent, Context, Div, ScrollHandle, Window, div, prelude::*};

use super::{Example, docs_ground, example, page};
use crate::theme::Theme;
use crate::ui::{
    ButtonStyle, Icon, TagSize, Text, avatar, button, dp, filter_input, group_label, h_flex,
    icon_at, list_sticky_header, tag, v_flex,
};

fn nothing(_: &ClickEvent, _: &mut Window, _: &mut App) {}

/// A field's look with nothing typed, as `field_leading` draws one: its examples are drawn
/// without a live field to type in.
fn empty_field(theme: &Theme) -> Div {
    h_flex()
        .h(dp(theme.sizes.control))
        .px(dp(8.))
        .gap(dp(8.))
        .rounded(dp(theme.shape.control))
        .border_1()
        .border_color(theme.border)
        .bg(theme.background)
        .text_13()
        .text_color(theme.subtle_foreground)
        .child(icon_at(Icon::Filter, 16.).text_color(theme.subtle_foreground))
        .child("Filter commits")
}

/// The docs site's ground the examples are drawn on, which the tags fade into; a story knows
/// its theme's appearance only from its ground.
fn story_ground(theme: &Theme) -> gpui::Hsla {
    docs_ground(theme.background.l < 0.5)
}

thread_local! {
    /// How far each story's tags are scrolled, kept across the frames the stories draw.
    static SCROLLS: [ScrollHandle; 2] = Default::default();
}

/// A field with `picks` picked, each a removable tag, and the bin, as React's `Filtering`.
fn filtering(ix: usize, picks: &[(Icon, &'static str)], theme: &Theme) -> AnyElement {
    let tags = (picks.iter().enumerate())
        .map(|(n, (icon, label))| {
            tag(("pick", n), *label)
                .icon(*icon)
                .on_remove(nothing)
                .build(theme)
                .into_any_element()
        })
        .collect();
    let scroll = SCROLLS.with(|scrolls| scrolls.get(ix).cloned().unwrap_or_default());
    div()
        .w(dp(373.))
        .child(filter_input(
            ("filters", ix),
            empty_field(theme),
            tags,
            &scroll,
            Some(nothing),
            story_ground(theme),
        ))
        .into_any_element()
}

/// The stories of `Tag.stories.tsx`, `FilterInput.stories.tsx`, `GroupLabel.stories.tsx` and
/// `ListStickyHeader.stories.tsx`.
pub(super) const EXAMPLES: [Example; 11] = [
    Example {
        id: "components-tag--default",
        name: "Default",
        draw: |theme| {
            tag("tag", "crates/but-gpui")
                .icon(Icon::Folder)
                .build(theme)
                .into_any_element()
        },
    },
    Example {
        id: "components-tag--removable",
        name: "Removable",
        draw: |theme| {
            tag("tag", "crates/but-gpui")
                .icon(Icon::Folder)
                .on_remove(nothing)
                .build(theme)
                .into_any_element()
        },
    },
    Example {
        id: "components-tag--person",
        name: "Person",
        draw: |theme| {
            tag("tag", "Pavel Laptev")
                .lead(avatar("Pavel Laptev", 16., None, theme))
                .on_remove(nothing)
                .build(theme)
                .into_any_element()
        },
    },
    Example {
        id: "components-tag--small",
        name: "Small",
        draw: |theme| {
            // The size first: `no_icon_is_resized_after_its_path_is_picked` reads a `.size(`
            // after an icon's as resizing the icon.
            tag("tag", "crates/but-gpui")
                .size(TagSize::Small)
                .icon(Icon::Folder)
                .on_remove(nothing)
                .build(theme)
                .into_any_element()
        },
    },
    Example {
        id: "components-filterinput--default",
        name: "Default",
        draw: |theme| {
            div()
                .w(dp(373.))
                .child(filter_input(
                    "filter",
                    empty_field(theme),
                    Vec::new(),
                    &ScrollHandle::new(),
                    None::<fn(&ClickEvent, &mut Window, &mut App)>,
                    story_ground(theme),
                ))
                .into_any_element()
        },
    },
    Example {
        id: "components-filterinput--filters",
        name: "Filters",
        draw: |theme| {
            filtering(
                0,
                &[
                    (Icon::Folder, "crates/but-gpui"),
                    (Icon::Calendar, "10 – 14 Nov"),
                ],
                theme,
            )
        },
    },
    Example {
        id: "components-filterinput--overflowing",
        name: "Overflowing",
        draw: |theme| {
            filtering(
                1,
                &[
                    (Icon::Folder, "crates/but-gpui"),
                    (Icon::Folder, "packages/but-ui-react"),
                    (Icon::Calendar, "10 – 14 Nov"),
                ],
                theme,
            )
        },
    },
    Example {
        id: "components-grouplabel--default",
        name: "Default",
        draw: |theme| {
            v_flex()
                .w(dp(373.))
                .child(group_label("group", "Getting started", None, None, theme).build(theme))
                .into_any_element()
        },
    },
    Example {
        id: "components-grouplabel--not-in-your-workspace-yet",
        name: "Not In Your Workspace Yet",
        draw: |theme| {
            v_flex()
                .w(dp(373.))
                .child(
                    group_label("group", "Not in your workspace yet", None, None, theme)
                        .action(
                            button("update", "Update")
                                .icon(Icon::ArrowDown)
                                .small()
                                .style(ButtonStyle::Warning),
                        )
                        .build(theme),
                )
                .into_any_element()
        },
    },
    Example {
        id: "components-liststickyheader--default",
        name: "Default",
        draw: |theme| {
            v_flex()
                .w(dp(430.))
                .child(list_sticky_header(
                    group_label("sticky", "Yesterday", None, None, theme).build(theme),
                    theme,
                ))
                .into_any_element()
        },
    },
    Example {
        id: "components-liststickyheader--not-in-your-workspace-yet",
        name: "Not In Your Workspace Yet",
        draw: |theme| {
            let label = group_label("sticky", "Not in your workspace yet", None, None, theme);
            v_flex()
                .w(dp(430.))
                .child(list_sticky_header(label.build(theme), theme))
                .into_any_element()
        },
    },
];

pub struct TagStory;

impl Render for TagStory {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::get(cx);
        page(EXAMPLES.into_iter().map(|e| example(e, theme)))
    }
}

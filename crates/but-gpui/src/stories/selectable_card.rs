use gpui::{AnyElement, Context, Window, prelude::*};

use super::{Example, example, page};
use crate::theme::Theme;
use crate::ui::{Icon, dp, h_flex, icon_at, selectable_card, v_flex};

const PROVIDERS: [(&str, Icon); 4] = [
    ("OpenAI", Icon::Codex),
    ("Anthropic", Icon::Claude),
    ("Ollama", Icon::Laptop),
    ("LM Studio", Icon::Laptop),
];

/// The stories of `SelectableCard.stories.tsx` this client draws.
pub(super) const EXAMPLES: [Example; 3] = [
    Example {
        id: "components-selectablecard--default",
        name: "Default",
        draw: |theme| {
            h_flex()
                .gap(dp(8.))
                .children(
                    PROVIDERS
                        .map(|(name, glyph)| provider(name, glyph, name == "Anthropic", theme)),
                )
                .into_any_element()
        },
    },
    Example {
        id: "components-selectablecard--pictures",
        name: "Pictures",
        draw: |theme| {
            h_flex()
                .gap(dp(8.))
                .children(
                    [
                        ("GitButler", None),
                        ("Nord", None),
                        ("Solarized", Some("dark only")),
                    ]
                    .map(|(name, detail)| {
                        let card = selectable_card(name, name, name == "GitButler")
                            .picture(swatch(theme.background, theme))
                            .picture(swatch(theme.muted, theme));
                        v_flex().w(dp(240.)).child(match detail {
                            Some(detail) => card.detail(detail),
                            None => card,
                        })
                    }),
                )
                .into_any_element()
        },
    },
    Example {
        id: "components-selectablecard--disabled",
        name: "Disabled",
        draw: |theme| {
            h_flex()
                .gap(dp(8.))
                .children(PROVIDERS.into_iter().take(2).map(|(name, glyph)| {
                    v_flex().w(dp(120.)).child(
                        selectable_card(name, name, name == "OpenAI")
                            .picture(icon_at(glyph, 20.).text_color(theme.foreground))
                            .disabled_because(Some("Set a key first")),
                    )
                }))
                .into_any_element()
        },
    },
];

fn provider(name: &'static str, glyph: Icon, checked: bool, theme: &Theme) -> AnyElement {
    v_flex()
        .w(dp(120.))
        .child(
            selectable_card(name, name, checked)
                .picture(icon_at(glyph, 20.).text_color(theme.foreground)),
        )
        .into_any_element()
}

/// A stand-in for a scheme's preview: its ground and two lines of its ink.
fn swatch(ground: gpui::Hsla, theme: &Theme) -> impl IntoElement {
    v_flex()
        .flex_grow(1.)
        .h(dp(64.))
        .p(dp(10.))
        .gap(dp(6.))
        .rounded(dp(6.))
        .border_1()
        .border_color(theme.border_subtle)
        .bg(ground)
        .child(div_bar(0.7, theme))
        .child(div_bar(0.45, theme))
}

fn div_bar(width: f32, theme: &Theme) -> impl IntoElement {
    gpui::div()
        .h(dp(4.))
        .w(gpui::relative(width))
        .rounded(dp(2.))
        .bg(theme.primary)
}

pub struct SelectableCardStory;

impl Render for SelectableCardStory {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::get(cx);
        page(EXAMPLES.into_iter().map(|e| example(e, theme)))
    }
}

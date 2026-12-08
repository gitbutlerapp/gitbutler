use gpui::{Context, Window, prelude::*};

use super::{Example, example, page};
use crate::theme::Theme;
use crate::ui::{StatusLedVariant, Text, dp, h_flex, status_led};

const VARIANTS: [(StatusLedVariant, &str); 3] = [
    (StatusLedVariant::Safe, "Online"),
    (StatusLedVariant::Warning, "Reconnecting"),
    (StatusLedVariant::Gray, "Offline"),
];

/// The stories of `StatusLed.stories.tsx` this client draws. The rest put it beside a machine's
/// name, as the settings' Mesh row does.
pub(super) const EXAMPLES: [Example; 2] = [
    Example {
        id: "components-statusled--default",
        name: "Default",
        draw: |theme| status_led("led", StatusLedVariant::Safe, "Online", theme).into_any_element(),
    },
    Example {
        id: "components-statusled--variants",
        name: "Variants",
        draw: |theme| {
            h_flex()
                .gap(dp(16.))
                .children(VARIANTS.map(|(variant, label)| {
                    h_flex()
                        .gap(dp(6.))
                        .text_13()
                        .text_color(theme.foreground)
                        .child(status_led(label, variant, label, theme))
                        .child(label)
                }))
                .into_any_element()
        },
    },
];

pub struct StatusLedStory;

impl Render for StatusLedStory {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::get(cx);
        page(EXAMPLES.into_iter().map(|e| example(e, theme)))
    }
}

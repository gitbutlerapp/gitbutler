use gpui::{Context, Window, div, prelude::*};

use super::{page, section, variant};
use crate::theme::Theme;
use crate::ui::{dp, range};

#[derive(Default)]
pub struct RangeStory {
    value: f32,
}

impl Render for RangeStory {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::get(cx);
        let at = |id, value| {
            let still = range(id, "Label", value, |_, _, _| {});
            div().w(dp(170.)).child(still)
        };
        let on_change = cx.processor(|story, value, _, cx| {
            story.value = value;
            cx.notify();
        });
        let live = range("live", "Label", self.value, on_change);
        let read = format!("{:.0}", self.value * 100.);
        page([
            section(
                "Unlabelled",
                theme,
                [
                    variant("Lowest", theme, at("lowest", 0.)),
                    variant("Halfway", theme, at("halfway", 0.5)),
                    variant("Highest", theme, at("highest", 1.)),
                ],
            ),
            section(
                "Try it",
                theme,
                [variant(read, theme, div().w(dp(170.)).child(live))],
            ),
        ])
    }
}

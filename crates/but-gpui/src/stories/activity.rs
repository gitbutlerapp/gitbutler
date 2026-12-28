use gpui::{Context, Window, div, prelude::*};

use super::{framed, page, section, variant};
use crate::theme::Theme;
use crate::ui::{
    ButtonStyle, Icon, blink_once, button, dp, glow_once, h_flex, icon_at, list_row, running_dots,
    v_flex,
};

/// What moves while work is under way, and the washes that mark a row once.
#[derive(Default)]
pub struct ActivityStory {
    /// How many times the washes were asked again: each a new id, so each starts over.
    replays: usize,
}

impl Render for ActivityStory {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::get(cx);
        let n = self.replays;
        let rows = v_flex()
            .w(dp(240.))
            .py(dp(6.))
            .rounded(dp(6.))
            .bg(theme.canvas)
            .child(
                list_row("glow-row", false, theme)
                    .relative()
                    .child(glow_once(("glow", n), theme.shape.control, theme))
                    .child("An agent's commit, just in"),
            )
            .child(
                list_row("blink-row", false, theme)
                    .relative()
                    .child(blink_once(
                        ("blink", n),
                        div().absolute().inset_0().rounded(dp(4.)),
                        theme.primary_text,
                    ))
                    .child("What y just copied"),
            );
        let replay = button("replay", "Play again")
            .small()
            .style(ButtonStyle::Outline)
            .on_click(cx.listener(|this, _, _, cx| {
                this.replays += 1;
                cx.notify();
            }));
        page([
            section(
                "Under way",
                theme,
                [
                    variant(
                        "Clock",
                        theme,
                        icon_at(Icon::Clock, 14.).text_color(theme.muted_foreground),
                    ),
                    variant(
                        "A terminal's",
                        theme,
                        running_dots(theme.muted_foreground, true),
                    ),
                ],
            ),
            section(
                "Once, on a row",
                theme,
                [framed(
                    "Glow, then blink",
                    theme,
                    v_flex()
                        .gap(dp(10.))
                        .child(rows)
                        .child(h_flex().child(replay)),
                )],
            ),
        ])
    }
}

use gpui::{Context, Window, prelude::*};

use super::{page, section, variant};
use crate::theme::Theme;
use crate::ui::{Icon, crumb_menu_button, h_flex, icon_button};

pub struct CrumbMenuStory;

impl Render for CrumbMenuStory {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::get(cx);
        // The window's layout control: whether the sidebar shows, then the ⌃⌄ that picks a layout.
        let layout = |glyph: Icon, id: &'static str, tip: &'static str| {
            h_flex()
                .child(icon_button(id, glyph).tooltip(tip))
                .child(crumb_menu_button(("layout-menu", glyph as usize), "Layout"))
        };
        page([
            section(
                "States",
                theme,
                [
                    variant("Resting", theme, crumb_menu_button("resting", "Menu")),
                    variant(
                        "Its menu open",
                        theme,
                        crumb_menu_button("open", "Menu").open(true),
                    ),
                ],
            ),
            section(
                "Layout control",
                theme,
                [
                    variant(
                        "Sidebar shown",
                        theme,
                        layout(Icon::Sidebar, "shown", "Hide sidebar"),
                    ),
                    variant(
                        "Sidebar hidden",
                        theme,
                        layout(Icon::SidebarHidden, "hidden", "Show sidebar"),
                    ),
                    variant(
                        "Sidebar on top",
                        theme,
                        layout(Icon::SidebarTop, "top", "The sidebar is across the top"),
                    ),
                ],
            ),
        ])
    }
}

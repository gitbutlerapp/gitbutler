//! The window's layout control, as 🍑 But UI's location bar draws it: a glyph that shows or hides
//! the navigator, then a ⌃⌄ that picks a layout.

use gpui::{App, ClickEvent, Div, Window, prelude::*};

use crate::app::{GoBack, GoForward, ToggleDetail, ToggleNavigator};
use crate::overlays::MenuItem;
use crate::state::Store;
use crate::theme::Theme;
use crate::ui::{Icon, above_drag, crumb_menu_button, h_flex, icon_button};

/// Which of the window's panes show: both, the navigator alone, the detail alone, or the
/// navigator across the top. The navigator and the detail can't both go, so it's a choice of
/// four rather than two switches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Layout {
    Both,
    Navigator,
    Detail,
    Top,
}

impl Layout {
    /// What the window looks like in it, on its row of the menu.
    fn glyph(self) -> Icon {
        match self {
            Layout::Both => Icon::SidebarPreviewPane,
            Layout::Navigator => Icon::SidebarOnly,
            Layout::Detail => Icon::PreviewPane,
            Layout::Top => Icon::SidebarTop,
        }
    }

    /// The control's glyph: the sidebar's line, cut short while it's hidden.
    fn toggle_glyph(self) -> Icon {
        match self {
            Layout::Both | Layout::Navigator => Icon::Sidebar,
            Layout::Detail => Icon::SidebarHidden,
            Layout::Top => Icon::SidebarTop,
        }
    }
}

/// The layouts to pick from, `current` ticked. A side's keys are those of hiding the other.
pub(crate) fn layout_items(current: Layout, cx: &App) -> Vec<MenuItem> {
    let pick = |to: Layout| {
        move |app: &mut crate::app::AppView,
              window: &mut Window,
              cx: &mut gpui::Context<crate::app::AppView>| {
            app.set_layout(to, window, cx)
        }
    };
    vec![
        MenuItem::new("Show both", pick(Layout::Both))
            .icon(Layout::Both.glyph())
            .under("Layout")
            .ticked(current == Layout::Both),
        MenuItem::keyed("Sidebar", &ToggleDetail, cx, pick(Layout::Navigator))
            .icon(Layout::Navigator.glyph())
            .ticked(current == Layout::Navigator),
        MenuItem::keyed("Preview", &ToggleNavigator, cx, pick(Layout::Detail))
            .icon(Layout::Detail.glyph())
            .ticked(current == Layout::Detail),
        MenuItem::new("Sidebar on top", pick(Layout::Top))
            .icon(Layout::Top.glyph())
            .separated()
            .ticked(current == Layout::Top),
    ]
}

/// How long the pointer rests on the glyph before the hidden navigator comes out over the
/// detail, so crossing the bar doesn't flash it open.
pub(crate) const PEEK_DELAY: std::time::Duration = std::time::Duration::from_millis(300);

/// What the glyph runs as the pointer comes onto it or leaves it.
pub(crate) type HoverHandler = Box<dyn Fn(&bool, &mut Window, &mut App) + 'static>;

/// The glyph, which shows or hides the navigator as ⌘B does, then the ⌃⌄, which runs `menu` to
/// open [`layout_items`]. Across the top, the navigator has nothing to show or hide. `hover`
/// runs as the pointer comes onto the glyph and leaves it, to bring a hidden navigator out.
pub(crate) fn layout_control(
    current: Layout,
    menu: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    hover: Option<HoverHandler>,
) -> Div {
    let tip = match current {
        Layout::Detail => "Show sidebar",
        _ => "Hide sidebar",
    };
    // Where resting on it brings the navigator out, that says what it does, and the navigator
    // covers it: a tooltip would stay over the navigator.
    let toggle = icon_button("layout-toggle", current.toggle_glyph())
        .disabled_because((current == Layout::Top).then_some("The sidebar is across the top"))
        .dispatch(&ToggleNavigator);
    let toggle = match hover.is_some() {
        true => toggle.aria_label(tip),
        false => toggle.tooltip_for(tip, &ToggleNavigator),
    };
    let menu = crumb_menu_button("layout-menu", "Layout")
        .tooltip("Layout")
        .on_click(menu);
    h_flex()
        .flex_none()
        .child(above_drag(
            gpui::div()
                .id("layout-toggle-hover")
                .when_some(hover, |el, hover| {
                    el.on_hover(move |hovered, window, cx| hover(hovered, window, cx))
                })
                .child(toggle),
        ))
        .child(above_drag(gpui::div().child(menu)))
}

/// Back and Forward, as a browser's, side by side: where the selection was before, and once
/// it's gone back, after. Each says why it's off when there's nowhere to go.
pub(crate) fn travel_buttons(store: &Store) -> Div {
    let back = icon_button("go-back", Icon::ChevronLeft)
        .tooltip_for("Back", &GoBack)
        .disabled_because((!store.can_travel(true)).then_some("Nowhere to go back to"))
        .dispatch(&GoBack);
    let forward = icon_button("go-forward", Icon::ChevronRight)
        .tooltip_for("Forward", &GoForward)
        .disabled_because((!store.can_travel(false)).then_some("Nowhere to go forward to"))
        .dispatch(&GoForward);
    h_flex()
        .flex_none()
        .child(above_drag(gpui::div().child(back)))
        .child(above_drag(gpui::div().child(forward)))
}

/// The hairline between the header's groups, 18px tall, as the navigator's against the bar.
pub(crate) fn bar_rule(theme: &Theme) -> Div {
    gpui::div()
        .flex_none()
        .w(crate::ui::fixed(1.))
        .h(crate::ui::dp(18.))
        .bg(theme.border)
}

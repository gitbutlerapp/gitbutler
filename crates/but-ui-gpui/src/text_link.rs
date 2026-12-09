//! Words that open something, as but-ui-react's `TextLink`: muted and underlined at 40%, the
//! word and its line going to the foreground under the pointer.

use gpui::{
    App, ClickEvent, Div, ElementId, Role, SharedString, Stateful, Window, div, prelude::*,
};

use crate::theme::Theme;
use crate::*;

pub fn text_link(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    theme: &Theme,
) -> Stateful<Div> {
    let label: SharedString = label.into();
    let (rest, hover) = (theme.muted_foreground, theme.foreground);
    tab_stop(div().id(id), theme)
        .role(Role::Link)
        .aria_label(label.clone())
        .text_color(rest)
        .underline()
        .text_decoration_color(theme.derived.link_underline)
        .hover(move |el| el.text_color(hover).text_decoration_color(hover))
        .on_click(on_click)
        .child(label)
}

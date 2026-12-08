//! A card picked from several, as but-ui-react's `SelectableCard`: a picture of the choice, its
//! label with a detail after it, and on the one picked a 2px primary edge and a tick.

use gpui::{
    AnyElement, App, ClickEvent, ElementId, Role, SharedString, Toggled, Window, div, prelude::*,
};

use crate::theme::Theme;
use crate::*;

#[derive(IntoElement)]
pub struct SelectableCard {
    id: ElementId,
    label: SharedString,
    checked: bool,
    detail: Option<SharedString>,
    picture: Vec<AnyElement>,
    disabled: Option<SharedString>,
    on_click: Option<ClickHandler>,
}

type ClickHandler = Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>;

/// One choice of several that exclude each other, for choices a picture explains better than
/// words. It fills the width its parent gives it.
pub fn selectable_card(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    checked: bool,
) -> SelectableCard {
    SelectableCard {
        id: id.into(),
        label: label.into(),
        checked,
        detail: None,
        picture: Vec::new(),
        disabled: None,
        on_click: None,
    }
}

impl SelectableCard {
    /// A short note after the label, after a middot: "dark only".
    pub fn detail(mut self, detail: impl Into<SharedString>) -> Self {
        self.detail = Some(detail.into());
        self
    }

    /// A picture of the choice, above the label. More than one sit side by side, 8 apart.
    pub fn picture(mut self, picture: impl IntoElement) -> Self {
        self.picture.push(picture.into_any_element());
        self
    }

    /// Unpickable, faded, with `why` as its tooltip; `None` keeps an earlier reason.
    pub fn disabled_because(mut self, why: Option<impl Into<SharedString>>) -> Self {
        self.disabled = why.map(Into::into).or(self.disabled);
        self
    }

    pub fn on_click(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_click = Some(Box::new(handler));
        self
    }
}

impl RenderOnce for SelectableCard {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = Theme::get(cx);
        let enabled = self.disabled.is_none();
        let text: SharedString = match &self.detail {
            Some(detail) => format!("{} · {detail}", self.label).into(),
            None => self.label.clone(),
        };
        // The picked edge is twice as wide and the padding gives up what it takes, so the
        // picture holds still, as React's inset edge does.
        let edge = if self.checked { 2. } else { 1. };
        v_flex()
            .id(self.id)
            .role(Role::RadioButton)
            .aria_label(self.label)
            .aria_toggled(if self.checked {
                Toggled::True
            } else {
                Toggled::False
            })
            .w_full()
            .p(dp(12. - edge))
            .gap(dp(12.))
            .rounded(dp(theme.shape.card))
            .bg(theme.background)
            .map(|el| match self.checked {
                true => el.border_2().border_color(theme.primary),
                false => el.border_1().border_color(theme.border),
            })
            .when(!self.picture.is_empty(), |el| {
                el.child(h_flex().gap(dp(8.)).children(self.picture))
            })
            .child(
                h_flex()
                    .gap(dp(8.))
                    .min_h(dp(16.))
                    .child(
                        div()
                            .flex_grow(1.)
                            .min_w_0()
                            .truncate()
                            .text_13()
                            .text_color(theme.subtle_foreground)
                            .child(text),
                    )
                    .when(self.checked, |el| {
                        el.child(icon(Icon::TickCircleFill).text_color(theme.primary))
                    }),
            )
            .when(enabled && !self.checked, |el| {
                el.hover(|el| el.border_color(theme.border_hover))
            })
            .when_some(self.disabled, |el, why| {
                el.opacity(0.5).tooltip(Tooltip::text(why))
            })
            .when_some(self.on_click.filter(|_| enabled), |el, handler| {
                tab_stop(el, theme).on_click(move |event, window, cx| {
                    cx.stop_propagation();
                    handler(event, window, cx)
                })
            })
    }
}

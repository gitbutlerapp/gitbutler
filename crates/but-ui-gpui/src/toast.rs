//! A toast, one card of but-ui-react's `Toasts`: news that outlives what caused it, in the
//! window's bottom-right corner.

use gpui::{AnyElement, App, ClickEvent, ElementId, Role, SharedString, Window, div, prelude::*};

use crate::theme::{Theme, tokens};
use crate::*;

/// How the news landed, as React's `ToastType`. Only the glyph says it: every type wears the
/// same surface.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastType {
    /// Something happened worth saying, with no verdict attached.
    Info,
    /// An act that came off only in part.
    Warning,
    /// An act that failed, or refused to run.
    Error,
    /// An act that came off, where nothing else on screen shows it.
    Success,
}

type DismissHandler = Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>;

/// A glyph, a title naming what happened, a description that can hold real content, at most
/// one action under it, and a close button, 340px wide.
#[derive(IntoElement)]
pub struct Toast {
    id: ElementId,
    kind: ToastType,
    icon: Option<Icon>,
    title: SharedString,
    description: Option<AnyElement>,
    /// What screen readers read for the description.
    described: Option<SharedString>,
    action: Option<Button>,
    on_dismiss: Option<DismissHandler>,
}

pub fn toast(id: impl Into<ElementId>, kind: ToastType, title: impl Into<SharedString>) -> Toast {
    Toast {
        id: id.into(),
        kind,
        icon: None,
        title: title.into(),
        description: None,
        described: None,
        action: None,
        on_dismiss: None,
    }
}

impl Toast {
    /// In place of the type's glyph, as React's `data.icon`; the type still colours it.
    pub fn icon(mut self, icon: Icon) -> Self {
        self.icon = Some(icon);
        self
    }

    /// The detail under the title, in words.
    pub fn description(mut self, text: impl Into<SharedString>) -> Self {
        let text = text.into();
        self.described = Some(text.clone());
        self.description = Some(text.into_any_element());
        self
    }

    /// The detail under the title as something richer than words, as a breakdown of what was
    /// left behind. `said` is what screen readers read for it.
    pub fn description_with(mut self, said: impl Into<SharedString>, el: impl IntoElement) -> Self {
        self.described = Some(said.into());
        self.description = Some(el.into_any_element());
        self
    }

    /// The one way forward, under the description so its label can say what it does.
    pub fn action(mut self, action: Button) -> Self {
        self.action = Some(action);
        self
    }

    /// What the close button does. Every toast has one.
    pub fn on_dismiss(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_dismiss = Some(Box::new(handler));
        self
    }
}

impl RenderOnce for Toast {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = Theme::get(cx);
        let (glyph, color) = match self.kind {
            ToastType::Info => (Icon::Info, theme.subtle_foreground),
            ToastType::Warning => (Icon::Warning, theme.warning_mark),
            ToastType::Error => (Icon::Danger, theme.danger_mark),
            ToastType::Success => (Icon::TickCircle, theme.success_mark),
        };
        // A small button squared up to 24px at Balanced, in a 20px slot it spills 4px up and
        // out of, so it sits as far from the card's top as from its right.
        let mut close = icon_button("dismiss", Icon::Cross)
            .small()
            .square(theme.sizes.control_sm + 4.)
            .tooltip("Dismiss");
        if let Some(handler) = self.on_dismiss {
            close = close.on_click(handler);
        }
        popover(theme)
            .id(self.id)
            // A failure interrupts; the rest wait to be read.
            .role(match self.kind {
                ToastType::Error => Role::Alert,
                ToastType::Info | ToastType::Warning | ToastType::Success => Role::Status,
            })
            .aria_label(self.title.clone())
            .when_some(self.described, |el, said| el.aria_description(said))
            .w(dp(340.))
            .p(dp(tokens::PADDING_MODAL))
            // At the window's edge, where the popup's larger shadow would mostly fall off it.
            .shadow_md()
            // Clicks stop at the card, but the wheel reaches what's under it, as over a page.
            .block_mouse_except_scroll()
            .text_color(theme.popover_foreground)
            .child(
                // Everything hangs from the top, so a long description grows the card down.
                h_flex()
                    .items_start()
                    .gap(dp(tokens::SPACE_2XL))
                    .child(icon(self.icon.unwrap_or(glyph)).text_color(color))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap(dp(tokens::SPACE_2XL))
                            .child(
                                v_flex()
                                    .gap(dp(tokens::SPACE_MD))
                                    .child(div().text_14().semibold().child(self.title))
                                    .children(self.description.map(|description| {
                                        div()
                                            .text_13()
                                            .body()
                                            .text_color(theme.muted_foreground)
                                            .child(description)
                                    })),
                            )
                            .children(self.action.map(|action| h_flex().child(action))),
                    )
                    // Fences the way out off from what it would close, with more room on the
                    // words' side: a hairline that takes no room of its own.
                    .child(
                        div()
                            .flex_none()
                            .self_stretch()
                            .w(fixed(1.))
                            .ml(dp(8.))
                            .mr(fixed(-1.))
                            .bg(theme.border)
                            .opacity(0.4),
                    )
                    .child(div().flex_none().mt(dp(-4.)).mr(dp(-4.)).child(close)),
            )
    }
}

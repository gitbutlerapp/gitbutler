//! Where a page sits, as but-ui-react's `Breadcrumbs`: its levels, outermost first, a › between
//! each. The trail doesn't fold yet: GPUI's are short enough to fit, and a level that isn't ends
//! in an ellipsis. The last level is the page itself: it goes nowhere, so it's drawn
//! disabled, even when given as a link.

use gpui::{App, ClickEvent, ElementId, Role, SharedString, Window, div, prelude::*};

use crate::theme::{Theme, tokens};
use crate::*;

type ClickHandler = Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>;

#[derive(IntoElement)]
pub struct Breadcrumbs {
    id: ElementId,
    levels: Vec<(SharedString, Option<ClickHandler>)>,
}

pub fn breadcrumbs(id: impl Into<ElementId>) -> Breadcrumbs {
    Breadcrumbs {
        id: id.into(),
        levels: Vec::new(),
    }
}

impl Breadcrumbs {
    /// A level that's only a name.
    pub fn level(mut self, label: impl Into<SharedString>) -> Self {
        self.levels.push((label.into(), None));
        self
    }

    /// A level that's a link, which `handler` follows.
    pub fn link(
        mut self,
        label: impl Into<SharedString>,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.levels.push((label.into(), Some(Box::new(handler))));
        self
    }
}

impl RenderOnce for Breadcrumbs {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = Theme::get(cx);
        // A step darker under the pointer, not all the way: it is still a quiet trail.
        let hover = theme.derived.crumb_hover;
        let id = self.id;
        let last = self.levels.len().saturating_sub(1);
        h_flex()
            .id(id.clone())
            .role(Role::Navigation)
            .aria_label("Breadcrumb")
            .min_w_0()
            .gap(dp(tokens::SPACE_MD))
            .text_13()
            .text_color(theme.muted_foreground)
            .children(
                self.levels
                    .into_iter()
                    .enumerate()
                    .flat_map(|(ix, (label, link))| {
                        let separator = (ix > 0).then(|| {
                            icon_at(Icon::ChevronRight, 10.)
                                .flex_none()
                                .text_color(theme.subtle_foreground)
                                .into_any_element()
                        });
                        let crumb = div().h(dp(18.)).flex().items_center().min_w_0().truncate();
                        let level = match link.filter(|_| ix < last) {
                            Some(handler) => tab_stop(
                                crumb
                                    .id(ElementId::NamedInteger(
                                        format!("{id}-crumb").into(),
                                        ix as u64,
                                    ))
                                    .role(Role::Link)
                                    .aria_label(label.clone()),
                                theme,
                            )
                            .hover(move |el| el.text_color(hover))
                            .on_click(handler)
                            .child(label)
                            .into_any_element(),
                            None => crumb
                                .when(ix == last && ix > 0, |el| {
                                    el.text_color(theme.subtle_foreground)
                                })
                                .child(label)
                                .into_any_element(),
                        };
                        separator.into_iter().chain([level])
                    }),
            )
    }
}

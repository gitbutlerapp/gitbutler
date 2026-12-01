//! A row of tabs that switch what a pane shows, as but-ui-react's `Tabs` and `Tab`.

use std::time::{Duration, Instant};

use gpui::{
    AnyElement, App, Div, ElementId, Interactivity, Pixels, SharedString, Stateful, Window, div,
    prelude::*,
};

use crate::theme::{Theme, tokens};
use crate::*;

/// How long the underline takes to slide to the tab picked, as React's does in
/// `--but-transition-medium`, on `ease-out`.
const SLIDE: Duration = tokens::TRANSITION_MEDIUM;

/// The hover group of a [`tab`], which fades its glyph and label in together.
const GROUP: &str = "tab";

/// A tab's side padding, which the underline keeps too, so it runs under the tab's content.
fn inset(theme: &Theme) -> f32 {
    8. + theme.sizes.padding
}

/// A row of [`tab`]s, each with whether it's the selected one, as React's `Tabs`. It starts a
/// tab's padding to the left of where it's placed, so the first tab's label, not its hover
/// ground, lines up with the text around it.
///
/// Under the selected tab runs a bar along the header's edge, solid while the tabs have the keys
/// (`solid`), as a list's selected row is. Picking another tab slides it there, from wherever
/// it's drawn, so a pick partway turns it on its way; under reduced motion it's there at once.
/// The row keeps where its tabs are under `id`, so it slides only between picks in one row.
///
/// The header holding it leaves 10px below the tabs, for the underline's 6px gap and its 4px:
/// the underline then sits on the header's divider. The caller gives the row its keys.
pub fn tabs(
    id: impl Into<ElementId>,
    solid: bool,
    tabs: impl IntoIterator<Item = (Stateful<Div>, bool)>,
) -> Tabs {
    Tabs {
        id: id.into(),
        el: h_flex(),
        tabs: tabs.into_iter().collect(),
        solid,
    }
}

#[derive(IntoElement)]
pub struct Tabs {
    id: ElementId,
    el: Div,
    tabs: Vec<(Stateful<Div>, bool)>,
    solid: bool,
}

impl InteractiveElement for Tabs {
    fn interactivity(&mut self) -> &mut Interactivity {
        self.el.interactivity()
    }
}

/// Where a row's tabs and its underline were last drawn, each as its left edge and width from
/// the first tab's left edge, and the slide it's on.
#[derive(Default)]
struct Underline {
    tabs: Vec<(Pixels, Pixels)>,
    selected: Option<usize>,
    drawn: Option<(Pixels, Pixels)>,
    /// How far from the selected tab's place, left edge and width, the underline set out, and
    /// when.
    slide: Option<(Pixels, Pixels, Instant)>,
}

impl RenderOnce for Tabs {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = Theme::get(cx);
        let inset_dp = inset(theme);
        let inset = dp(inset_dp).to_pixels(window.rem_size());
        let top = dp(theme.sizes.control + 6.);
        let ink = match self.solid {
            true => theme.inverse,
            false => theme.selected_inactive,
        };
        let selected = self.tabs.iter().position(|(_, on)| *on);
        let (now, still) = (clock::now(), cx.reduce_motion());
        let state = window.use_keyed_state(self.id, cx, |_, _| Underline::default());
        let (dx, dw, moving) = state.update(cx, |line, _| {
            let under = |ix: usize| {
                let &(left, width) = line.tabs.get(ix)?;
                Some((left + inset, width - inset * 2.))
            };
            let to = selected.and_then(under);
            if line.selected != selected {
                line.selected = selected;
                line.slide = match (line.drawn, to, still) {
                    (Some(from), Some(to), false) => Some((from.0 - to.0, from.1 - to.1, now)),
                    _ => None,
                };
            }
            let (dx, dw, moving) = match line.slide {
                Some((dx, dw, since)) => {
                    let along =
                        now.saturating_duration_since(since).as_secs_f32() / SLIDE.as_secs_f32();
                    let left = 1. - easing::ease_out(along.clamp(0., 1.));
                    (dx * left, dw * left, along < 1.)
                }
                None => (Pixels::ZERO, Pixels::ZERO, false),
            };
            if !moving {
                line.slide = None;
            }
            line.drawn = to.map(|(left, width)| (left + dx, width + dw));
            (dx, dw, moving)
        });
        if moving {
            window.request_animation_frame();
        }
        self.el
            .ml(dp(-inset_dp))
            .on_children_prepainted(move |bounds, _, cx| {
                let Some(first) = bounds.first().map(|b| b.origin.x) else {
                    return;
                };
                let tabs = (bounds.iter())
                    .map(|b| (b.origin.x - first, b.size.width))
                    .collect();
                state.update(cx, |line, _| line.tabs = tabs);
            })
            .children(self.tabs.into_iter().map(|(tab, on)| {
                tab.when(on, |el| {
                    el.child(
                        div()
                            .absolute()
                            .top(top)
                            .left(inset + dx)
                            .right(inset - dx - dw)
                            .h(dp(4.))
                            .bg(ink),
                    )
                })
            }))
    }
}

/// What a [`tab`] shows, as React `Tab`'s props. A [`FluentBuilder`], so
/// what may be missing goes on with `when_some`: `.when_some(files, Tab::count)`.
pub struct Tab {
    /// The glyph before the label.
    pub icon: Option<Icon>,
    pub label: SharedString,
    /// A state the tab's contents are in, unfaded after the label: a pull request's checks.
    pub status: Option<AnyElement>,
    /// How many things the tab holds, after the label and the status.
    pub count: Option<usize>,
}

impl FluentBuilder for Tab {}

impl Tab {
    pub fn new(label: impl Into<SharedString>) -> Self {
        Self {
            icon: None,
            label: label.into(),
            status: None,
            count: None,
        }
    }

    pub fn icon(mut self, icon: Icon) -> Self {
        self.icon = Some(icon);
        self
    }

    pub fn status(mut self, status: impl IntoElement) -> Self {
        self.status = Some(status.into_any_element());
        self
    }

    pub fn count(mut self, count: usize) -> Self {
        self.count = Some(count);
        self
    }
}

/// One tab of [`tabs`], as React's `Tab`: its glyph and label faded unless it's selected or
/// under the pointer. The row draws the underline. The caller adds the click.
pub fn tab(id: impl Into<ElementId>, tab: Tab, selected: bool, theme: &Theme) -> Stateful<Div> {
    let (hover, inset) = (theme.hover, inset(theme));
    h_flex()
        .id(id)
        .group(GROUP)
        .relative()
        .flex_none()
        .h(dp(theme.sizes.control))
        // Room for the bar, 6 below, down to the header's edge.
        .mb(dp(10.))
        .gap(dp(6.))
        .px(dp(inset))
        .rounded(dp(theme.shape.control))
        .text_13()
        .semibold()
        .whitespace_nowrap()
        .text_color(theme.foreground)
        .when(!selected, |el| el.hover(move |el| el.bg(hover)))
        .children(tab.icon.map(|glyph| {
            (icon(glyph).text_color(theme.foreground).opacity(0.7))
                .when(!selected, |el| el.group_hover(GROUP, |el| el.opacity(0.8)))
        }))
        .child(
            div()
                .opacity(if selected { 0.9 } else { 0.63 })
                .group_hover(GROUP, |el| el.opacity(0.9))
                .child(tab.label),
        )
        .children(tab.status)
        .children(tab.count.map(|count| count_badge(count, theme)))
}

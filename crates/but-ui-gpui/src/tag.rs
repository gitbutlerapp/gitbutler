//! A word or two picked into a filter, as but-ui-react's `Tag`, and the field over a list that
//! shows them, as its `FilterInput`.

use gpui::{
    AnyElement, App, ClickEvent, Div, ElementId, Hsla, ScrollHandle, SharedString, Window, div,
    prelude::*,
};

use crate::theme::Theme;
use crate::*;

/// How big a [`tag`] is, as React's `TagSize`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TagSize {
    /// 20px, its label 12 semibold and its glyph 14px: a tag in a line of text or a row.
    Small,
    /// 28px, its label 13 semibold and its glyph 16px: a tag in a [`filter_input`].
    #[default]
    Regular,
}

type Remove = Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>;

/// A tag, built by [`tag`].
pub struct Tag {
    id: ElementId,
    label: SharedString,
    glyph: Option<Icon>,
    lead: Option<AnyElement>,
    size: TagSize,
    on_remove: Option<Remove>,
}

/// A word or two picked into a filter, such as an area or a person: an outline button's border
/// around its glyph and `label`, the glyph nearer the edge than words would be. Its body doesn't
/// act, so it has no hover. With [`Tag::on_remove`] it ends in a small ghost icon button with a
/// cross, close after the label, the one part that presses.
pub fn tag(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Tag {
    Tag {
        id: id.into(),
        label: label.into(),
        glyph: None,
        lead: None,
        size: TagSize::Regular,
        on_remove: None,
    }
}

impl Tag {
    /// Its glyph from the icon set, at the label's size, as an outline button's at 70%.
    pub fn icon(mut self, glyph: Icon) -> Self {
        self.glyph = Some(glyph);
        self
    }

    /// A glyph of its own, as a person's [`avatar`] at the label's size, which keeps its colours.
    pub fn lead(mut self, lead: impl IntoElement) -> Self {
        self.lead = Some(lead.into_any_element());
        self
    }

    pub fn size(mut self, size: TagSize) -> Self {
        self.size = size;
        self
    }

    /// Takes the tag away; shows the cross that does.
    pub fn on_remove(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_remove = Some(Box::new(handler));
        self
    }

    pub fn build(self, theme: &Theme) -> Div {
        let small = self.size == TagSize::Small;
        let removable = self.on_remove.is_some();
        let glyphed = self.glyph.is_some() || self.lead.is_some();
        let glyph = (self.glyph).map(|glyph| {
            icon_at(glyph, if small { 14. } else { 16. })
                .text_color(theme.foreground)
                .opacity(0.7)
                .into_any_element()
        });
        // Small at either size, close after the label.
        let remove = self.on_remove.map(|handler| {
            icon_button((self.id.clone(), "remove"), Icon::Cross)
                .tooltip(format!("Remove {}", self.label))
                .on_click(handler)
                .small()
        });
        h_flex()
            .flex_none()
            .max_w_full()
            .h(dp(if small { 20. } else { theme.sizes.control }))
            // A glyph stands nearer the edge than words do.
            .pl(dp(match (small, glyphed) {
                (true, _) => 6.,
                (false, true) => 8.,
                (false, false) => 10.,
            }))
            .pr(dp(match (small, removable) {
                (true, true) => 1.,
                (true, false) => 6.,
                (false, true) => 4.,
                (false, false) => 10.,
            }))
            .gap(dp(if small { 4. } else { 6. }))
            .border_1()
            .border_color(theme.input)
            .rounded(dp(theme.shape.control))
            .text_color(theme.foreground)
            .map(|el| match small {
                true => el.text_12(),
                false => el.text_13(),
            })
            // After the size, whose class sets a weight of its own.
            .semibold()
            .children(glyph)
            .children(self.lead)
            // The label and its cross, nearer each other than the glyph is to the label.
            .child(
                h_flex()
                    .min_w_0()
                    .gap(dp(4.))
                    .child(div().min_w_0().truncate().child(self.label))
                    .children(remove),
            )
    }
}

/// The button after a [`filter_input`]'s field whose menu picks what the list shows, as the
/// `menu` of React's `FilterInput`: whose branches, how recent, which kinds of operation. A ghost
/// icon button with the mixer glyph, named by `label`, pressed while `narrowed`, those picks
/// leaving some of the list out. The field leads with the filter glyph, for words typed, so the
/// two never show one glyph for two things. The host opens the menu `on_click`.
pub fn filter_menu(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    narrowed: bool,
) -> Button {
    icon_button(id, Icon::Mixer)
        .selected(narrowed)
        .tooltip(label)
}

/// The field over a list that narrows it, as React's `FilterInput`: the app's `field`, then
/// `menu`, a [`filter_menu`], 4 after it, and under them the filters picked elsewhere, a [`tag`]
/// each, then right after the last an outline button that clears them all with `on_clear_all`.
/// With no tags, the field alone. Past the field's width the tags and the button scroll sideways
/// together in `scroll`, which the host keeps, fading out at either edge while there's more past
/// it. React fades them with a mask; here the fade is drawn over them in `ground`, the colour the
/// field sits on.
pub fn filter_input(
    id: impl Into<ElementId>,
    field: impl IntoElement,
    menu: Option<Button>,
    tags: Vec<AnyElement>,
    scroll: &ScrollHandle,
    on_clear_all: Option<impl Fn(&ClickEvent, &mut Window, &mut App) + 'static>,
    ground: Hsla,
) -> Div {
    let id = id.into();
    let filtered = !tags.is_empty();
    let clear = on_clear_all.filter(|_| filtered).map(|handler| {
        icon_button((id.clone(), "clear-all"), Icon::Bin)
            .style(ButtonStyle::Outline)
            .tooltip("Clear all filters")
            .on_click(handler)
    });
    // As far as the last frame laid them out, which a scroll redraws: whether there's more
    // before what shows, and after it.
    let before = -scroll.offset().x > fixed(0.5);
    let after = scroll.max_offset().x + scroll.offset().x > fixed(0.5);
    #[expect(
        clippy::disallowed_methods,
        reason = "the clear end of a fade to the ground"
    )]
    let faded = ground.opacity(0.);
    v_flex()
        .min_w_0()
        .gap(dp(10.))
        .child(match menu {
            None => field.into_any_element(),
            Some(menu) => h_flex()
                .gap(dp(4.))
                .child(div().flex_1().min_w_0().child(field))
                .child(menu)
                .into_any_element(),
        })
        .when(filtered, |el| {
            el.child(
                h_flex()
                    .relative()
                    .min_w_0()
                    .child(
                        h_flex()
                            .id((id.clone(), "tags"))
                            .min_w_0()
                            .gap(dp(6.))
                            .overflow_x_scroll()
                            .track_scroll(scroll)
                            .children(tags)
                            .children(clear),
                    )
                    // As wide as React's fades, a tag's cross, each to the ground at its edge.
                    .when(before, |el| {
                        el.child(edge_fade(270., ground, faded).left_0())
                    })
                    .when(after, |el| {
                        el.child(edge_fade(90., ground, faded).right_0())
                    }),
            )
        })
}

/// A fade over the tags at one of the field's edges, from `faded` to the `ground` at `angle`.
fn edge_fade(angle: f32, ground: Hsla, faded: Hsla) -> Div {
    div()
        .absolute()
        .top_0()
        .bottom_0()
        .w(dp(27.))
        .bg(gpui::linear_gradient(
            angle,
            gpui::linear_color_stop(faded, 0.),
            gpui::linear_color_stop(ground, 1.),
        ))
}

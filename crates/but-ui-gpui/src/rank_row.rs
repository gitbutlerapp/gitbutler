//! A ranked list's rows and their parts, as but-ui-react's `RankRow`, `RankHeading`,
//! `RankCaption`, `RankFigure` and `RankBar`: an overview's People, Where it merged, Largest and
//! Releases.

use gpui::{AnyElement, Div, ElementId, Hsla, Role, SharedString, Stateful, div, prelude::*};

use crate::theme::{Theme, tokens};
use crate::*;

/// Which column a figure, and the caption over it, stands in, as React's `RankColumn`: 40px for
/// a count, 48px for a time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RankColumn {
    #[default]
    Count,
    Time,
}

impl RankColumn {
    fn width(self) -> f32 {
        match self {
            Self::Count => 40.,
            Self::Time => 48.,
        }
    }
}

/// A row of a ranked list, built by [`rank_row`].
pub struct RankRow {
    id: ElementId,
    label: AnyElement,
    lead: Option<AnyElement>,
    glyph: Option<Icon>,
    glyph_ink: Option<Hsla>,
    end: Vec<AnyElement>,
    selected: bool,
    solid: bool,
}

/// A row of a ranked list: its glyph, its `label`, and at its end what measures it, a
/// [`rank_bar`] for its share of the largest and a [`rank_figure`] per figure, in the order the
/// [`rank_heading`] over the list captions them. Its fill is only ever the selection or the
/// hover, never its share.
pub fn rank_row(id: impl Into<ElementId>, label: impl IntoElement) -> RankRow {
    RankRow {
        id: id.into(),
        label: div()
            .flex_grow(1.)
            .min_w_0()
            .truncate()
            .text_13()
            .child(label)
            .into_any_element(),
        lead: None,
        glyph: None,
        glyph_ink: None,
        end: Vec::new(),
        selected: false,
        solid: false,
    }
}

impl gpui::prelude::FluentBuilder for RankRow {}

impl RankRow {
    /// The row's glyph from the icon set, in the row's muted ink, turned on a solid selection.
    pub fn icon(mut self, glyph: Icon) -> Self {
        self.glyph = Some(glyph);
        self
    }

    /// The row's glyph in an ink of its own, as a pull request's state colour, turned on a solid
    /// selection as [`RankRow::icon`] is. Either way the row draws it at 14, as the sidebar's rows
    /// draw theirs.
    pub fn icon_ink(mut self, glyph: Icon, ink: Hsla) -> Self {
        self.glyph = Some(glyph);
        self.glyph_ink = Some(ink);
        self
    }

    /// A glyph of the row's own, as a person's [`avatar`], which keeps its colours. An icon goes in
    /// [`RankRow::icon`], which sizes it.
    pub fn lead(mut self, lead: impl IntoElement) -> Self {
        self.lead = Some(lead.into_any_element());
        self
    }

    /// What measures the row, in its columns: an author's [`avatar`], a [`rank_bar`], then each
    /// [`rank_figure`], drawn with the same `solid` as the row.
    pub fn end(mut self, part: impl IntoElement) -> Self {
        self.end.push(part.into_any_element());
        self
    }

    /// A picked filter: the quiet fill, or with `solid` the solid one while the list holds the
    /// keys.
    pub fn selected(mut self, selected: bool, solid: bool) -> Self {
        self.selected = selected;
        self.solid = selected && solid;
        self
    }

    pub fn build(self, theme: &Theme) -> Stateful<Div> {
        let glyph_ink = match self.solid {
            true => theme.inverse_foreground,
            false => self.glyph_ink.unwrap_or(theme.muted_foreground),
        };
        let glyph = (self.glyph).map(|glyph| icon_at(glyph, 14.).text_color(glyph_ink));
        h_flex()
            .id(self.id)
            .role(Role::ListItem)
            .aria_selected(self.selected)
            .flex_none()
            .min_h(dp(theme.sizes.control))
            .px(dp(tokens::SPACE_LG))
            .gap(dp(tokens::GAP_ICON_TEXT))
            .rounded(dp(theme.shape.control))
            .map(|el| match (self.solid, self.selected) {
                (true, _) => el.bg(theme.inverse).text_color(theme.inverse_foreground),
                (false, true) => el.bg(theme.selected_inactive).text_color(theme.foreground),
                (false, false) => el
                    .text_color(theme.foreground)
                    .hover(|el| el.bg(theme.hover)),
            })
            .when(glyph.is_some() || self.lead.is_some(), |el| {
                el.child(
                    h_flex()
                        .flex_none()
                        .text_color(glyph_ink)
                        .children(glyph)
                        .children(self.lead),
                )
            })
            .child(self.label)
            .when(!self.end.is_empty(), |el| {
                el.child(
                    h_flex()
                        .flex_none()
                        .gap(dp(tokens::GAP_ICON_TEXT))
                        .children(self.end),
                )
            })
    }
}

/// The heading over a ranked list, as React's `RankHeading`: the list's `title`, and in `end`
/// what its columns hold, a [`rank_caption`] over each column of figures in the rows' order, or
/// one caption for the whole list, or a small ghost Clear [`button`] while a filter on it is
/// picked. As tall with Clear as without: the button hangs into its padding rather than pushing
/// the rows down.
pub fn rank_heading(
    title: impl Into<SharedString>,
    end: impl IntoIterator<Item = AnyElement>,
    theme: &Theme,
) -> Div {
    h_flex()
        .flex_none()
        .h(dp(theme.sizes.control))
        .px(dp(tokens::SPACE_LG))
        .pt(dp(tokens::SPACE_LG))
        .pb(dp(tokens::SPACE_MD))
        .gap(dp(tokens::GAP_ICON_TEXT))
        .child(
            div()
                .flex_grow(1.)
                .min_w_0()
                .truncate()
                .text_12()
                .semibold()
                .text_color(theme.subtle_foreground)
                .child(title.into()),
        )
        .child(
            h_flex()
                .flex_none()
                .gap(dp(tokens::GAP_ICON_TEXT))
                .children(end),
        )
}

/// What one column of a ranked list counts, as React's `RankCaption`: flush right over its
/// `column` and at least as wide as the [`rank_figure`]s under it, so it ends where they end. A
/// caption for the whole list grows past its column.
pub fn rank_caption(caption: impl Into<SharedString>, column: RankColumn, theme: &Theme) -> Div {
    div()
        .flex_none()
        .min_w(dp(column.width()))
        .text_right()
        .whitespace_nowrap()
        .text_11()
        .text_color(theme.subtle_foreground)
        .child(caption.into())
}

/// A figure at a [`rank_row`]'s end, a count or a time, as React's `RankFigure`: flush right in
/// a `column` of its own, so it lines up with the rows above and below and the [`rank_caption`]
/// over it. `solid` in a row with the solid selection.
pub fn rank_figure(
    value: impl Into<SharedString>,
    column: RankColumn,
    solid: bool,
    theme: &Theme,
) -> Div {
    div()
        .flex_none()
        .w(dp(column.width()))
        .text_right()
        .whitespace_nowrap()
        .text_12()
        .text_color(match solid {
            true => theme.inverse_foreground,
            false => theme.muted_foreground,
        })
        .child(value.into())
}

/// A row's `share` of the largest in its list, from 0 to 100, as React's `RankBar`: a 72px
/// track with its fill, before the row's figures. `solid` in a row with the solid selection.
pub fn rank_bar(share: f32, solid: bool, theme: &Theme) -> Div {
    let (track, fill) = match solid {
        true => (theme.inverse_soft, theme.inverse_foreground),
        false => (theme.muted, theme.subtle_foreground),
    };
    div()
        .flex_none()
        .w(dp(72.))
        .h(dp(6.))
        .overflow_hidden()
        .rounded_full()
        .bg(track)
        .child(
            div()
                .h_full()
                .rounded_full()
                .w(gpui::relative(share.clamp(0., 100.) / 100.))
                .bg(fill),
        )
}

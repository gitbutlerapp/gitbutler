//! A choice of one, as but-ui-react's `SegmentedControl`.

use gpui::{Div, Role, Stateful, div, prelude::*};

use crate::theme::Theme;
use crate::*;

/// `segments`, each with whether it's the picked one.
pub fn segmented(
    small: bool,
    theme: &Theme,
    segments: impl IntoIterator<Item = (Stateful<Div>, bool)>,
) -> Div {
    let segments = segments
        .into_iter()
        .map(|(segment, on)| (segment, None, on));
    build(small, theme, segments.collect())
}

/// `segments` showing only their icons, each square, with whether it's the picked one: as
/// React's `iconOnly` segments, for a control whose icons say enough, as a theme switch's. Each
/// needs its own `aria_label`.
pub fn icon_segmented(
    small: bool,
    theme: &Theme,
    segments: impl IntoIterator<Item = (Stateful<Div>, Icon, bool)>,
) -> Div {
    let segments = segments
        .into_iter()
        .map(|(segment, glyph, on)| (segment, Some(glyph), on));
    build(small, theme, segments.collect())
}

fn build(small: bool, theme: &Theme, segments: Vec<(Stateful<Div>, Option<Icon>, bool)>) -> Div {
    let (text, hover, line) = (theme.foreground, theme.hover, theme.input);
    let height = match small {
        true => theme.sizes.control_sm + 4.,
        false => theme.sizes.control,
    };
    let icon_px = if small { 14. } else { 16. };
    let picked: Vec<bool> = segments.iter().map(|(_, _, picked)| *picked).collect();
    h_flex()
        .flex_none()
        .h(dp(height))
        .rounded(dp(theme.shape.control))
        .bg(theme.derived.segment_track)
        .map(|el| if small { el.text_12() } else { el.text_13() })
        .semibold()
        .whitespace_nowrap()
        .children(
            segments
                .into_iter()
                .enumerate()
                .flat_map(|(ix, (segment, glyph, on))| {
                    // Always there, so picking another moves nothing.
                    let before = ix.checked_sub(1).and_then(|before| picked.get(before));
                    let rule = before.map(|before| {
                        let drawn = !before && !on;
                        (div().flex_none().w(fixed(1.)).h(dp(12.)))
                            .when(drawn, |el| el.bg(theme.border))
                            .into_any_element()
                    });
                    let segment = tab_stop(segment, theme).role(Role::Button);
                    // Square, the icon centred, the border taken from the padding.
                    let padding = match glyph {
                        Some(_) => (height - icon_px) / 2. - 1.,
                        None => (if small { 7. } else { 9. }) + theme.sizes.padding,
                    };
                    let segment = segment.when_some(glyph, |el, glyph| {
                        el.child(icon_at(glyph, icon_px).text_color(match on {
                            true => text,
                            false => theme.muted_foreground,
                        }))
                    });
                    let segment = (segment.h_full().flex().items_center())
                        .px(dp(padding))
                        .rounded(dp(theme.shape.control))
                        .border_1()
                        .border_color(if on { line } else { gpui::transparent_black() })
                        .text_color(if on { text } else { theme.muted_foreground })
                        .when(on, |el| el.bg(theme.background))
                        .when(!on, |el| el.hover(move |el| el.bg(hover).text_color(text)));
                    rule.into_iter().chain([segment.into_any_element()])
                }),
        )
}

//! One part of a meta line, as but-ui-react's `MetaPart`: a glyph, then the words, in the colour
//! of whose move it is.

use gpui::{Div, Hsla, SharedString, div, prelude::*};

use crate::theme::Theme;
use crate::*;

/// As React's `MetaPartTone`: amber is work waiting on you, blue work to send, green a state that's
/// fine, red something that failed, purple a pull request that merged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MetaPartTone {
    Neutral,
    Green,
    Amber,
    Blue,
    Red,
    Purple,
}

impl MetaPartTone {
    fn color(self, theme: &Theme) -> Hsla {
        match self {
            Self::Neutral => theme.muted_foreground,
            Self::Green => theme.success_text,
            Self::Amber => theme.warning_text,
            Self::Blue => theme.info_text,
            Self::Red => theme.danger_text,
            Self::Purple => theme.done_text,
        }
    }
}

/// A meta part with `glyph` in `tone`, for the caller to add its words to, as React's `MetaPart`
/// with `cut="end"`: words that may run long go in [`meta_words`] so they give way first.
pub fn meta_part(glyph: Icon, tone: MetaPartTone, theme: &Theme) -> Div {
    let color = tone.color(theme);
    h_flex()
        .gap(dp(4.))
        .text_13()
        .line_height(dp(16.))
        .whitespace_nowrap()
        .text_color(color)
        .child(icon_at(glyph, 14.).flex_none().text_color(color))
}

/// A meta part's words, cut short at their end where the line runs out of room.
pub fn meta_words(words: impl IntoElement) -> Div {
    div()
        .min_w_0()
        .overflow_hidden()
        .text_ellipsis()
        .child(words)
}

/// A folder's path as a meta part, as React's `MetaPart` with `cut="middle"`: short of room its
/// head gives way, and its last folder stays whole.
pub fn meta_path(path: impl Into<SharedString>, theme: &Theme) -> Div {
    let path: SharedString = path.into();
    let trimmed = path.trim_end_matches('/');
    let at = trimmed.rfind('/').unwrap_or(0);
    let (head, tail) = path.split_at(at);
    meta_part(Icon::Folder, MetaPartTone::Neutral, theme)
        .min_w_0()
        .child(
            h_flex()
                .min_w_0()
                .child(meta_words(head.to_owned()))
                .child(div().flex_none().child(tail.to_owned())),
        )
}

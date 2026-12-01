//! Who made something and when, as but-ui-react's `Byline`: their picture, with the agent's
//! small at its corner when an agent wrote what they committed, then "Ada with Claude at 18:34".

use gpui::{Div, ImageSource, SharedString, prelude::*};

use crate::theme::Theme;
use crate::*;

/// Someone a [`byline`] names. `picture` is their photo, which the app fetches; without one they
/// show their initial on the colour `seed` picks, as [`avatar`] draws them.
pub struct BylinePerson {
    pub name: SharedString,
    pub seed: SharedString,
    pub picture: Option<ImageSource>,
}

/// `author`'s picture `size` across, with `agent`'s at its corner, a third of it past the edge
/// and ringed in the ground, as React draws a 10px one at a 16px one's.
pub fn byline_picture(
    author: &BylinePerson,
    agent: Option<&BylinePerson>,
    size: f32,
    theme: &Theme,
) -> Div {
    let person = avatar(&author.seed, size, author.picture.clone(), theme);
    let Some(agent) = agent else {
        return person;
    };
    let small = (size * 0.6).round();
    let overhang = small / 3.;
    h_flex().relative().flex_none().child(person).child(
        avatar(&agent.seed, small, agent.picture.clone(), theme)
            .absolute()
            .right(dp(-overhang))
            .bottom(dp(-overhang))
            .border_1()
            .border_color(theme.background),
    )
}

/// Who made something and when, as React's `Byline`: `author`'s picture, with `agent`'s, then
/// "Ada with Claude at" `time`, which the app formats.
pub fn byline(
    author: BylinePerson,
    agent: Option<BylinePerson>,
    time: impl Into<SharedString>,
    theme: &Theme,
) -> Div {
    let words = match &agent {
        Some(agent) => format!("{} with {} at {}", author.name, agent.name, time.into()),
        None => format!("{} at {}", author.name, time.into()),
    };
    h_flex()
        .min_w_0()
        .gap(dp(8.))
        .text_13()
        .line_height(dp(16.))
        .whitespace_nowrap()
        .text_color(theme.muted_foreground)
        .child(byline_picture(&author, agent.as_ref(), 16., theme))
        .child(meta_words(words))
}

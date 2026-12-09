//! A forge's own mark, GitHub's, GitLab's or Bitbucket's, in its brand colours, as but-ui-react's
//! `Logo`, or `muted`, a silhouette on the recessed ground, for a forge not connected.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;

use gpui::{App, ImageSource, Img, RenderImage, Rgba, img, prelude::*};

use crate::dp;
use crate::file_icons::hex;
use crate::theme::Theme;

/// As React's `LogoName`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LogoName {
    Github,
    Gitlab,
    Bitbucket,
}

impl LogoName {
    fn svg(self, muted: bool) -> &'static str {
        macro_rules! logo {
            ($name:literal) => {
                include_str!(concat!(
                    "../../../packages/but-ui-react/src/logos/",
                    $name,
                    ".svg"
                ))
            };
        }
        match (self, muted) {
            (LogoName::Github, false) => logo!("github"),
            (LogoName::Github, true) => logo!("github-muted"),
            (LogoName::Gitlab, false) => logo!("gitlab"),
            (LogoName::Gitlab, true) => logo!("gitlab-muted"),
            (LogoName::Bitbucket, false) => logo!("bitbucket"),
            (LogoName::Bitbucket, true) => logo!("bitbucket-muted"),
        }
    }
}

/// How much finer than its viewBox the mark is drawn, so it stays sharp at 28px on a 2× screen.
const SCALE: f32 = 4.;

/// A mark, whether it's muted, and the colours put in for its tokens.
type Drawn = HashMap<(LogoName, bool, [String; 3]), Option<Arc<RenderImage>>>;

thread_local! {
    static DRAWN: RefCell<Drawn> = RefCell::default();
}

/// The mark, 28px as React's. The tokens its SVG names are put in from `theme` before it's
/// drawn, as GPUI's renderer reads no CSS.
pub fn logo(name: LogoName, muted: bool, theme: &Theme, cx: &App) -> Img {
    let colours = [theme.foreground, theme.disabled, theme.border].map(|c| hex(Rgba::from(c)));
    let drawn = DRAWN.with_borrow_mut(|drawn| {
        let key = (name, muted, colours.clone());
        (drawn.entry(key).or_insert_with(|| {
            let [foreground, disabled, border] = &colours;
            let svg = (name.svg(muted))
                .replace("var(--but-foreground)", foreground)
                .replace("var(--but-disabled)", disabled)
                .replace("var(--but-border)", border)
                .replace("width=\"100%\" height=\"100%\" ", "");
            cx.svg_renderer()
                .render_single_frame(svg.as_bytes(), SCALE)
                .ok()
        }))
        .clone()
    });
    match drawn {
        Some(drawn) => img(ImageSource::Render(drawn)),
        None => img(""),
    }
    .size(dp(28.))
    .flex_none()
}

#[cfg(test)]
mod tests {
    use super::LogoName;

    #[test]
    fn every_mark_names_only_tokens_the_logo_puts_in() {
        for name in [LogoName::Github, LogoName::Gitlab, LogoName::Bitbucket] {
            for muted in [false, true] {
                let svg = name
                    .svg(muted)
                    .replace("var(--but-foreground)", "")
                    .replace("var(--but-disabled)", "")
                    .replace("var(--but-border)", "");
                assert!(
                    !svg.contains("var("),
                    "{name:?} names a token the logo doesn't fill in"
                );
            }
        }
    }
}

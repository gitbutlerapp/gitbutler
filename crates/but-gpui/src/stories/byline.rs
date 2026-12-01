use gpui::{Context, Window, prelude::*};

use super::{Example, example, page};
use crate::theme::Theme;
use crate::ui::{BylinePerson, byline};

fn person(name: &'static str) -> BylinePerson {
    BylinePerson {
        name: name.into(),
        seed: name.into(),
        picture: None,
    }
}

/// The stories of `Byline.stories.tsx` this client can draw. The rest load a photo from a URL,
/// which is the app's to fetch, and `InAHeader` needs a `ViewHeader`.
pub(super) const EXAMPLES: [Example; 1] = [Example {
    id: "components-byline--no-picture",
    name: "No Picture",
    draw: |theme| {
        byline(person("Caleb Owens"), Some(person("Codex")), "09:12", theme).into_any_element()
    },
}];

pub struct BylineStory;

impl Render for BylineStory {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::get(cx);
        page(EXAMPLES.into_iter().map(|e| example(e, theme)))
    }
}

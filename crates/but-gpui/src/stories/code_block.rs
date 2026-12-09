use gpui::{Context, Window, prelude::*};

use super::{Example, example, page};
use crate::clipboard;
use crate::theme::Theme;
use crate::ui::{code_block, dp, v_flex};

/// The stories of `CodeBlock.stories.tsx` this client draws, at a width the long command runs past.
pub(super) const EXAMPLES: [Example; 4] = [
    Example {
        id: "components-codeblock--default",
        name: "Default",
        draw: |_| {
            block(
                "default",
                "but commit -m \"Add description editor\"\nbut push",
                true,
            )
        },
    },
    Example {
        id: "components-codeblock--one-command",
        name: "One Command",
        draw: |_| block("one-command", "but config forge auth", true),
    },
    Example {
        id: "components-codeblock--long-command",
        name: "Long Command",
        draw: |_| {
            block(
                "long-command",
                "but commit -m \"Keep the description editor open while the branch rebases\" \
                 --branch description-editor",
                true,
            )
        },
    },
    Example {
        id: "components-codeblock--snippet",
        name: "Snippet",
        draw: |_| {
            block(
                "snippet",
                "[gpg]\n\tformat = ssh\n[user]\n\tsigningkey = ~/.ssh/id_ed25519.pub",
                false,
            )
        },
    },
];

fn block(id: &'static str, code: &'static str, prompt: bool) -> gpui::AnyElement {
    let block =
        code_block(id, code).on_copy(|code, _, cx| clipboard::copy_silently(code.to_string(), cx));
    v_flex()
        .w(dp(480.))
        .child(if prompt { block.prompt() } else { block })
        .into_any_element()
}

pub struct CodeBlockStory;

impl Render for CodeBlockStory {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::get(cx);
        page(EXAMPLES.into_iter().map(|e| example(e, theme)))
    }
}

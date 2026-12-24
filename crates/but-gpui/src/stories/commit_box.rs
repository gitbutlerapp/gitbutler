use gpui::{AnyElement, Context, Window, div, prelude::*};

use super::{Example, example, page};
use crate::theme::Theme;
use crate::ui::{
    ButtonStyle, FileStatus, Icon, Text, button, commit_box, commit_box_folded, commit_message, dp,
    file_list, file_list_item, icon_button, select_led, v_flex,
};

const BRANCH: &str = "sidebar-greys-and-uncommitted-icon";

/// The stories of `CommitBox.stories.tsx`, at rest: Under The Files folded, as it starts.
pub(super) const EXAMPLES: [Example; 3] = [
    Example {
        id: "components-commitbox--default",
        name: "Default",
        draw: |theme| {
            div()
                .w(dp(320.))
                .child(folded("default", theme))
                .into_any_element()
        },
    },
    Example {
        id: "components-commitbox--unfolded",
        name: "Unfolded",
        draw: |theme| {
            let empty = |text: &'static str| div().text_color(theme.subtle_foreground).child(text);
            let message = commit_message(
                div()
                    .size_full()
                    .flex()
                    .items_center()
                    .px(dp(12.))
                    .text_14()
                    .semibold()
                    .child(empty("Commit summary")),
                div()
                    .h(dp(120.))
                    .p(dp(12.))
                    .text_13()
                    .child(empty("Commit message (optional)")),
                false,
                theme,
            );
            let unfolded = commit_box(
                select_led(
                    "target",
                    Icon::Branch,
                    theme.muted_foreground,
                    BRANCH,
                    false,
                    theme,
                ),
                message,
                icon_button("write", Icon::AiText).tooltip("Write the message with AI"),
                None,
                [
                    button("cancel", "Cancel"),
                    button("commit", "Commit changes")
                        .icon(Icon::Commit)
                        .style(ButtonStyle::Pop),
                ],
                theme,
            );
            div().w(dp(320.)).child(unfolded).into_any_element()
        },
    },
    Example {
        id: "components-commitbox--under-the-files",
        name: "Under The Files",
        draw: |theme| {
            let file = |name: &'static str, directory: &'static str, status| {
                file_list_item(name, name)
                    .directory(directory)
                    .status(status)
            };
            let files = file_list("files", "Changes", 4, (34, 28))
                .flex_grow(1.)
                .children(
                    [
                        file("useAuthHook.ts", "src/hooks", FileStatus::Modification),
                        file("Button.tsx", "src/components", FileStatus::Modification)
                            .selected(true)
                            .focused(true),
                        file("apiService.ts", "src/services", FileStatus::Addition),
                        file("theme.css", "src/styles", FileStatus::Modification),
                    ]
                    .map(IntoElement::into_any_element),
                );
            v_flex()
                .w(dp(320.))
                .h(dp(640.))
                .bg(theme.background)
                .child(files)
                .child(folded("under", theme))
                .into_any_element()
        },
    },
];

fn folded(id: &'static str, theme: &Theme) -> AnyElement {
    let commit = button((id, 1usize), "Commit changes")
        .icon(Icon::Commit)
        .style(ButtonStyle::Pop);
    commit_box_folded(id, BRANCH, commit, theme).into_any_element()
}

pub struct CommitBoxStory;

impl Render for CommitBoxStory {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::get(cx);
        page(EXAMPLES.map(|each| example(each, theme)))
    }
}

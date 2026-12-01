use gpui::{AnyElement, Context, HighlightStyle, IntoElement, StyledText, Window, div, prelude::*};

use super::{Example, example, page};
use crate::theme::Theme;
use crate::ui::{
    ButtonStyle, FONT_WEIGHT_SEMIBOLD, Icon, ToastType, button, dp, h_flex, toast, v_flex, weight,
};

/// A failure: the title says what failed, and the raw error waits behind "Copy error message".
fn failed_comment() -> AnyElement {
    toast("default", ToastType::Error, "Failed to create comment")
        .action(button("copy", "Copy error message"))
        .into_any_element()
}

/// A failure with a way round it, under the description however long its label.
fn apply_conflict() -> AnyElement {
    toast("apply-conflict", ToastType::Error, "Failed to apply branch")
        .description(
            "'feature/login' conflicts with existing stack in the workspace: auth-refactor",
        )
        .action(button("switch", "Switch to branch instead"))
        .into_any_element()
}

/// A success the screen doesn't otherwise show.
fn conflicts_resolved() -> AnyElement {
    toast("resolved", ToastType::Success, "3 conflicts resolved")
        .description("2 conflicts remaining in this commit.")
        .into_any_element()
}

/// One reason in a breakdown: the reason in semibold, then what it held back.
fn reason(why: &'static str, what: &'static str) -> AnyElement {
    let text = format!("{why} {what}");
    let bold = HighlightStyle {
        font_weight: Some(weight(FONT_WEIGHT_SEMIBOLD)),
        ..HighlightStyle::default()
    };
    h_flex()
        .items_start()
        .child(div().flex_none().w(dp(16.)).child("•"))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(StyledText::new(text).with_highlights([(0..why.len(), bold)])),
        )
        .into_any_element()
}

pub const EXAMPLES: [Example; 6] = [
    Example {
        id: "components-toasts--default",
        name: "Default",
        draw: |_| failed_comment(),
    },
    Example {
        id: "components-toasts--apply-conflict",
        name: "Apply Conflict",
        draw: |_| apply_conflict(),
    },
    Example {
        id: "components-toasts--rejected-changes",
        name: "Rejected Changes",
        draw: |_| {
            toast(
                "rejected",
                ToastType::Warning,
                "Some changes were not committed",
            )
            .description_with(
                "Workspace merge conflict: src/app.ts and src/lib/api.ts. \
                 File too large or binary: assets/logo.psd",
                v_flex()
                    .child(reason(
                        "Workspace merge conflict:",
                        "src/app.ts and src/lib/api.ts",
                    ))
                    .child(reason("File too large or binary:", "assets/logo.psd")),
            )
            .into_any_element()
        },
    },
    Example {
        id: "components-toasts--update-ready",
        name: "Update Ready",
        draw: |_| {
            toast("update", ToastType::Info, "Check for updates")
                .icon(Icon::ArrowInBox)
                .description("Update downloaded. Restart now or install on quit.")
                .action(button("install", "Install 0.18.2 now"))
                .into_any_element()
        },
    },
    Example {
        id: "components-toasts--conflicts-resolved",
        name: "Conflicts Resolved",
        draw: |_| conflicts_resolved(),
    },
    Example {
        id: "components-toasts--stack-expanded",
        name: "Stack Expanded",
        // The newest at the bottom, 8px apart, as the stack unfolds under the pointer.
        draw: |_| {
            v_flex()
                .gap(dp(8.))
                .child(apply_conflict())
                .child(conflicts_resolved())
                .child(failed_comment())
                .into_any_element()
        },
    },
];

/// The app's own: a pull request waiting on its checks, which isn't a failure, so the clock
/// leads it, and its way forward is the card's primary.
fn waiting() -> AnyElement {
    toast("waiting", ToastType::Info, "Not ready to merge yet")
        .icon(Icon::Clock)
        .description(
            "It's waiting on required checks or reviews. Turn on auto-merge and it merges \
             once they pass.",
        )
        .action(button("auto-merge", "Enable auto-merge").style(ButtonStyle::Pop))
        .into_any_element()
}

pub struct ToastsStory;

impl Render for ToastsStory {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::get(cx);
        page(
            (EXAMPLES.into_iter().map(|e| example(e, theme))).chain([example(
                Example {
                    id: "",
                    name: "Waiting",
                    draw: |_| waiting(),
                },
                theme,
            )]),
        )
    }
}

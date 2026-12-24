//! A message as its title and body, each a field of its own in one box: a commit's, or a pull
//! request's.

use gpui::{
    App, Context, Entity, EventEmitter, FocusHandle, Focusable, ScrollHandle, Subscription, Window,
    actions, div, prelude::*,
};

use super::text_input::{InputEvent, TextInput};
use super::{commit_message, dp, field, fixed, v_flex};
use crate::theme::Theme;
use crate::ui::Text;

actions!(message_editor, [ToBody, ToTitle, LeaveEmptyBody]);

pub const COMMIT_PLACEHOLDERS: [&str; 2] = ["Commit title", "Commit message"];
/// The commit box's, as but-ui-react's `CommitBox` has them.
pub const COMMIT_BOX_PLACEHOLDERS: [&str; 2] = ["Commit summary", "Commit message (optional)"];

#[derive(Clone, Copy, PartialEq)]
pub enum MessageSize {
    /// In the commit box, with room left for the AI button after its title.
    Compact,
    /// In a commit's header or a pull request's tab, where a message written already is read
    /// and edited.
    Large,
}

pub struct MessageEditor {
    title: Entity<TextInput>,
    body: Entity<TextInput>,
    body_scroll: ScrollHandle,
    size: MessageSize,
    _forwarded: [Subscription; 2],
}

impl EventEmitter<InputEvent> for MessageEditor {}

impl MessageEditor {
    /// An editor saying `placeholders`, the title's and the body's, while they're empty.
    pub fn new(size: MessageSize, placeholders: [&'static str; 2], cx: &mut Context<Self>) -> Self {
        let body_scroll = ScrollHandle::new();
        let [title, body] = placeholders;
        let title = cx.new(|cx| TextInput::new(title, false, cx));
        let body = cx.new(|cx| TextInput::new(body, true, cx).scrolled_by(body_scroll.clone()));
        let forward = |_: &mut Self, _, event: &InputEvent, cx: &mut Context<Self>| cx.emit(*event);
        Self {
            _forwarded: [cx.subscribe(&title, forward), cx.subscribe(&body, forward)],
            title,
            body,
            body_scroll,
            size,
        }
    }

    pub fn text(&self, cx: &App) -> String {
        joined(self.title.read(cx).text(), self.body.read(cx).text())
    }

    /// Whether what's written is `message`, however it spaced its title from its body.
    pub fn holds(&self, message: &str, cx: &App) -> bool {
        let (title, body) = split(message);
        self.text(cx) == joined(title, body)
    }

    pub fn set_text(&mut self, message: impl AsRef<str>, cx: &mut Context<Self>) {
        let (title, body) = split(message.as_ref());
        self.title.update(cx, |input, cx| input.set_text(title, cx));
        self.body.update(cx, |input, cx| input.set_text(body, cx));
    }

    pub fn set_title(&mut self, title: &str, cx: &mut Context<Self>) {
        self.title.update(cx, |input, cx| input.set_text(title, cx));
    }

    pub fn focus_body(&self, window: &mut Window, cx: &mut App) {
        window.focus(&self.body.focus_handle(cx), cx)
    }

    /// Show `message` as a new editor would, with nothing to undo back to.
    pub fn load(&mut self, message: impl AsRef<str>, cx: &mut Context<Self>) {
        let (title, body) = split(message.as_ref());
        self.title.update(cx, |input, cx| input.load(title, cx));
        self.body.update(cx, |input, cx| input.load(body, cx));
    }

    /// Start a new undo step in both fields with the next change.
    pub fn break_undo_run(&mut self, cx: &mut Context<Self>) {
        self.title.update(cx, |input, _| input.break_undo_run());
        self.body.update(cx, |input, _| input.break_undo_run());
    }

    pub fn contains_focus(&self, window: &Window, cx: &App) -> bool {
        self.title.focus_handle(cx).is_focused(window)
            || self.body.focus_handle(cx).is_focused(window)
    }
}

/// Where the editor takes focus: its title.
impl Focusable for MessageEditor {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.title.focus_handle(cx)
    }
}

impl Render for MessageEditor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::get(cx);
        let focused = self.contains_focus(window, cx);
        let compact = self.size == MessageSize::Compact;
        let (min_body, max_body) = match self.size {
            // Shorter in a short window, so the files above it still show.
            MessageSize::Compact => {
                let room = f32::from(window.viewport_size().height) / theme.scale * 0.4;
                (
                    (room - 136.).clamp(56., 120.),
                    (room - 100.).clamp(56., 240.),
                )
            }
            MessageSize::Large => (240., 420.),
        };
        let (radius, x, y) = match self.size {
            MessageSize::Compact => (theme.shape.control, 12., 12.),
            MessageSize::Large => (theme.shape.card, 10., 8.),
        };
        let part = |input| {
            field(input, false, theme)
                .border_0()
                .rounded(dp(radius - 1.))
                .px(dp(x))
                .py(dp(y))
                .cursor_text()
        };
        let title = part(&self.title)
            .key_context("MessageTitle")
            // Room at its end for the AI button.
            .when(compact, |el| {
                el.size_full()
                    .flex()
                    .flex_col()
                    .justify_center()
                    .py_0()
                    .pr(dp(44.))
                    .text_14()
                    .semibold()
            })
            .on_action(cx.listener(|this, _: &ToBody, window, cx| {
                window.focus(&this.body.focus_handle(cx), cx)
            }));
        let body = part(&self.body)
            .key_context("MessageBody")
            .when(compact, |el| el.body())
            .on_action(cx.listener(|this, _: &ToTitle, window, cx| {
                window.focus(&this.title.focus_handle(cx), cx)
            }))
            .on_action(cx.listener(|this, _: &LeaveEmptyBody, window, cx| {
                if this.body.read(cx).text().is_empty() {
                    window.focus(&this.title.focus_handle(cx), cx)
                } else {
                    cx.propagate()
                }
            }))
            .id("message-body")
            .min_h(dp(min_body))
            .max_h(dp(max_body))
            .overflow_y_scroll()
            .track_scroll(&self.body_scroll);
        if compact {
            return commit_message(title, body, focused, theme);
        }
        v_flex()
            .rounded(dp(theme.shape.card))
            .border_1()
            .border_color(if focused { theme.ring } else { theme.border })
            .bg(theme.background)
            .body()
            .child(title)
            .child(div().h(fixed(1.)).bg(theme.border_subtle))
            .child(body)
    }
}

/// The message with `title` and `body`, a blank line between them when there's a body.
pub fn joined(title: &str, body: &str) -> String {
    let (title, body) = (title.trim(), body.trim_end());
    match body.is_empty() {
        true => title.to_owned(),
        false => format!("{title}\n\n{body}"),
    }
}

/// The first line of `message`, and all the rest without the blank lines between them. A title
/// left empty stays empty, so a draft that has only a body comes back as it was.
pub fn split(message: &str) -> (&str, &str) {
    let (title, body) = message.split_once('\n').unwrap_or((message, ""));
    (
        title.trim(),
        body.trim_start_matches(['\r', '\n']).trim_end(),
    )
}

#[cfg(test)]
mod tests {
    use super::{joined, split};

    #[test]
    fn a_message_survives_splitting_and_joining() {
        let again = |message| {
            let (title, body) = split(message);
            joined(title, body)
        };
        assert_eq!(split("title"), ("title", ""), "no body");
        assert_eq!(
            split("title\n\n\nbody\n\n  indented\n"),
            ("title", "body\n\n  indented"),
            "blank lines go from around the body, and stay inside it"
        );
        assert_eq!(
            split("title\nnext line"),
            ("title", "next line"),
            "only the first line is the title, so a message without a blank line loses nothing"
        );
        assert_eq!(
            again("title\n\nbody"),
            "title\n\nbody",
            "what Git writes is unchanged"
        );
        assert_eq!(
            split(&joined("", "only a body")),
            ("", "only a body"),
            "a body doesn't turn into the title of a draft"
        );
        assert_eq!(
            joined("  ", "\n"),
            "",
            "nothing written is an empty message"
        );
    }
}

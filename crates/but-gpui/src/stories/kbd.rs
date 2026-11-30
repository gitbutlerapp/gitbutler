use gpui::{Context, Window, prelude::*};

use super::{Example, example, page, section, variant};
use crate::theme::Theme;
use crate::ui::{kbd, kbd_large};

/// The stories of `Kbd.stories.tsx`. Keys are written as macOS writes them, which `kbd` shows
/// as Ctrl and Shift elsewhere. A button's quieter keys aren't here: this client has no keys in
/// a button.
pub(super) const EXAMPLES: [Example; 3] = [
    Example {
        id: "components-kbd--default",
        name: "Default",
        draw: |theme| kbd("A", theme).into_any_element(),
    },
    Example {
        id: "components-kbd--modifier",
        name: "Modifier",
        draw: |theme| kbd("⌘A", theme).into_any_element(),
    },
    Example {
        id: "components-kbd--sequence",
        name: "Sequence",
        draw: |theme| kbd("G F", theme).into_any_element(),
    },
];

/// More of the app's own shortcuts, and the large caps of a table of keys, which `Kbd` lacks.
const KEYS: [&str; 5] = ["⌘K", "⇧⌘P", "⌘↩", "⌥⌘Z", "Esc"];

pub struct KbdStory;

impl Render for KbdStory {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::get(cx);
        page((EXAMPLES.into_iter().map(|e| example(e, theme))).chain([
            section(
                "Shortcuts",
                theme,
                KEYS.map(|keys| variant(keys, theme, kbd(keys, theme))),
            ),
            section(
                "Large",
                theme,
                KEYS.map(|keys| variant(keys, theme, kbd_large(keys, theme))),
            ),
        ]))
    }
}

//! The shell owns the command line. Only the current preedit belongs to the input method.

use std::ops::Range;

use gpui::{
    App, Bounds, Entity, InputHandler, KeyDownEvent, Keystroke, Pixels, Point, ShapedLine,
    SharedString, UTF16Selection, Window,
};

use super::Terminal;

#[derive(Default)]
pub(super) enum Pending {
    #[default]
    None,
    /// A printable key awaiting the platform's text callback. Keep its modifiers for Kitty.
    Key(Keystroke),
    /// One composition, with the platform's selection in UTF-16 units.
    Marked(SharedString, Range<usize>),
}

impl Pending {
    pub(super) fn forget_key(&mut self) {
        if matches!(self, Self::Key(_)) {
            *self = Self::None;
        }
    }

    /// Wait for the platform to produce text, including AltGr and dead keys.
    pub(super) fn defer(&mut self, event: &KeyDownEvent) -> bool {
        self.forget_key();
        let key = &event.keystroke;
        let mods = key.modifiers;
        let Some(text) = key.key_char.as_deref() else {
            // Compose can dispatch a printable key with no text yet. Named keys such
            // as Enter and Tab can also lack text on Windows and Linux.
            return key.is_ime_in_progress() && key.key.chars().nth(1).is_none();
        };
        if text.chars().any(char::is_control) || mods.platform {
            return false;
        }
        if event.prefer_character_input {
            return true;
        }
        if mods.control || mods.function || (mods.alt && !cfg!(target_os = "macos")) {
            return false;
        }
        if matches!(self, Self::None) && !text.is_empty() {
            *self = Self::Key(key.clone());
        }
        true
    }

    fn commit(&mut self, replacement: Option<Range<usize>>, text: &str) -> Option<Keystroke> {
        let Self::Key(key) = std::mem::take(self) else {
            return None;
        };
        (replacement.is_none() && key.key_char.as_deref() == Some(text)).then_some(key)
    }

    fn mark(&mut self, text: &str, selection: Option<Range<usize>>) {
        *self = if text.is_empty() {
            Self::None
        } else {
            let len = text.encode_utf16().count();
            let range = selection.unwrap_or(len..len);
            let end = range.end.min(len);
            Self::Marked(text.to_owned().into(), range.start.min(end)..end)
        };
    }

    pub(super) fn marked(&self) -> Option<&SharedString> {
        match self {
            Self::Marked(text, _) => Some(text),
            _ => None,
        }
    }

    fn selection(&self) -> Range<usize> {
        match self {
            Self::Marked(_, range) => range.clone(),
            _ => 0..0,
        }
    }
}

/// UTF-8 and UTF-16 offsets of the first character boundary at or after the requested offset.
fn offsets(text: &str, utf16: usize) -> (usize, usize) {
    let mut units = 0;
    for (byte, ch) in text.char_indices() {
        if units >= utf16 {
            return (byte, units);
        }
        units += ch.len_utf16();
    }
    (text.len(), units)
}

pub(super) struct TerminalInputHandler {
    pub terminal: Entity<Terminal>,
    pub cursor_bounds: Option<Bounds<Pixels>>,
    pub line: Option<Box<ShapedLine>>,
}

impl InputHandler for TerminalInputHandler {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        actual: &mut Option<Range<usize>>,
        _: &mut Window,
        cx: &mut App,
    ) -> Option<String> {
        let text = self.terminal.read(cx).pending.marked()?;
        let (start, from) = offsets(text, range.start);
        let (end, to) = offsets(text, range.end);
        let slice = text.get(start..end)?;
        *actual = Some(from..to);
        Some(slice.to_owned())
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        cx: &mut App,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.terminal.read(cx).pending.selection(),
            reversed: false,
        })
    }

    fn marked_text_range(&mut self, _: &mut Window, cx: &mut App) -> Option<Range<usize>> {
        let text = self.terminal.read(cx).pending.marked()?;
        Some(0..text.encode_utf16().count())
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut App) {
        self.terminal.update(cx, |terminal, cx| {
            if matches!(std::mem::take(&mut terminal.pending), Pending::Marked(..)) {
                cx.notify();
            }
        });
    }

    fn replace_text_in_range(
        &mut self,
        replacement: Option<Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.terminal.update(cx, |terminal, cx| {
            if !terminal.focus.is_focused(window) {
                return;
            }
            if let Some(key) = terminal.pending.commit(replacement, text) {
                terminal.press(&key, cx);
            } else {
                if !text.is_empty() {
                    terminal.tty.input(text.as_bytes());
                }
                terminal.typed(cx);
            }
        });
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        selection: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.terminal.update(cx, |terminal, cx| {
            if !terminal.focus.is_focused(window) {
                return;
            }
            terminal.pending.mark(text, selection);
            if !text.is_empty() {
                terminal.tty.prepare_input();
            }
            terminal.typed(cx);
        });
    }

    fn bounds_for_range(
        &mut self,
        range: Range<usize>,
        _: &mut Window,
        _: &mut App,
    ) -> Option<Bounds<Pixels>> {
        let mut bounds = self.cursor_bounds?;
        if let Some(line) = &self.line {
            bounds.origin.x += line.x_for_index(offsets(&line.text, range.start).0);
        }
        Some(bounds)
    }

    fn apple_press_and_hold_enabled(&mut self) -> bool {
        false
    }

    fn character_index_for_point(
        &mut self,
        _: Point<Pixels>,
        _: &mut Window,
        _: &mut App,
    ) -> Option<usize> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(key: &'static str) -> KeyDownEvent {
        KeyDownEvent {
            keystroke: Keystroke::parse(key).unwrap().with_simulated_ime(),
            is_held: false,
            prefer_character_input: false,
        }
    }

    #[test]
    fn only_the_matching_direct_commit_recovers_the_key_for_ghostty() {
        let mut pending = Pending::default();
        let a = event("a");
        assert!(pending.defer(&a));
        assert_eq!(pending.commit(None, "a"), Some(a.keystroke.clone()));
        assert_eq!(pending.commit(None, "a"), None);
        for (replacement, text) in [(None, "á"), (Some(0..1), "a")] {
            assert!(pending.defer(&a));
            assert_eq!(pending.commit(replacement, text), None);
        }
        assert!(pending.defer(&a));
        pending.forget_key();
        assert_eq!(pending.commit(None, "a"), None);
        assert!(pending.defer(&a));
        pending.mark("a", None);
        assert!(pending.defer(&a));
        assert_eq!(pending.commit(None, "a"), None);
        assert!(pending.marked().is_none());
    }

    #[test]
    fn compose_and_altgr_wait_for_text_but_control_keys_stay_keys() {
        let mut pending = Pending::default();
        let mut composing = event("e");
        composing.keystroke.key_char = None;
        assert!(pending.defer(&composing));
        let mut altgr = event("ctrl-alt-q");
        altgr.keystroke.key_char = Some("@".into());
        altgr.prefer_character_input = true;
        assert!(pending.defer(&altgr));
        assert_eq!(pending.commit(None, "@"), None);
        for key in ["escape", "left", "ctrl-c", "cmd-v"] {
            assert!(!pending.defer(&event(key)), "{key}");
        }
        for key in ["enter", "tab"] {
            let mut event = event(key);
            assert!(!pending.defer(&event));
            event.keystroke.key_char = None;
            assert!(!pending.defer(&event));
        }
    }

    #[test]
    fn only_the_current_preedit_is_addressable_in_utf16() {
        let mut pending = Pending::default();
        pending.mark("ni", None);
        pending.mark("你🙂a", Some(1..3));
        let text = pending.marked().unwrap();
        assert_eq!(pending.selection(), 1..3);
        assert_eq!(offsets(text, 1), ("你".len(), 1));
        assert_eq!(offsets(text, 2), ("你🙂".len(), 3));
        assert_eq!(offsets(text, usize::MAX), (text.len(), 4));
        pending.mark("", None);
        assert!(pending.marked().is_none());
        assert_eq!(pending.selection(), 0..0);
    }
}

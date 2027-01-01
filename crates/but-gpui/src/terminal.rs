//! Terminals opened on a worktree: the user's shell on a pseudo-terminal, emulated by
//! libghostty-vt and drawn where the detail goes. They end with the app.

mod input;

use std::cell::Cell;
use std::collections::HashMap;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

#[cfg(unix)]
use but_tty::Detached;
use but_tty::{
    Colors, CursorVisualStyle, Frame, Ghostty, Image, ImageLayer, Key, Mods, Placement, RgbColor,
    Row, Run, Shell, Size, Status, Terminal as Tty, Underline, Updates, mouse,
};
use futures::StreamExt;
use gpui::{
    App, AvailableSpace, Bounds, ClipboardEntry, Context, CursorStyle, DispatchPhase, Entity,
    EventEmitter, ExternalPaths, FocusHandle, Focusable, Font, FontWeight, HitboxBehavior, Hsla,
    KeyDownEvent, Keystroke, Modifiers, ModifiersChangedEvent, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, Pixels, Point, RenderImage, Rgba, ScrollEvent, SharedString,
    StrikethroughStyle, Task, TextAlign, TextRun, UnderlineStyle, WeakEntity, Window, actions,
    canvas, div, prelude::*,
};

use input::{Pending, TerminalInputHandler};

use crate::clipboard;
use crate::state::Store;
use crate::theme::Theme;
use crate::transfer::Dragged;
use crate::transfer::ProjectDrag;
use crate::ui::Text;
use crate::ui::{dp, fixed};

actions!(
    terminal,
    [
        NewTerminal,
        NewTerminalWith,
        NewTerminalIn,
        CopyFromTerminal,
        PasteIntoTerminal
    ]
);

/// A terminal, numbered in the order the session opened them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct TerminalId(pub(crate) u64);

pub enum TerminalEvent {
    /// The shell named the terminal this.
    Retitled(SharedString),
    /// The program running is at this now.
    Restatused(Status),
    Exited,
}

/// The size text shows in when neither the setting nor Ghostty's config says.
const TEXT_SIZE: f32 = 13.;

/// How often the shell is resized at most while the grid's size keeps changing, as Ghostty
/// coalesces resizes, so dragging the window's edge or sliding the navigator has a full-screen
/// program redraw everything a few dozen times a second rather than every frame.
const RESIZE_EVERY: Duration = Duration::from_millis(25);

pub struct Terminal {
    tty: Tty,
    /// The program it was started to run in place of a prompt, by name, which titles it until
    /// the program does.
    command: Option<SharedString>,
    ghostty: Ghostty,
    /// The colours set, once set, with the ground and ink for what they leave unset.
    colors: Option<(Colors, RgbColor, RgbColor)>,
    /// Pixels scrolled that don't make a whole line yet.
    scrolled: Pixels,
    grid: Rc<Cell<Grid>>,
    /// Last painted IME anchor, to invalidate native candidate geometry when it moves.
    ime_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    held: Option<Held>,
    /// The link under the pointer while ⌘ is held, ⌃ off macOS, underlined for a click to open.
    link: Option<Arc<str>>,
    /// Scrolling a selection dragged past the top or bottom, a row a tick.
    autoscrolling: Option<Task<()>>,
    /// Drawing again once the program's hold on the screen times out, as nothing else may.
    hold_timeout: Option<Task<()>>,
    /// The grid's size as last measured, which the shell follows at most every `RESIZE_EVERY`.
    wanted: Size,
    /// Waiting out `RESIZE_EVERY` since the shell was last resized.
    resizing: Option<Task<()>>,
    /// The textures of the images the last frame drawn showed (kitty graphics), by their
    /// generation, which changes with their pixels.
    textures: HashMap<u64, Arc<RenderImage>>,
    pending: Pending,
    focus: FocusHandle,
    store: WeakEntity<Store>,
    _updates: Task<()>,
}

/// What a button pressed over the terminal does until it's let go.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Held {
    /// The program tracking the mouse is told where it goes.
    Reported,
    /// It selects, as Ghostty does, from the pointer last over `at` with `modifiers` held.
    Selecting {
        at: Point<Pixels>,
        modifiers: Modifiers,
    },
}

impl EventEmitter<TerminalEvent> for Terminal {}

impl Focusable for Terminal {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Terminal {
    /// The size a shell starts at, which the terminal's first frame corrects.
    pub const OPENING: Size = Size {
        cols: 80,
        rows: 24,
        cell_width: 8,
        cell_height: 16,
    };

    /// A terminal on the shell just started to run `command`, if any, coloured as `ghostty`
    /// says.
    pub fn new(
        shell: Shell,
        command: Option<SharedString>,
        ghostty: Ghostty,
        store: WeakEntity<Store>,
        cx: &mut App,
    ) -> anyhow::Result<Entity<Self>> {
        let colors = colors_of(Theme::get(cx));
        let (tty, updates) = Tty::new(shell, &colors.0, colors.1, colors.2)?;
        Ok(Self::showing(
            tty,
            command,
            updates,
            Some(colors),
            ghostty,
            store,
            cx,
        ))
    }

    /// A terminal on a shell the build this one took over from handed over, showing what it
    /// showed then. Adopted before the window opens, which brings the theme, it's coloured as
    /// it's first drawn.
    #[cfg(unix)]
    pub fn adopt(
        detached: Detached,
        command: Option<SharedString>,
        store: WeakEntity<Store>,
        cx: &mut App,
    ) -> anyhow::Result<Entity<Self>> {
        let (tty, updates) = Tty::adopt(detached)?;
        Ok(Self::showing(
            tty,
            command,
            updates,
            None,
            Ghostty::load(),
            store,
            cx,
        ))
    }

    fn showing(
        tty: Tty,
        command: Option<SharedString>,
        mut updates: Updates,
        colors: Option<(Colors, RgbColor, RgbColor)>,
        ghostty: Ghostty,
        store: WeakEntity<Store>,
        cx: &mut App,
    ) -> Entity<Self> {
        let size = tty.size();
        let terminal = cx.new(|cx: &mut Context<Self>| Self {
            tty,
            command,
            ghostty,
            colors,
            scrolled: fixed(0.),
            grid: Rc::new(Cell::new(Grid::opening(size))),
            ime_bounds: Rc::new(Cell::new(None)),
            held: None,
            link: None,
            autoscrolling: None,
            hold_timeout: None,
            wanted: size,
            resizing: None,
            textures: HashMap::new(),
            pending: Pending::default(),
            focus: cx.focus_handle(),
            store,
            // The emulator reads the shell on a thread of its own, as Ghostty does, so a program
            // printing without pause never holds up the UI; this only shows what it last drew.
            _updates: cx.spawn(async move |this, cx| {
                while updates.next().await.is_some() {
                    if this.update(cx, |this, cx| this.updated(cx)).is_err() {
                        return;
                    }
                }
                this.update(cx, |_, cx| cx.emit(TerminalEvent::Exited)).ok();
            }),
        });
        (cx.observe_release(&terminal, |this, cx| {
            release_textures(std::mem::take(&mut this.textures), cx);
        }))
        .detach();
        terminal
    }

    pub fn title(&self) -> SharedString {
        shown_title(&self.tty.title(), self.command.as_deref())
    }

    /// The program it was started to run, by name, if it was, for the next build to title it by.
    #[cfg(unix)]
    pub fn command(&self) -> Option<&SharedString> {
        self.command.as_ref()
    }

    pub fn status(&self) -> Status {
        self.tty.status()
    }

    /// Whether this is on screen, for the emulator to draw only then. Out of sight, it doesn't
    /// have the keys.
    pub fn set_shown(&mut self, shown: bool) {
        self.tty.set_shown(shown);
        if !shown {
            self.tty.set_focused(false);
            // Its pointer listeners go with it, so no release would end a press it holds.
            self.held = None;
            self.autoscrolling = None;
            self.ime_bounds.set(None);
            self.pending = Pending::None;
        }
    }

    /// Stops reading the shell, for another to adopt it, with what it showed until then.
    #[cfg(unix)]
    pub fn detach(&mut self) -> anyhow::Result<Detached> {
        self.tty.detach()
    }

    /// Tells of what the program running is at, if that changed since last told.
    fn restatused(&mut self, cx: &mut Context<Self>) {
        if let Some(status) = self.tty.restatused() {
            cx.emit(TerminalEvent::Restatused(status));
        }
    }

    /// The emulator has more to show.
    fn updated(&mut self, cx: &mut Context<Self>) {
        if let Some(title) = self.tty.retitled() {
            let title = shown_title(&title, self.command.as_deref());
            cx.emit(TerminalEvent::Retitled(title));
        }
        self.restatused(cx);
        // What a program in it copies, as `OSC 52` asks.
        if let Some(text) = self.tty.copied() {
            clipboard::copy_silently(text, cx);
        }
        // A moment past it, as a redraw before it changes nothing and so draws nothing to wake
        // this again.
        self.hold_timeout = self.tty.hold_left().map(|left| {
            cx.spawn(async move |this, cx| {
                let past = left + Duration::from_millis(1);
                cx.background_executor().timer(past).await;
                this.update(cx, |this, _| this.tty.redraw()).ok();
            })
        });
        cx.notify();
    }

    /// Resizes the shell to `size` now, or once `RESIZE_EVERY` has passed since it last was, to
    /// the size wanted then.
    fn resize(&mut self, size: Size, cx: &mut Context<Self>) {
        self.wanted = size;
        if self.resizing.is_some() {
            return;
        }
        self.tty.resize(size);
        cx.notify();
        self.resizing = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(RESIZE_EVERY).await;
            (this.update(cx, |this, cx| {
                this.resizing = None;
                if this.wanted != this.tty.size() {
                    this.resize(this.wanted, cx);
                }
            }))
            .ok();
        }));
    }

    /// The images `frame` shows, each with its texture, made for those it newly shows. Those
    /// of images it no longer shows are released.
    fn textured(&mut self, frame: &Frame, cx: &mut App) -> Vec<(Placement, Arc<RenderImage>)> {
        let mut kept = HashMap::with_capacity(frame.images.len());
        let mut shown = Vec::with_capacity(frame.images.len());
        for placement in &frame.images {
            let generation = placement.image.generation;
            let texture = (kept.get(&generation).cloned())
                .or_else(|| self.textures.remove(&generation))
                .or_else(|| texture(&placement.image));
            let Some(texture) = texture else {
                continue;
            };
            kept.insert(generation, texture.clone());
            shown.push((placement.clone(), texture));
        }
        release_textures(std::mem::replace(&mut self.textures, kept), cx);
        shown
    }

    fn typed(&mut self, cx: &mut Context<Self>) {
        self.scrolled = fixed(0.);
        cx.notify();
    }

    fn text_size(&self, cx: &App) -> f32 {
        let chosen = (self.store.upgrade()).and_then(|store| store.read(cx).prefs.terminal_text);
        (chosen.map(f32::from))
            .or(self.ghostty.font_size)
            .unwrap_or(TEXT_SIZE)
    }

    /// `theme`'s terminal colours, or the app's own ground and ink where they set none.
    fn set_colors(&mut self, theme: &Theme) {
        let colors = colors_of(theme);
        if self.colors.as_ref() == Some(&colors) {
            return;
        }
        (self.tty).set_colors(&colors.0, colors.1, colors.2);
        self.colors = Some(colors);
    }

    /// `position` in the window on the terminal's surface.
    fn surface(&self, position: Point<Pixels>) -> mouse::Position {
        self.grid.get().surface(position, self.tty.size())
    }

    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.pending.defer(event) {
            return;
        }
        let keystroke = &event.keystroke;
        let modifiers = keystroke.modifiers;
        // ⌘ chords stay the app's, but for copying, selecting all and pasting and, as Ghostty
        // sends them on macOS, deleting to the line's start and going to either end.
        if modifiers.platform {
            let alone = !(modifiers.shift || modifiers.alt || modifiers.control);
            match keystroke.key.as_str() {
                "c" if alone => self.copy_selected(cx),
                "a" if alone => self.tty.select_all(),
                "v" => self.paste_clipboard(window, cx),
                "backspace" if alone => self.tty.input(b"\x15"),
                "left" if alone => self.tty.input(b"\x01"),
                "right" if alone => self.tty.input(b"\x05"),
                _ => return,
            }
            self.typed(cx);
            cx.stop_propagation();
            return;
        }
        self.press(keystroke, cx);
        cx.stop_propagation();
    }

    /// All it shows, its scrollback and its screen, as plain text, once its emulator gets to it.
    pub(crate) fn text(&self) -> futures::channel::oneshot::Receiver<Option<String>> {
        self.tty.text()
    }

    /// Send `keystroke` to the shell as a key press would, whether or not the terminal has the
    /// keys.
    pub(crate) fn press(&mut self, keystroke: &Keystroke, cx: &mut Context<Self>) {
        let text = (keystroke.key_char.clone()).filter(|text| !text.chars().any(char::is_control));
        let mut chars = keystroke.key.chars();
        let unshifted = match keystroke.key.as_str() {
            "space" => Some(' '),
            _ => chars.next().filter(|_| chars.next().is_none()),
        };
        (self.tty).key(
            key_for(&keystroke.key),
            mods(keystroke.modifiers),
            text,
            unshifted,
        );
        self.typed(cx);
    }

    fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        if event.button == MouseButton::Left
            && follows_links(event.modifiers, cx)
            && let Some(link) = self.link_at(event.position)
        {
            cx.open_url(&link);
        } else if self.reports(event.modifiers) {
            let button = button(event.button);
            self.report(
                mouse::Action::Press,
                button,
                event.position,
                event.modifiers,
            );
            self.held = Some(Held::Reported);
        } else if event.button == MouseButton::Left {
            let at = self.surface(event.position);
            self.tty.select_press(at, event.click_count > 1);
            self.held = Some(Held::Selecting {
                at: event.position,
                modifiers: event.modifiers,
            });
            cx.notify();
        }
    }

    /// While a button pressed over the terminal is held it follows the pointer anywhere, first
    /// in line so nothing under the pointer reacts; otherwise only over the terminal.
    fn mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        phase: DispatchPhase,
        hovered: bool,
        cx: &mut Context<Self>,
    ) {
        match (self.held, phase) {
            (Some(Held::Reported), DispatchPhase::Capture) => {
                let button = event.pressed_button.and_then(button);
                self.report(
                    mouse::Action::Motion,
                    button,
                    event.position,
                    event.modifiers,
                );
                cx.stop_propagation();
            }
            (Some(Held::Selecting { .. }), DispatchPhase::Capture) => {
                self.held = Some(Held::Selecting {
                    at: event.position,
                    modifiers: event.modifiers,
                });
                let at = self.surface(event.position);
                self.tty.select_drag(at, rectangle(event.modifiers));
                self.autoscroll(event.position, cx);
                cx.notify();
                cx.stop_propagation();
            }
            (None, DispatchPhase::Bubble) => {
                if hovered && self.reports(event.modifiers) {
                    self.report(mouse::Action::Motion, None, event.position, event.modifiers);
                }
                self.hover(hovered.then_some(event.position), event.modifiers, cx);
            }
            _ => {}
        }
    }

    /// Holding ⌘ down or letting it go over a link underlines it or stops.
    fn modifiers_changed(
        &mut self,
        event: &ModifiersChangedEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.hover(Some(window.mouse_position()), event.modifiers, cx);
    }

    /// Underlines the link under the pointer, over the terminal at `position` in the window,
    /// while `modifiers` follow links.
    fn hover(
        &mut self,
        position: Option<Point<Pixels>>,
        modifiers: Modifiers,
        cx: &mut Context<Self>,
    ) {
        let link = position
            .filter(|_| follows_links(modifiers, cx))
            .and_then(|position| self.link_at(position));
        if link != self.link {
            self.link = link;
            cx.notify();
        }
    }

    /// What the cell drawn under `position` in the window links to.
    fn link_at(&self, position: Point<Pixels>) -> Option<Arc<str>> {
        link_at(&self.tty.frame().rows, self.grid.get(), position)
    }

    fn mouse_up(&mut self, event: &MouseUpEvent, phase: DispatchPhase) {
        if phase != DispatchPhase::Capture {
            return;
        }
        match self.held.take() {
            Some(Held::Reported) => {
                let button = button(event.button);
                self.report(
                    mouse::Action::Release,
                    button,
                    event.position,
                    event.modifiers,
                );
            }
            Some(Held::Selecting { .. }) => {
                let at = self.surface(event.position);
                self.tty.select_release(at);
                self.autoscrolling = None;
            }
            None => {}
        }
    }

    /// Ticks while the selection is dragged past the top or bottom, about as often as Ghostty's
    /// do. Told by where the pointer is, as the emulator learns of the drag only after.
    fn autoscroll(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        if !self.past_edge(position) {
            self.autoscrolling = None;
            return;
        }
        if self.autoscrolling.is_some() {
            return;
        }
        self.autoscrolling = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(15))
                    .await;
                let ticked = this.update(cx, |this, cx| {
                    let Some(Held::Selecting { at, modifiers }) = this.held else {
                        return false;
                    };
                    if !this.past_edge(at) {
                        return false;
                    }
                    let surface = this.surface(at);
                    cx.notify();
                    this.tty.select_autoscroll(surface, rectangle(modifiers));
                    true
                });
                if !ticked.unwrap_or(false) {
                    break;
                }
            }
            (this.update(cx, |this, _| this.autoscrolling = None)).ok();
        }));
    }

    /// Whether `position` in the window is above the grid's top or below its bottom.
    fn past_edge(&self, position: Point<Pixels>) -> bool {
        let grid = self.grid.get();
        let y = position.y - grid.origin.y;
        y < fixed(0.) || y >= grid.cell.height * f32::from(self.tty.size().rows)
    }

    /// Whether the program tracking the mouse is told of it. ⇧ keeps it for selecting, as
    /// Ghostty's `mouse-shift-capture` does by default.
    fn reports(&self, modifiers: Modifiers) -> bool {
        !modifiers.shift && self.tty.tracks_mouse()
    }

    fn report(
        &mut self,
        action: mouse::Action,
        button: Option<mouse::Button>,
        position: Point<Pixels>,
        modifiers: Modifiers,
    ) {
        let at = self.surface(position);
        self.tty.mouse(action, button, at, mods(modifiers));
    }

    fn copy_selected(&self, cx: &mut Context<Self>) {
        if let Some(text) = self.tty.selected() {
            clipboard::copy_silently(text, cx);
        }
    }

    /// Paste the clipboard: files as if dropped, else text as it is, which on Windows an image
    /// of it can come with. A terminal can't be sent an image, so one alone is pasted as the key
    /// that has an agent read it from the clipboard itself: ⌃V, or on Windows Alt+V.
    fn paste_clipboard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(item) = clipboard::item(cx) else {
            return;
        };
        let files = item.entries().iter().find_map(|entry| match entry {
            ClipboardEntry::ExternalPaths(paths) => Some(paths),
            _ => None,
        });
        if let Some(files) = files {
            self.dropped(files, window, cx);
        } else if let Some(text) = item.text() {
            self.paste(&text, window, cx);
        } else if (item.entries().iter()).any(|entry| matches!(entry, ClipboardEntry::Image(_))) {
            let key: &[u8] = if cfg!(windows) { b"\x1bv" } else { b"\x16" };
            self.tty.input(key);
        }
    }

    /// Files dropped on the terminal are pasted as their paths, quoted for the shell, as in
    /// Ghostty.
    fn dropped(&mut self, paths: &ExternalPaths, window: &mut Window, cx: &mut Context<Self>) {
        let paths = paths.paths().iter().map(|path| path.to_string_lossy());
        self.paste_quoted(paths, window, cx);
    }

    /// A row dragged from the navigator is pasted as ⌘C copies it, and a file, hunk or lines
    /// dragged from the diff as their patch ([`Store::pasted`]).
    fn dropped_row(&mut self, _: &Dragged, window: &mut Window, cx: &mut Context<Self>) {
        let text =
            (self.store.upgrade()).and_then(|store| Some(store.read(cx).pasted()?.into_owned()));
        if let Some(text) = text {
            self.paste(&text, window, cx);
        }
    }

    /// A project dragged from the navigator is pasted as its folder.
    fn dropped_project(&mut self, drag: &ProjectDrag, window: &mut Window, cx: &mut Context<Self>) {
        let Some(store) = self.store.upgrade() else {
            return;
        };
        if let Some(path) = store.read(cx).path(&drag.id) {
            self.paste_quoted([path.to_string_lossy()], window, cx);
        }
    }

    /// Paste `words` side by side, each quoted for the shell where it needs to be, and take
    /// the keys.
    fn paste_quoted(
        &mut self,
        words: impl IntoIterator<Item = impl AsRef<str>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.paste(&shell_quoted(words), window, cx);
    }

    /// Paste `text` as it is and take the keys.
    pub(crate) fn paste(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        self.tty.paste(text);
        self.typed(cx);
    }

    fn scroll(&mut self, event: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        let line = self.grid.get().cell.height;
        self.scrolled += event.delta.pixel_delta(line).y;
        let lines = (self.scrolled / line).trunc();
        if lines != 0. {
            self.scrolled -= line * lines;
            let at = self.surface(event.position);
            self.tty.scroll(lines, at, mods(event.modifiers));
            cx.notify();
        }
    }
}

impl Render for Terminal {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::get(cx).clone();
        self.set_colors(&theme);
        let text_size = self.text_size(cx);
        let font = theme.terminal_font.clone();
        let bold = theme.terminal_bold;
        let text_system = window.text_system();
        let font_size = theme.scaled(text_size);
        let font_id = text_system.resolve_font(&font);
        let cell_width = (text_system.advance(font_id, font_size, 'm'))
            .map_or(font_size * 0.6, |advance| advance.width);
        // A row is as tall as the font, to the device pixel, as in Ghostty, so the font's box
        // drawing joins up from row to row.
        let ascent = text_system.ascent(font_id, font_size);
        let descent = text_system.descent(font_id, font_size).abs();
        let scale = window.scale_factor();
        let cell_height = ((ascent + descent) * scale).round() / scale;
        let focused = self.focus.is_focused(window);
        if !focused {
            self.pending = Pending::None;
        }
        // GPUI draws the window again as focus moves and as it comes in front or goes behind.
        self.tty.set_focused(focused && window.is_window_active());
        // Given the keys, a result it showed is no news.
        self.restatused(cx);
        let pointer_style = match (&self.link, self.tty.tracks_mouse()) {
            (Some(_), _) => CursorStyle::PointingHand,
            (None, true) => CursorStyle::Arrow,
            (None, false) => CursorStyle::IBeam,
        };
        let link = self.link.clone();
        let frame = self.tty.frame();
        let images = self.textured(&frame, cx);
        let rows = frame.clone();
        let this = cx.entity().downgrade();
        let measured = Rc::new(Cell::new(self.wanted));
        let drawn = self.grid.clone();
        let ime_bounds = self.ime_bounds.clone();
        let pointer = this.clone();
        let (background, foreground) = (hsla(frame.background), hsla(frame.foreground));
        let cursor_color = hsla(frame.cursor_color);
        // A bar or underline is a device pixel thick, as Ghostty's.
        let thickness = fixed(1.) / scale;
        let preedit = self.pending.marked().map(|text| {
            text_system.shape_line(
                text.clone(),
                font_size,
                &[TextRun {
                    len: text.len(),
                    font: font.clone(),
                    color: foreground,
                    underline: Some(UnderlineStyle {
                        thickness,
                        color: Some(foreground),
                        wavy: false,
                    }),
                    ..Default::default()
                }],
                None,
            )
        });
        let cursor = frame.cursor.as_ref().filter(|_| preedit.is_none());
        let cursor = cursor.map(|cursor| {
            let at = div()
                .absolute()
                .left(cell_width * f32::from(cursor.x))
                .top(cell_height * f32::from(cursor.y))
                .w(cell_width * f32::from(cursor.width))
                .h(cell_height);
            // In the shape the program asks for, as nvim's bar in insert mode, but hollow while
            // unfocused whatever it is, as in Ghostty.
            match cursor.style {
                _ if !focused => at.border_1().border_color(cursor_color),
                CursorVisualStyle::BlockHollow => at.border_1().border_color(cursor_color),
                CursorVisualStyle::Bar => at.w(thickness).bg(cursor_color),
                // Where the text's underline is drawn.
                CursorVisualStyle::Underline => at
                    .top(
                        cell_height * f32::from(cursor.y)
                            + gpui::underline_y_offset(cell_height, ascent, descent),
                    )
                    .h(thickness)
                    .bg(cursor_color),
                // A block, as is the default, for a shape libghostty adds later.
                _ => at
                    .bg(cursor_color)
                    .text_color(background)
                    .child(cursor.text.clone()),
            }
        });
        let mut cursor = div().size_full().children(cursor).into_any_element();
        let input = cx.entity();
        let focus = self.focus.clone();
        let grid = canvas(
            move |bounds, window, cx| {
                // Cells in device pixels, as Ghostty tells programs. Programs that show images,
                // as pi, shape them by the cells' pixels, and whole logical pixels are too coarse
                // for that: a cell 6.5 wide told as 7 squeezes an image by 7%.
                let size = Size {
                    cols: ((bounds.size.width / cell_width).floor() as u16).max(2),
                    rows: ((bounds.size.height / cell_height).floor() as u16).max(1),
                    cell_width: (f32::from(cell_width) * scale).round() as u16,
                    cell_height: (f32::from(cell_height) * scale).round() as u16,
                };
                let cell = gpui::size(cell_width, cell_height);
                let placed = Grid::at(bounds, cell, scale);
                drawn.set(placed);
                if size != measured.get() {
                    measured.set(size);
                    window.defer(cx, move |_, cx| {
                        this.update(cx, |this, cx| this.resize(size, cx)).ok();
                    });
                }
                let space = bounds.size.map(AvailableSpace::Definite);
                cursor.prepaint_as_root(placed.origin, space, window, cx);
                let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
                (hitbox, placed, cursor)
            },
            move |_, (hitbox, grid, mut cursor), window, cx| {
                let anchor = frame.cursor_position.filter(|_| focused).map(|(x, y)| {
                    Bounds::new(
                        grid.origin
                            + gpui::point(
                                grid.cell.width * f32::from(x),
                                grid.cell.height * f32::from(y),
                            ),
                        grid.cell,
                    )
                });
                if ime_bounds.replace(anchor) != anchor && focused {
                    window.invalidate_character_coordinates();
                }
                let link = link.as_deref();
                // In layers, as Ghostty draws them.
                paint_images(&images, ImageLayer::BelowBackground, grid, window);
                paint_backgrounds(&rows.rows, grid.origin, grid.cell, window);
                paint_images(&images, ImageLayer::BelowText, grid, window);
                paint_text(&rows.rows, grid.origin, grid.cell, bold, link, window, cx);
                // The cursor goes with the text, as in Ghostty, so an image over its cell hides it.
                cursor.paint(window, cx);
                paint_images(&images, ImageLayer::AboveText, grid, window);
                // Long pre-edit is clipped here; wrapping is outside this terminal input model.
                if let Some((line, at)) = preedit.as_ref().zip(anchor) {
                    // Shaping can put a nominally two-cell run a fraction past its edge.
                    let cells = (line.width / grid.cell.width).round().max(1.) as u16;
                    let columns = frame.preedit_columns(cells);
                    let width = grid.cell.width * f32::from(columns);
                    window.paint_quad(gpui::fill(
                        Bounds::new(at.origin, gpui::size(width, grid.cell.height)),
                        background,
                    ));
                    line.paint(
                        at.origin,
                        grid.cell.height,
                        TextAlign::Left,
                        None,
                        window,
                        cx,
                    )
                    .ok();
                }
                window.handle_input(
                    &focus,
                    TerminalInputHandler {
                        terminal: input,
                        cursor_bounds: anchor,
                        line: preedit.map(Box::new),
                    },
                    cx,
                );
                window.on_mouse_event({
                    let this = pointer.clone();
                    move |event: &MouseMoveEvent, phase, window, cx| {
                        let hovered = hitbox.is_hovered(window);
                        (this.update(cx, |this, cx| this.mouse_move(event, phase, hovered, cx)))
                            .ok();
                    }
                });
                window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                    pointer
                        .update(cx, |this, _| this.mouse_up(event, phase))
                        .ok();
                });
            },
        )
        .absolute()
        .size_full();
        div()
            .id("terminal")
            .key_context("Terminal TextInput")
            .track_focus(&self.focus)
            .on_action(cx.listener(|terminal, _: &CopyFromTerminal, _, cx| {
                terminal.copy_selected(cx);
                terminal.typed(cx);
            }))
            .on_action(cx.listener(|terminal, _: &PasteIntoTerminal, window, cx| {
                terminal.paste_clipboard(window, cx);
                terminal.typed(cx);
            }))
            .on_key_down(cx.listener(Self::key_down))
            .on_key_up(cx.listener(|this, _, _, _| this.pending.forget_key()))
            .on_any_mouse_down(cx.listener(Self::mouse_down))
            .on_modifiers_changed(cx.listener(Self::modifiers_changed))
            .on_drop(cx.listener(Self::dropped))
            .on_drop(cx.listener(Self::dropped_row))
            .on_drop(cx.listener(Self::dropped_project))
            .on_scroll(cx.listener(Self::scroll))
            .cursor(pointer_style)
            .size_full()
            // As far in as its bar's icon, so the text lines up under it.
            .p(dp(12.))
            .bg(background)
            .text_color(foreground)
            .font_family(font.family)
            .when(!font.features.tag_value_list().is_empty(), |el| {
                el.font_features(font.features)
            })
            .text_off_scale(text_size)
            .line_height(cell_height)
            .child(div().relative().size_full().overflow_hidden().child(grid))
    }
}

/// Where the grid was last drawn in the window, and the size its cells were drawn at.
#[derive(Clone, Copy)]
struct Grid {
    origin: Point<Pixels>,
    cell: gpui::Size<Pixels>,
}

impl Grid {
    /// Cells from the top left of `bounds`, to the device pixel, so what whole cells leave
    /// over falls below and to the right, as Ghostty lays them out by default. Spread evenly
    /// around them, as its `window-padding-balance` does, the text jumps by up to half a cell
    /// with every pixel a tile's divider is dragged.
    fn at(bounds: Bounds<Pixels>, cell: gpui::Size<Pixels>, scale: f32) -> Self {
        let snap = |at: Pixels| (at * scale).round() / scale;
        Self {
            origin: gpui::point(snap(bounds.origin.x), snap(bounds.origin.y)),
            cell,
        }
    }

    /// Until it's drawn, cells are as many points as the shell was told they're pixels, a
    /// stand-in the first draw replaces.
    fn opening(size: Size) -> Self {
        Self {
            origin: Point::default(),
            cell: gpui::size(
                fixed(f32::from(size.cell_width)),
                fixed(f32::from(size.cell_height)),
            ),
        }
    }

    /// `position` in the window on the surface the encoders see, whose cells are `size`'s
    /// whole pixels rather than the fractional ones drawn.
    fn surface(self, position: Point<Pixels>, size: Size) -> mouse::Position {
        let at = position - self.origin;
        mouse::Position {
            x: at.x / self.cell.width * f32::from(size.cell_width),
            y: at.y / self.cell.height * f32::from(size.cell_height),
        }
    }
}

/// What the cell under `position` in the window links to, on `rows` drawn on `grid`.
fn link_at(rows: &[Arc<Row>], grid: Grid, position: Point<Pixels>) -> Option<Arc<str>> {
    let at = position - grid.origin;
    if at.x < fixed(0.) || at.y < fixed(0.) {
        return None;
    }
    let column = (at.x / grid.cell.width).floor() as u16;
    let row = rows.get((at.y / grid.cell.height).floor() as usize)?;
    let run = row.runs.iter().find(|run| run.columns.contains(&column))?;
    run.link.clone()
}

/// `words` side by side, each quoted for the shell where it needs to be.
pub(crate) fn shell_quoted(words: impl IntoIterator<Item = impl AsRef<str>>) -> String {
    let quoted: Vec<_> = (words.into_iter())
        .map(|word| match cfg!(windows) {
            true => windows_quoted(word.as_ref()),
            false => shell_words::quote(word.as_ref()).into_owned(),
        })
        .collect();
    quoted.join(" ")
}

/// `word` in double quotes where it needs them, for cmd.exe, which terminals start on Windows and
/// which takes a single quote for part of the name. PowerShell run in one expands a `$` between
/// them, but nothing quotes a `$` for both.
fn windows_quoted(word: &str) -> String {
    let plain = |c: char| c.is_alphanumeric() || r"\/:._-~".contains(c);
    if word.chars().all(plain) {
        return word.to_owned();
    }
    format!("\"{}\"", word.replace('"', "\"\""))
}

/// Whether ⌘ alone is held, ⌃ alone off macOS, for a click to open the link under the
/// pointer, as in Ghostty.
fn follows_links(modifiers: Modifiers, cx: &App) -> bool {
    modifiers == Modifiers::secondary_key(cx)
}

/// `theme`'s terminal colours, with the app's own ground and ink for what they leave unset.
fn colors_of(theme: &Theme) -> (Colors, RgbColor, RgbColor) {
    let terminal = theme.terminal.clone();
    (
        terminal,
        rgb_color(theme.background),
        rgb_color(theme.foreground),
    )
}

/// Whether a drag selects a block, with ⌥ on macOS and ⌃⌥ elsewhere, as in Ghostty.
fn rectangle(modifiers: Modifiers) -> bool {
    modifiers.alt && (cfg!(target_os = "macos") || modifiers.control)
}

fn button(button: MouseButton) -> Option<mouse::Button> {
    match button {
        MouseButton::Left => Some(mouse::Button::Left),
        MouseButton::Right => Some(mouse::Button::Right),
        MouseButton::Middle => Some(mouse::Button::Middle),
        MouseButton::Navigate(_) => None,
    }
}

fn mods(modifiers: Modifiers) -> Mods {
    let mut mods = Mods::empty();
    mods.set(Mods::SHIFT, modifiers.shift);
    mods.set(Mods::ALT, modifiers.alt);
    mods.set(Mods::CTRL, modifiers.control);
    mods
}

/// What the shell titled the terminal, else the program it was started to run, else that it's
/// one.
fn shown_title(title: &str, command: Option<&str>) -> SharedString {
    match (title.trim(), command) {
        ("", Some(command)) => command.to_owned().into(),
        ("", None) => "Terminal".into(),
        (title, _) => title.to_owned().into(),
    }
}

/// `title` as a row shows it, for a terminal open on `checkout`. A shell's own title,
/// `user@host:path`, says only where it is: the folder from the checkout, "Terminal" at its
/// root, and the host first when the shell is on another machine. A program's title shows as
/// it set it.
pub(crate) fn tidy_title(title: SharedString, checkout: Option<&Path>) -> SharedString {
    let home = but_path::home_dir();
    match where_shell_is(&title, checkout, home.as_deref(), local_host()) {
        Some(place) => place.into(),
        None => title,
    }
}

/// Where a shell titled `title` by its default, `user@host:path`, is: `None` for any other
/// title. `host` is this machine's, when known.
fn where_shell_is(
    title: &str,
    checkout: Option<&Path>,
    home: Option<&Path>,
    host: Option<&str>,
) -> Option<String> {
    let (user_host, path) = title.split_once(':')?;
    let (user, shell_host) = user_host.split_once('@')?;
    let path = path.trim();
    if [user, shell_host]
        .iter()
        .any(|part| part.is_empty() || part.contains(char::is_whitespace))
        || path.is_empty()
    {
        return None;
    }
    if host.is_some_and(|host| !same_host(host, shell_host)) {
        return Some(format!("{shell_host}: {path}"));
    }
    let full = match (path.strip_prefix('~'), home) {
        (Some(""), Some(home)) => home.to_path_buf(),
        (Some(rest), Some(home)) if rest.starts_with('/') => {
            home.join(rest.trim_start_matches('/'))
        }
        _ => PathBuf::from(path),
    };
    match checkout.and_then(|checkout| full.strip_prefix(checkout).ok()) {
        Some(inside) if inside.as_os_str().is_empty() => Some("Terminal".to_owned()),
        Some(inside) => Some(inside.to_string_lossy().into_owned()),
        None => Some(path.to_owned()),
    }
}

/// Whether two names are the same machine's, as shells shorten it to before its first dot.
fn same_host(a: &str, b: &str) -> bool {
    let short = |name: &str| name.split('.').next().unwrap_or(name).to_lowercase();
    short(a) == short(b)
}

/// This machine's name, as shells title it.
fn local_host() -> Option<&'static str> {
    static HOST: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    HOST.get_or_init(read_host).as_deref()
}

#[cfg(unix)]
fn read_host() -> Option<String> {
    let mut name = [0u8; 256];
    // SAFETY: `name` is writable for its whole length, which is passed with it.
    let read = unsafe { libc::gethostname(name.as_mut_ptr().cast(), name.len()) };
    if read != 0 {
        return None;
    }
    let name = std::ffi::CStr::from_bytes_until_nul(&name).ok()?;
    Some(name.to_string_lossy().into_owned()).filter(|name| !name.is_empty())
}

#[cfg(not(unix))]
fn read_host() -> Option<String> {
    std::env::var("COMPUTERNAME").ok()
}

/// The program `run` starts, by its file's name: `codex` for `codex --full-auto`, or for
/// `~/bin/codex`.
pub(crate) fn command_name(run: &str) -> Option<SharedString> {
    let program = run.split_whitespace().next()?;
    let name = program.rsplit('/').next().filter(|name| !name.is_empty())?;
    Some(name.to_owned().into())
}

/// A texture of `image`, or none if its pixels don't fill its size.
fn texture(image: &Image) -> Option<Arc<RenderImage>> {
    // gpui draws BGRA.
    let bgra: Vec<u8> = (image.rgba.as_chunks::<4>().0.iter())
        .flat_map(|&[r, g, b, a]| [b, g, r, a])
        .collect();
    let pixels = image::RgbaImage::from_raw(image.width, image.height, bgra)?;
    Some(Arc::new(RenderImage::new([image::Frame::new(pixels)])))
}

/// Frees `textures` from every window, once no window is being updated, as `drop_image` skips
/// one that is.
fn release_textures(textures: HashMap<u64, Arc<RenderImage>>, cx: &mut App) {
    if textures.is_empty() {
        return;
    }
    cx.defer(move |cx| {
        for texture in textures.into_values() {
            cx.drop_image(texture, None);
        }
    });
}

/// Paints the images in `layer` on `grid`, each the part of its image it shows over its
/// cells. The terminal's bounds clip those partly out of view.
fn paint_images(
    images: &[(Placement, Arc<RenderImage>)],
    layer: ImageLayer,
    grid: Grid,
    window: &mut Window,
) {
    let cell = grid.cell;
    for (placement, texture) in images
        .iter()
        .filter(|(placement, _)| placement.layer == layer)
    {
        if placement.source_width == 0 || placement.source_height == 0 {
            continue;
        }
        let shown = Bounds::new(
            grid.origin + gpui::point(cell.width * placement.x, cell.height * placement.y),
            gpui::size(cell.width * placement.width, cell.height * placement.height),
        );
        // The whole image, scaled and placed so the part shown lands on its cells, for GPUI to
        // draw only that part.
        let scale_x = shown.size.width / placement.source_width as f32;
        let scale_y = shown.size.height / placement.source_height as f32;
        let image = &placement.image;
        let whole = Bounds::new(
            shown.origin
                - gpui::point(
                    scale_x * placement.source_x as f32,
                    scale_y * placement.source_y as f32,
                ),
            gpui::size(scale_x * image.width as f32, scale_y * image.height as f32),
        );
        (window.paint_image(shown, whole, Default::default(), texture.clone(), 0, false)).ok();
    }
}

/// Paints the backgrounds of `rows` on the grid from `origin`, all before any text so no cell's
/// covers a glyph reaching into it.
fn paint_backgrounds(
    rows: &[Arc<Row>],
    origin: Point<Pixels>,
    cell: gpui::Size<Pixels>,
    window: &mut Window,
) {
    for (y, row) in rows.iter().enumerate() {
        for (columns, color) in backgrounds(row) {
            let size = gpui::size(
                cell.width * f32::from(columns.end - columns.start),
                cell.height,
            );
            let at = gpui::point(
                origin.x + cell.width * f32::from(columns.start),
                origin.y + cell.height * y as f32,
            );
            window.paint_quad(gpui::fill(Bounds::new(at, size), hsla(color)));
        }
    }
}

/// Paints the text of `rows` on the grid from `origin`, bold text at `bold` and what links to
/// `link` underlined. Each run's text is shaped on its own and placed at its column, as Ghostty
/// does. GPUI keeps a shaped line while it's drawn frame after frame, so a run is shaped again
/// only when it changes, not whenever anything on its row does, as a relative line number does
/// at every move.
fn paint_text(
    rows: &[Arc<Row>],
    origin: Point<Pixels>,
    cell: gpui::Size<Pixels>,
    bold: FontWeight,
    link: Option<&str>,
    window: &mut Window,
    cx: &mut App,
) {
    let at = |column: u16, row: usize| {
        gpui::point(
            origin.x + cell.width * f32::from(column),
            origin.y + cell.height * row as f32,
        )
    };
    let text_style = window.text_style();
    let font_size = text_style.font_size.to_pixels(window.rem_size());
    let regular = text_style.font();
    let bold = Font {
        weight: bold,
        ..regular.clone()
    };
    for (y, row) in rows.iter().enumerate() {
        for (column, text, run) in shown_text(row) {
            let style = &run.style;
            let mut color = hsla(style.fg);
            if style.faint {
                // Faint as the terminal says, in the program's own colour.
                #[expect(
                    clippy::disallowed_methods,
                    reason = "a program's colour, not the app's"
                )]
                color.fade_out(0.4);
            }
            let text_run = TextRun {
                len: text.len(),
                font: if style.bold { &bold } else { &regular }.clone(),
                color,
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            // Held to the cells, as a glyph from a fallback font may be wider or narrower.
            let line = (window.text_system()).shape_line(
                text.to_owned().into(),
                font_size,
                &[text_run],
                Some(cell.width),
            );
            let origin = at(column, y);
            (line.paint(origin, cell.height, TextAlign::Left, None, window, cx)).ok();
            // Across the run's cells, where GPUI's own reach only as far as the glyphs do, which
            // a wide character's from a fallback font may fall short of. At GPUI's heights.
            let width = cell.width * f32::from(run.columns.end - column);
            let underline = match style.underline {
                Underline::None if link.is_some() && run.link.as_deref() == link => {
                    Underline::Single
                }
                underline => underline,
            };
            if underline != Underline::None {
                let offset = gpui::underline_y_offset(cell.height, line.ascent, line.descent);
                let underline = UnderlineStyle {
                    thickness: fixed(1.),
                    color: Some(color),
                    wavy: underline == Underline::Curly,
                };
                window.paint_underline(origin + gpui::point(fixed(0.), offset), width, &underline);
            }
            if style.strikethrough {
                let baseline = (cell.height - line.ascent - line.descent) / 2. + line.ascent;
                let offset = (line.ascent * 0.5 + baseline) * 0.5;
                let strikethrough = StrikethroughStyle {
                    thickness: fixed(1.),
                    color: Some(color),
                };
                let at = origin + gpui::point(fixed(0.), offset);
                window.paint_strikethrough(at, width, &strikethrough);
            }
        }
    }
}

/// The columns of `row` with a background, those side by side in one colour joined so no
/// seam shows between them.
fn backgrounds(row: &Row) -> Vec<(Range<u16>, RgbColor)> {
    let mut joined: Vec<(Range<u16>, RgbColor)> = Vec::new();
    for run in &row.runs {
        let Some(color) = run.style.bg else {
            continue;
        };
        match joined.last_mut() {
            Some((columns, last)) if *last == color && columns.end == run.columns.start => {
                columns.end = run.columns.end;
            }
            _ => joined.push((run.columns.clone(), color)),
        }
    }
    joined
}

/// The text each run of `row` shows, with the column it starts at. Blanks at either end are
/// left to the background, so a run shows the same text however wide the row is, unless
/// they're underlined or struck through.
fn shown_text(row: &Row) -> impl Iterator<Item = (u16, &str, &Run)> {
    row.runs.iter().filter_map(|run| {
        let text = row.text.get(run.text.clone())?;
        let style = &run.style;
        if style.underline != Underline::None || style.strikethrough {
            return Some((run.columns.start, text, run));
        }
        let trimmed = text.trim_start_matches(' ');
        let column = run.columns.start + (text.len() - trimmed.len()) as u16;
        let trimmed = trimmed.trim_end_matches(' ');
        (!trimmed.is_empty()).then_some((column, trimmed, run))
    })
}

fn hsla(color: RgbColor) -> Hsla {
    Rgba {
        r: f32::from(color.r) / 255.,
        g: f32::from(color.g) / 255.,
        b: f32::from(color.b) / 255.,
        a: 1.,
    }
    .into()
}

fn rgb_color(color: Hsla) -> RgbColor {
    let rgba = Rgba::from(color);
    let byte = |channel: f32| (channel * 255.).round() as u8;
    RgbColor {
        r: byte(rgba.r),
        g: byte(rgba.g),
        b: byte(rgba.b),
    }
}

/// Whether `keystroke` names a key the terminal can press, as `ui.type` checks a key it's sent.
pub(crate) fn has_key(keystroke: &Keystroke) -> bool {
    !matches!(key_for(&keystroke.key), Key::Unidentified)
}

/// The physical key GPUI names `key`, for the encoder to look up what to send.
fn key_for(key: &str) -> Key {
    let mut chars = key.chars();
    if let (Some(c), None) = (chars.next(), chars.next()) {
        const LETTERS: [Key; 26] = [
            Key::A,
            Key::B,
            Key::C,
            Key::D,
            Key::E,
            Key::F,
            Key::G,
            Key::H,
            Key::I,
            Key::J,
            Key::K,
            Key::L,
            Key::M,
            Key::N,
            Key::O,
            Key::P,
            Key::Q,
            Key::R,
            Key::S,
            Key::T,
            Key::U,
            Key::V,
            Key::W,
            Key::X,
            Key::Y,
            Key::Z,
        ];
        const DIGITS: [Key; 10] = [
            Key::Digit0,
            Key::Digit1,
            Key::Digit2,
            Key::Digit3,
            Key::Digit4,
            Key::Digit5,
            Key::Digit6,
            Key::Digit7,
            Key::Digit8,
            Key::Digit9,
        ];
        return match c.to_ascii_lowercase() {
            c @ 'a'..='z' => LETTERS
                .get(usize::from(c as u8 - b'a'))
                .copied()
                .unwrap_or(Key::Unidentified),
            c @ '0'..='9' => DIGITS
                .get(usize::from(c as u8 - b'0'))
                .copied()
                .unwrap_or(Key::Unidentified),
            '`' => Key::Backquote,
            '\\' => Key::Backslash,
            '[' => Key::BracketLeft,
            ']' => Key::BracketRight,
            ',' => Key::Comma,
            '=' => Key::Equal,
            '-' => Key::Minus,
            '.' => Key::Period,
            '\'' => Key::Quote,
            ';' => Key::Semicolon,
            '/' => Key::Slash,
            ' ' => Key::Space,
            _ => Key::Unidentified,
        };
    }
    const FUNCTION: [Key; 12] = [
        Key::F1,
        Key::F2,
        Key::F3,
        Key::F4,
        Key::F5,
        Key::F6,
        Key::F7,
        Key::F8,
        Key::F9,
        Key::F10,
        Key::F11,
        Key::F12,
    ];
    match key {
        "enter" => Key::Enter,
        "backspace" => Key::Backspace,
        "tab" => Key::Tab,
        "escape" => Key::Escape,
        "space" => Key::Space,
        "delete" => Key::Delete,
        "insert" => Key::Insert,
        "home" => Key::Home,
        "end" => Key::End,
        "pageup" => Key::PageUp,
        "pagedown" => Key::PageDown,
        "up" => Key::ArrowUp,
        "down" => Key::ArrowDown,
        "left" => Key::ArrowLeft,
        "right" => Key::ArrowRight,
        _ => (key.strip_prefix('f'))
            .and_then(|n| n.parse::<usize>().ok())
            .and_then(|n| FUNCTION.get(n.wrapping_sub(1)).copied())
            .unwrap_or(Key::Unidentified),
    }
}

#[cfg(test)]
mod tests {
    use but_tty::Style;

    use super::*;

    #[test]
    fn a_terminal_is_titled_by_its_program_until_the_program_titles_it() {
        assert_eq!(
            shown_title("", Some("codex")),
            "codex",
            "a program that sets no title is named after the command it was started with"
        );
        assert_eq!(
            shown_title("Codex · fixing tests", Some("codex")),
            "Codex · fixing tests",
            "once the program titles it, that title shows"
        );
        assert_eq!(
            shown_title("  ", None),
            "Terminal",
            "a shell started with no command and no title is only a terminal"
        );
    }

    #[test]
    fn a_shell_is_named_by_where_it_is_in_its_checkout() {
        let checkout = Path::new("/Users/pavel/Documents/GitHub/berlin-brutalism");
        let home = Path::new("/Users/pavel");
        let at = |title: &str| {
            where_shell_is(
                title,
                Some(checkout),
                Some(home),
                Some("Pavels-MacBook-Pro"),
            )
        };
        assert_eq!(
            at("pavel@Pavels-MacBook-Pro:~/Documents/GitHub/berlin-brutalism").as_deref(),
            Some("Terminal"),
            "at the checkout's root the row says nothing its card doesn't"
        );
        assert_eq!(
            at("pavel@Pavels-MacBook-Pro:~/Documents/GitHub/berlin-brutalism/src/components")
                .as_deref(),
            Some("src/components"),
            "deeper, the folder from the checkout"
        );
        assert_eq!(
            at("pavel@Pavels-MacBook-Pro: /tmp").as_deref(),
            Some("/tmp"),
            "outside it, the path as the shell wrote it"
        );
        assert_eq!(
            at("pavel@pavels-macbook-pro.local:~").as_deref(),
            Some("~"),
            "a host is the same machine up to its first dot, whatever its case"
        );
        assert_eq!(
            at("pavel@devbox:~/sites").as_deref(),
            Some("devbox: ~/sites"),
            "a shell on another machine leads with that machine"
        );
        assert_eq!(
            at("pnpm dev"),
            None,
            "a program's own title is left as it is"
        );
        assert_eq!(
            at("✳ Fix: the map's tile loading"),
            None,
            "a colon alone doesn't make a shell's title"
        );
        assert_eq!(
            at("see user@host:path"),
            None,
            "nor does text with a space before the host"
        );
    }

    #[test]
    fn a_command_is_named_by_its_program_alone() {
        assert_eq!(
            command_name("codex --full-auto").as_deref(),
            Some("codex"),
            "arguments are left out"
        );
        assert_eq!(
            command_name("/opt/homebrew/bin/claude").as_deref(),
            Some("claude"),
            "a path is named by its file"
        );
        assert_eq!(command_name("   "), None, "a blank command names nothing");
    }

    #[test]
    fn a_point_over_a_fractional_cell_lands_in_that_cell_on_the_surface() {
        let grid = Grid {
            origin: gpui::point(fixed(100.), fixed(50.)),
            cell: gpui::size(fixed(7.8), fixed(16.)),
        };
        let over_column_61 = gpui::point(fixed(100. + 7.8 * 60.5), fixed(58.));
        let at = grid.surface(over_column_61, Terminal::OPENING);
        assert_eq!(
            (at.x / 8.) as u16 + 1,
            61,
            "7.8px cells drawn map onto the 8px cells the encoders count in, not column 59"
        );
    }

    fn placed_in(x: f32, y: f32, height: f32, scale: f32) -> Point<Pixels> {
        let bounds = Bounds::new(
            gpui::point(fixed(x), fixed(y)),
            gpui::size(fixed(100.), fixed(height)),
        );
        let cell = gpui::size(fixed(8.), fixed(16.));
        Grid::at(bounds, cell, scale).origin
    }

    #[test]
    fn the_grid_stays_put_as_its_bounds_grow_by_less_than_a_row() {
        assert_eq!(
            placed_in(10., 20., 49., 1.),
            placed_in(10., 20., 63., 1.),
            "what whole rows leave over goes below them, so dragging a divider moves no text"
        );
    }

    #[test]
    fn a_grid_stays_on_the_device_pixels() {
        assert_eq!(
            placed_in(10.3, 20.2, 49., 2.),
            gpui::point(fixed(10.5), fixed(20.)),
            "bounds between device pixels start the grid on the nearest, so text stays crisp"
        );
    }

    /// A row of `runs` side by side, each its text over that many columns.
    fn row(runs: &[(&str, u16, Style)]) -> Row {
        let mut row = Row::default();
        let mut column = 0;
        for &(text, columns, style) in runs {
            let start = row.text.len();
            row.text.push_str(text);
            (row.runs).push(Run {
                text: start..row.text.len(),
                columns: column..column + columns,
                wide: false,
                style,
                link: None,
            });
            column += columns;
        }
        row
    }

    const PLAIN: Style = Style {
        fg: RgbColor { r: 0, g: 0, b: 0 },
        bg: None,
        bold: false,
        underline: Underline::None,
        strikethrough: false,
        faint: false,
    };

    #[test]
    fn a_run_shows_the_same_text_however_wide_its_row_is() {
        let shown = |row: &Row| -> Vec<(u16, String)> {
            (shown_text(row).map(|(column, text, _)| (column, text.to_owned()))).collect()
        };
        let number = Style {
            fg: RgbColor { r: 9, g: 9, b: 9 },
            ..PLAIN
        };
        let narrow = row(&[("  12 ", 5, number), ("fn main()  ", 11, PLAIN)]);
        let wide = row(&[("  12 ", 5, number), ("fn main()        ", 17, PLAIN)]);
        assert_eq!(
            shown(&narrow),
            [(2, "12".to_owned()), (5, "fn main()".to_owned())],
            "blanks are left out, each run starting where its text does"
        );
        assert_eq!(
            shown(&narrow),
            shown(&wide),
            "the blanks a wider row pads with don't change what's shaped"
        );
        let underlined = Style {
            underline: Underline::Single,
            ..PLAIN
        };
        let blank = row(&[("   ", 3, underlined)]);
        assert_eq!(
            shown(&blank),
            [(0, "   ".to_owned())],
            "blanks underlined show their line"
        );
    }

    #[test]
    fn the_link_under_a_point_is_the_one_its_cell_has() {
        let grid = Grid {
            origin: gpui::point(fixed(100.), fixed(50.)),
            cell: gpui::size(fixed(7.8), fixed(16.)),
        };
        let mut linked = row(&[("docs", 4, PLAIN), (" for more", 9, PLAIN)]);
        linked.runs[0].link = Some(Arc::from("https://example.com"));
        let rows = [Arc::new(Row::default()), Arc::new(linked)];
        let over =
            |column: f32, row: f32| gpui::point(fixed(100. + 7.8 * column), fixed(50. + 16. * row));
        assert_eq!(
            link_at(&rows, grid, over(3.5, 1.5)).as_deref(),
            Some("https://example.com"),
            "the last of the link's cells, on the second row"
        );
        assert_eq!(
            link_at(&rows, grid, over(4.5, 1.5)),
            None,
            "the cell after it links nowhere"
        );
        assert_eq!(
            link_at(&rows, grid, over(1.5, 0.5)),
            None,
            "nor does the row above"
        );
        assert_eq!(
            link_at(&rows, grid, over(-0.5, 1.5)),
            None,
            "left of the grid is no cell, though the first one links"
        );
    }

    #[test]
    #[cfg(unix)]
    fn dropped_paths_are_quoted_for_the_shell() {
        let paths = [
            "/Users/me/notes.txt",
            "/Users/me/My Files/it's here.md",
            "/tmp/$HOME;rm",
        ];
        assert_eq!(
            shell_quoted(paths),
            r#"/Users/me/notes.txt '/Users/me/My Files/it'\''s here.md' '/tmp/$HOME;rm'"#,
            "a plain path as it is, one with blanks, quotes or what the shell expands quoted"
        );
    }

    #[test]
    fn windows_paths_are_quoted_as_its_shells_read_them() {
        for (path, quoted) in [
            (r"C:\Users\me\notes.txt", r"C:\Users\me\notes.txt"),
            (
                r"C:\Users\me\it's my shot.png",
                r#""C:\Users\me\it's my shot.png""#,
            ),
            (r"C:\R&D\a.txt", r#""C:\R&D\a.txt""#),
            (r#"a" & b"#, r#""a"" & b""#),
        ] {
            assert_eq!(windows_quoted(path), quoted, "{path} is one argument");
        }
    }

    #[test]
    fn backgrounds_side_by_side_in_one_colour_are_joined() {
        let on = |r| Style {
            bg: Some(RgbColor { r, g: 0, b: 0 }),
            ..PLAIN
        };
        let row = row(&[
            ("use", 3, on(1)),
            (" crate", 6, on(1)),
            ("::", 2, PLAIN),
            ("x", 1, on(1)),
            ("y", 1, on(2)),
        ]);
        let joined: Vec<_> = (backgrounds(&row).into_iter())
            .map(|(columns, color)| (columns, color.r))
            .collect();
        assert_eq!(
            joined,
            [(0..9, 1), (11..12, 1), (12..13, 2)],
            "one quad across runs of one colour, so no seam shows, but not across a gap"
        );
    }
}

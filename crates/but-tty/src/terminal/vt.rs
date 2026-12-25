//! The emulator: libghostty-vt's terminal, with the encoders that turn keys, the mouse and
//! pastes into what the shell reads, and the frames drawn from it.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;
use std::sync::{Arc, Once};
use std::time::{Duration, Instant};

use libghostty_vt::color::Rgb as RgbColor;
use libghostty_vt::effect::{
    ClipboardWriteError, ProgramStatus, ProgramStatusState, ProgressReport, ProgressState,
};
use libghostty_vt::error::Error;
use libghostty_vt::fmt::{Format, Formatter};
use libghostty_vt::focus;
use libghostty_vt::key::{self, Key, Mods};
use libghostty_vt::kitty::graphics::{self, ImageFormat, RustPngDecoder};
use libghostty_vt::mode::Mode;
use libghostty_vt::mouse;
use libghostty_vt::point::{Coordinate as PointCoordinate, Point as GridPoint};
use libghostty_vt::render::{
    CellIterator, CursorVisualStyle, Dirty, ImageIterator, ImageLayer, ImageProtocol, RowId,
    RowIterator, Snapshot,
};
use libghostty_vt::report::{ColorScheme, SizeReportSize};
use libghostty_vt::screen::{CellWide, Screen};
use libghostty_vt::selection::gesture::{self, Gesture};
use libghostty_vt::style::Underline;
use libghostty_vt::terminal::ScrollViewport;
use libghostty_vt::{RenderState, paste};

use super::{Colors, Size};

/// How a run of cells draws; its background only where it isn't the default.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Style {
    pub fg: RgbColor,
    pub bg: Option<RgbColor>,
    pub bold: bool,
    pub underline: Underline,
    pub strikethrough: bool,
    pub faint: bool,
}

/// A row's text, in runs of cells that draw alike.
#[derive(Clone, Default)]
pub struct Row {
    pub text: String,
    pub runs: Vec<Run>,
}

/// Cells side by side that draw alike. A wide character is a run of its own, so each of a
/// run's characters takes one column but for that one.
#[derive(Debug, Clone, PartialEq)]
pub struct Run {
    /// The bytes of the row's text it covers.
    pub text: Range<usize>,
    /// The column it starts at, and those it takes.
    pub columns: Range<u16>,
    /// Whether this run is a single double-width character.
    pub wide: bool,
    pub style: Style,
    /// What its cells link to, as the program running set it (OSC 8).
    pub link: Option<Arc<str>>,
}

/// The cursor's cell, by column and row, with the text under it and the shape the program
/// last set (DECSCUSR), as nvim's bar in insert mode.
#[derive(Clone)]
pub struct Cursor {
    pub x: u16,
    pub y: u16,
    /// Columns occupied by the character, starting at its leading cell.
    pub width: u16,
    pub text: String,
    pub style: CursorVisualStyle,
}

/// What a frame draws. A row that didn't change is the one the frame before drew.
#[derive(Clone, Default)]
pub struct Frame {
    pub rows: Vec<Arc<Row>>,
    pub cursor: Option<Cursor>,
    /// The insertion cell in the viewport, even when a program hides the cursor.
    pub cursor_position: Option<(u16, u16)>,
    pub background: RgbColor,
    pub foreground: RgbColor,
    pub cursor_color: RgbColor,
    /// The images in view. Each layer's, in the order they're listed, are drawn bottom first.
    pub images: Vec<Placement>,
}

impl Frame {
    /// Extend the background if the preedit would leave half a character showing.
    pub fn preedit_columns(&self, columns: u16) -> u16 {
        let Some((x, y)) = self.cursor_position else {
            return columns;
        };
        let end = x.saturating_add(columns);
        let splits_wide = self.rows.get(usize::from(y)).is_some_and(|row| {
            row.runs
                .iter()
                .any(|run| run.wide && run.columns.start < end && end < run.columns.end)
        });
        columns.saturating_add(u16::from(splits_wide))
    }
}

/// An image a program sent with the kitty graphics protocol, as pi shows a picture it read.
#[derive(Debug)]
pub struct Image {
    /// Changes whenever its pixels do and is never reused, so it can key a texture.
    pub generation: u64,
    pub width: u32,
    pub height: u32,
    /// Four bytes a pixel, row by row from the top left.
    pub rgba: Vec<u8>,
}

/// Where a frame shows an image, or a part of it, in cells, so a frame drawn before a resize
/// still places it on the cells drawn.
#[derive(Debug, Clone)]
pub struct Placement {
    pub image: Arc<Image>,
    /// Its top left, in cells from the top left of the viewport, partway into a cell where the
    /// program offset it. An image partly scrolled out of view starts above it, at a negative y.
    pub x: f32,
    pub y: f32,
    /// The cells it's drawn over, and parts of cells.
    pub width: f32,
    pub height: f32,
    /// The part of the image shown, in the image's pixels.
    pub source_x: u32,
    pub source_y: u32,
    pub source_width: u32,
    pub source_height: u32,
    pub layer: ImageLayer,
}

/// What the program running says it's doing, by OSC 7501 or a progress report (OSC 9;4).
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Status {
    #[default]
    Idle,
    Working,
    /// It can't go on until the user acts, for the reason given, if it gave one.
    Blocked(String),
    /// It finished, for the user to look at.
    Done,
    /// It stopped, for the reason given, if it gave one.
    Failed(String),
}

impl Status {
    /// The most urgent of `statuses`, for where one has to stand for several: the first of
    /// those alike.
    pub fn most_urgent<'a>(statuses: impl IntoIterator<Item = &'a Status>) -> Option<&'a Status> {
        (statuses.into_iter()).reduce(|most, status| match status.urgency() > most.urgency() {
            true => status,
            false => most,
        })
    }

    /// What's waiting on the user first, then what went wrong, then what's under way. What's
    /// finished comes after that, as it lasts until it's looked at, so it still shows once the
    /// rest ends.
    fn urgency(&self) -> u8 {
        match self {
            Status::Idle => 0,
            Status::Done => 1,
            Status::Working => 2,
            Status::Failed(_) => 3,
            Status::Blocked(_) => 4,
        }
    }

    /// The root record of a report; records beneath it are parts of the work.
    fn reported(report: ProgramStatus<'_>) -> Option<Self> {
        if !report.id().is_empty() {
            return None;
        }
        let message = || String::from_utf8_lossy(report.message()).into_owned();
        match report.state().ok()? {
            ProgramStatusState::Idle | ProgramStatusState::Clear => Some(Self::Idle),
            ProgramStatusState::Working => Some(Self::Working),
            ProgramStatusState::Blocked => Some(Self::Blocked(message())),
            ProgramStatusState::Done => Some(Self::Done),
            ProgramStatusState::Error => Some(Self::Failed(message())),
            _ => None,
        }
    }

    /// What a progress report (OSC 9;4) says, as pi and Claude Code send it for a turn, keeping
    /// what the work under way ends in once the progress is removed: done, or failed if it
    /// reported an error, as it goes on after one. It has no word for blocked.
    fn progressed(report: ProgressReport<'_>, ending: &mut Self) -> Option<Self> {
        match report.state().ok()? {
            ProgressState::Remove => Some(std::mem::take(ending)),
            ProgressState::Set | ProgressState::Indeterminate => {
                if *ending == Self::Idle {
                    *ending = Self::Done;
                }
                Some(Self::Working)
            }
            ProgressState::Error => {
                *ending = Self::Failed(String::new());
                Some(Self::Working)
            }
            _ => None,
        }
    }
}

/// The character a program prints where an image placed with Unicode placeholders shows, with
/// marks after it saying which image and which part of it.
const KITTY_PLACEHOLDER: char = '\u{10EEEE}';

/// How long a program may hold the screen on the frame it began updating from before it's
/// drawn as it is, as one that crashed or forgot never ends the hold. Ghostty's too.
const HOLD_TIMEOUT: Duration = Duration::from_secs(1);

/// The emulator and what it's read and written with.
pub(crate) struct Vt {
    term: libghostty_vt::Terminal<'static, 'static>,
    drawer: Rc<RefCell<Drawer>>,
    /// The frame shown while the program updates the screen in one go (synchronized output,
    /// 2026), as nvim redraws, so a half-drawn screen never shows.
    hold: Rc<Cell<Option<Hold>>>,
    /// Whether a hold takes the frame it began from: only while the terminal is on screen, as
    /// one out of sight draws nothing to keep.
    capturing: Rc<Cell<bool>>,
    keys: key::Encoder<'static>,
    key: key::Event<'static>,
    mouse: mouse::Encoder<'static>,
    pointer: mouse::Event<'static>,
    selecting: Gesture<'static>,
    press: gesture::PressEvent<'static>,
    drag: gesture::DragEvent<'static>,
    release: gesture::ReleaseEvent<'static>,
    tick: gesture::AutoscrollTickEvent<'static>,
    /// When the gesture was last told a press was, by clicks rather than the clock.
    pressed: Duration,
    /// What the emulator answers the shell's queries with, to send it.
    replies: Rc<Cell<Vec<u8>>>,
    retitled: Rc<Cell<bool>>,
    reported: Rc<Cell<Option<Status>>>,
    /// Whether the program running reports its status by OSC 7501, which then speaks over its
    /// progress reports, as one may send both.
    reports_status: Rc<Cell<bool>>,
    /// What the work the program running reported progress on ends in once the progress is
    /// removed: idle if none is under way.
    progress_ending: Rc<Cell<Status>>,
    /// The text the program running last copied (OSC 52), for the clipboard.
    copied: Rc<Cell<Option<String>>>,
    /// Whether the default background reads as light or dark, once the colours are set, for
    /// programs that ask (996) or want to be told when it changes (2031).
    scheme: Rc<Cell<Option<ColorScheme>>>,
    size: Size,
}

impl Vt {
    pub(crate) fn new(size: Size) -> libghostty_vt::error::Result<Self> {
        use libghostty_vt::effect::{
            ConformanceLevel, DeviceAttributeFeature, DeviceAttributes, DeviceType,
            PrimaryDeviceAttributes, SecondaryDeviceAttributes, TertiaryDeviceAttributes,
        };
        install_png_decoder();
        let mut term = libghostty_vt::Terminal::new(size.cols, size.rows)?;
        // Images take their size from the cells' pixels.
        term.resize(
            size.cols,
            size.rows,
            size.cell_width.into(),
            size.cell_height.into(),
        )?;
        // Ghostty's default `scrollback-limit`.
        term.set_scrollback_max_bytes(Some(10_000_000))?;
        // Ghostty's default `image-storage-limit`. Kitty graphics are off until it's set.
        term.set_kitty_image_storage_limit(320_000_000)?;
        let replies = Rc::new(Cell::new(Vec::new()));
        let retitled = Rc::new(Cell::new(false));
        let reported = Rc::new(Cell::new(None));
        let reports_status = Rc::new(Cell::new(false));
        let progress_ending = Rc::new(Cell::new(Status::Idle));
        let copied = Rc::new(Cell::new(None));
        let scheme = Rc::new(Cell::new(None));
        let (sent, titled) = (replies.clone(), retitled.clone());
        let (copy, told) = (copied.clone(), scheme.clone());
        let (heard, spoke) = (reported.clone(), reports_status.clone());
        let (progressed, by_status, ends) = (
            reported.clone(),
            reports_status.clone(),
            progress_ending.clone(),
        );
        let drawer = Rc::new(RefCell::new(Drawer {
            state: RenderState::new()?,
            rows: RowIterator::new()?,
            cells: CellIterator::new()?,
            chosen: Colors::default(),
            drawn: HashMap::new(),
            images: ImageIterator::new()?,
            images_drawn: None,
            last: Arc::default(),
            redraw_all: true,
        }));
        let hold = Rc::new(Cell::new(None));
        let capturing = Rc::new(Cell::new(true));
        let (capture, held, shown) = (drawer.clone(), hold.clone(), capturing.clone());
        // Called as a hold begins, before anything the program wrote after, so the frame taken
        // is the one it means to leave up. It runs inside libghostty, where a panic aborts.
        term.on_render_hold(move |term, holds| {
            let frame = (holds && shown.get())
                .then(|| capture.try_borrow_mut().ok()?.frame(term).ok())
                .flatten();
            held.set(frame.map(|frame| Hold {
                frame,
                since: Instant::now(),
            }));
        })?
        .on_pty_write(move |_, bytes| {
            let mut all = sent.take();
            all.extend_from_slice(bytes);
            sent.set(all);
        })?
        .on_title_changed(move |_| titled.set(true))?
        // Its text, wherever the program says to copy to, as macOS has the one clipboard. Programs
        // may only write it: one that asks to read it (OSC 52 ?) isn't answered.
        .on_clipboard_write(move |_, write| {
            let text = (write.contents())
                .find(|content| content.mime.starts_with(b"text/plain"))
                .map(|content| String::from_utf8_lossy(content.data).into_owned());
            match text {
                Some(text) => {
                    copy.set(Some(text));
                    write.reply(Ok(()), false);
                }
                None => write.reply(Err(ClipboardWriteError::Unsupported), false),
            }
        })?
        .on_color_scheme(move |_| told.get())?
        // Set, it has the terminal tell programs that ask that it listens.
        .on_program_status(move |_, report| {
            if let Some(status) = Status::reported(report) {
                heard.set(Some(status));
                spoke.set(true);
            }
        })?
        .on_progress_report(move |_, report| {
            if by_status.get() {
                return;
            }
            let mut ending = ends.take();
            if let Some(status) = Status::progressed(report, &mut ending) {
                progressed.set(Some(status));
            }
            ends.set(ending);
        })?
        // Asked for the cells' size in pixels (CSI 16 t), as pi does to size the images it shows
        // in cells, and for the rest of the size (14 and 18). Unanswered, pi guesses 9x18, and
        // its images are stretched to cells of another shape.
        .on_size(|term| {
            let (cell_width, cell_height) = cell_pixels(term).ok()?;
            Some(SizeReportSize {
                rows: term.rows().ok()?,
                columns: term.cols().ok()?,
                cell_width,
                cell_height,
            })
        })?
        // Shells and editors wait on the answer to which terminal this is.
        .on_device_attributes(|_| {
            Some(DeviceAttributes {
                primary: PrimaryDeviceAttributes::new(
                    ConformanceLevel::VT220,
                    &[DeviceAttributeFeature::ANSI_COLOR],
                ),
                secondary: SecondaryDeviceAttributes {
                    device_type: DeviceType::VT220,
                    firmware_version: 0,
                    rom_cartridge: 0,
                },
                tertiary: TertiaryDeviceAttributes { unit_id: 0 },
            })
        })?;
        let mut mouse = mouse::Encoder::new()?;
        mouse
            .set_track_last_cell(true)
            .set_size(encoder_size(size))?;
        Ok(Self {
            term,
            drawer,
            hold,
            capturing,
            keys: key::Encoder::new()?,
            key: key::Event::new()?,
            mouse,
            pointer: mouse::Event::new()?,
            selecting: Gesture::new()?,
            press: gesture::PressEvent::new()?,
            drag: gesture::DragEvent::new()?,
            release: gesture::ReleaseEvent::new()?,
            tick: gesture::AutoscrollTickEvent::new()?,
            pressed: Duration::ZERO,
            replies,
            retitled,
            reported,
            reports_status,
            progress_ending,
            copied,
            scheme,
            size,
        })
    }

    pub(crate) fn key(
        &mut self,
        key: Key,
        mods: Mods,
        text: Option<String>,
        unshifted: Option<char>,
    ) -> Vec<u8> {
        self.keys.set_options_from_terminal(&self.term);
        let event = &mut self.key;
        event
            .set_action(key::Action::Press)
            .set_key(key)
            .set_mods(mods)
            .set_consumed_mods(mods_spent_on_text(mods))
            .set_utf8(text)
            .set_unshifted_codepoint(unshifted.unwrap_or('\0'));
        let mut bytes = Vec::new();
        self.keys.encode_to_vec(&self.key, &mut bytes).ok();
        bytes
    }

    /// Takes what the program wrote, and the mouse tracking it may have asked for with it.
    /// Taking that clears which cell motion was last told of, so it's taken here rather than
    /// with each motion.
    // ponytail: a program that writes as it's told of motion is told of each move within a cell;
    // take the tracking per event once Ghostty's setopt_from_terminal keeps the cell, as setopt
    // does, when nothing changed.
    pub(crate) fn write(&mut self, bytes: &[u8]) {
        self.term.vt_write(bytes);
        self.mouse.set_options_from_terminal(&self.term);
    }

    pub(crate) fn size(&self) -> Size {
        self.size
    }

    /// The title the shell set, lossily as text.
    pub(crate) fn title(&self) -> String {
        String::from_utf8_lossy(self.term.title().unwrap_or_default()).into_owned()
    }

    /// The title, if the shell set one since this was last asked.
    pub(crate) fn retitled(&mut self) -> Option<String> {
        self.retitled.take().then(|| self.title())
    }

    /// What the program running last reported, if it did since this was last asked.
    pub(crate) fn reported(&mut self) -> Option<Status> {
        self.reported.take()
    }

    /// The program that reported has gone, so the next is heard by whichever way it reports.
    pub(crate) fn reporter_gone(&self) {
        self.reports_status.set(false);
        self.progress_ending.set(Status::Idle);
    }

    /// The text the program running copied, if it did since this was last asked.
    pub(crate) fn copied(&mut self) -> Option<String> {
        self.copied.take()
    }

    /// The terminal gaining or losing the keys, as told to a program that asked (1004), as
    /// nvim does to reload files changed meanwhile.
    pub(crate) fn focus(&self, focused: bool) -> Vec<u8> {
        if !self.term.mode(Mode::FOCUS_EVENT).unwrap_or(false) {
            return Vec::new();
        }
        let event = match focused {
            true => focus::Event::Gained,
            false => focus::Event::Lost,
        };
        let mut bytes = [0; 8];
        let written = event.encode(&mut bytes).unwrap_or(0);
        bytes[..written].to_vec()
    }

    /// What the emulator answered the shell's queries with since this was last asked.
    pub(crate) fn take_replies(&mut self) -> Vec<u8> {
        self.replies.take()
    }

    /// Typing shows the bottom, and drops the selection.
    pub(crate) fn typed(&mut self) {
        self.term.scroll_viewport(ScrollViewport::Bottom);
        self.term.set_selection(None).ok();
    }

    pub(crate) fn tracks_mouse(&self) -> bool {
        self.term.is_mouse_tracking().unwrap_or(false)
    }

    /// The defaults `colors` sets, with `background` and `foreground` where it sets none.
    /// Returns, for a program that asked to be told (2031), that the background now reads as
    /// light or dark, if it changed.
    pub(crate) fn set_colors(
        &mut self,
        colors: &Colors,
        background: RgbColor,
        foreground: RgbColor,
    ) -> Vec<u8> {
        let background = colors.background.unwrap_or(background);
        let scheme = scheme_of(background);
        let rescheme = self.scheme.replace(Some(scheme)) != Some(scheme);
        let term = &mut self.term;
        term.set_default_bg_color(Some(background)).ok();
        term.set_default_fg_color(Some(colors.foreground.unwrap_or(foreground)))
            .ok();
        term.set_default_cursor_color(colors.cursor).ok();
        term.set_default_color_palette(None).ok();
        if let Ok(mut palette) = term.default_color_palette() {
            for &(index, color) in &colors.palette {
                if let Some(entry) = palette.0.get_mut(usize::from(index)) {
                    *entry = color;
                }
            }
            term.set_default_color_palette(Some(palette)).ok();
        }
        if !(rescheme && term.mode(Mode::COLOR_SCHEME_REPORT).unwrap_or(false)) {
            return Vec::new();
        }
        let mut bytes = [0; 16];
        let written = scheme.encode(&mut bytes).unwrap_or(0);
        bytes[..written].to_vec()
    }

    /// Sizes the emulator and, so motion is told of once a cell, the mouse encoder only when
    /// the size changes. Returns the new size as reported to a program that asked to be told
    /// in-band (2048), as nvim does, which then redraws only once it's told.
    pub(crate) fn resize(&mut self, size: Size) -> Vec<u8> {
        self.size = size;
        let cell = (u32::from(size.cell_width), u32::from(size.cell_height));
        (self.term)
            .resize(size.cols, size.rows, cell.0, cell.1)
            .ok();
        self.mouse.set_size(encoder_size(size)).ok();
        self.take_replies()
    }

    /// `button` going `action` over `at` on the grid, for a program tracking the mouse; nothing
    /// for what it doesn't track, or motion within the cell it was last told of.
    pub(crate) fn mouse(
        &mut self,
        action: mouse::Action,
        button: Option<mouse::Button>,
        at: mouse::Position,
        mods: Mods,
    ) -> Vec<u8> {
        (self.mouse).set_any_button_pressed(action != mouse::Action::Release && button.is_some());
        (self.pointer)
            .set_action(action)
            .set_button(button)
            .set_mods(mods)
            .set_position(at);
        let mut bytes = Vec::new();
        self.mouse.encode_to_vec(&self.pointer, &mut bytes).ok();
        bytes
    }

    /// The wheel turned `lines` up, or down if negative, over `at` on the grid, for a program
    /// tracking the mouse.
    fn wheel(&mut self, lines: f32, at: mouse::Position, mods: Mods) -> Vec<u8> {
        let button = if lines > 0. {
            mouse::Button::Four
        } else {
            mouse::Button::Five
        };
        (0..lines.abs() as usize)
            .flat_map(|_| self.mouse(mouse::Action::Press, Some(button), at, mods))
            .collect()
    }

    /// The wheel turned `lines` up, or down if negative, over `at` on the surface: told to a
    /// program tracking the mouse, sent as arrows to an alternate screen that asks for them,
    /// or else scrolling back through what scrolled off.
    pub(crate) fn scroll(&mut self, lines: f32, at: mouse::Position, mods: Mods) -> Vec<u8> {
        if self.tracks_mouse() {
            return self.wheel(lines, at, mods);
        }
        if let Some(arrows) = self.alternate_scroll(lines) {
            return arrows;
        }
        (self.term).scroll_viewport(ScrollViewport::Delta(-(lines as isize)));
        Vec::new()
    }

    /// The arrows the wheel turning `lines` up, or down if negative, sends a program on the
    /// alternate screen that asks for them (1007), as less and man do, or none.
    fn alternate_scroll(&mut self, lines: f32) -> Option<Vec<u8>> {
        let alternate = matches!(self.term.active_screen(), Ok(Screen::Alternate));
        if !(alternate && self.term.mode(Mode::ALT_SCROLL).unwrap_or(false)) {
            return None;
        }
        let arrow = if lines > 0. {
            Key::ArrowUp
        } else {
            Key::ArrowDown
        };
        let arrows = (0..lines.abs() as usize)
            .flat_map(|_| self.key(arrow, Mods::empty(), None, None))
            .collect();
        Some(arrows)
    }

    /// A left press over `at` on the surface, `repeated` when the platform counts it the next
    /// click in a row. Those are given the gesture at the time of the click before and others
    /// a gap later, so double and triple clicks keep to the system's speed, as Ghostty's do.
    pub(crate) fn select_press(
        &mut self,
        at: mouse::Position,
        repeated: bool,
    ) -> libghostty_vt::error::Result<()> {
        const REPEAT: Duration = Duration::from_secs(1);
        if !repeated {
            self.pressed += 2 * REPEAT;
        }
        (self.press)
            .set_position(f64::from(at.x), f64::from(at.y))?
            .set_time(self.pressed)?
            .set_repeat_interval(REPEAT)?;
        let cell = self
            .term
            .grid_ref(GridPoint::Viewport(viewport(at, self.size)))?;
        let selection = self.press.apply(&mut self.selecting, &self.term, cell)?;
        self.term.set_selection(selection.as_ref())?;
        Ok(())
    }

    /// The press dragged to `at` on the surface; a block between it and where it began if
    /// `rectangle`.
    pub(crate) fn select_drag(
        &mut self,
        at: mouse::Position,
        rectangle: bool,
    ) -> libghostty_vt::error::Result<()> {
        (self.drag)
            .set_position(f64::from(at.x), f64::from(at.y))?
            .set_rectangle(rectangle)?;
        let cell = self
            .term
            .grid_ref(GridPoint::Viewport(viewport(at, self.size)))?;
        let selection =
            self.drag
                .apply(&mut self.selecting, &self.term, cell, geometry(self.size))?;
        self.term.set_selection(selection.as_ref())?;
        Ok(())
    }

    pub(crate) fn select_release(
        &mut self,
        at: mouse::Position,
    ) -> libghostty_vt::error::Result<()> {
        let cell = self
            .term
            .grid_ref(GridPoint::Viewport(viewport(at, self.size)))?;
        (self.release).apply(&mut self.selecting, &self.term, Some(cell))
    }

    /// What's selected, as Ghostty copies it: lines the terminal wrapped joined again, and
    /// without the blanks trailing each.
    pub(crate) fn selected(&self) -> Option<String> {
        let mut formatter = Formatter::new_selection(&self.term).ok()??;
        formatter
            .set_format(Format::Plain)
            .and_then(|f| f.set_unwrap(true))
            .and_then(|f| f.set_trim(true))
            .ok()?;
        let text = formatter.format_alloc(None).ok()?;
        Some(String::from_utf8_lossy(&text).into_owned())
    }

    /// All it shows, the scrollback and the screen, as plain text: lines the terminal wrapped
    /// joined again, and without the blanks trailing each. An alternate screen, as a full-screen
    /// program draws, comes without the one behind it.
    pub(crate) fn text(&self) -> libghostty_vt::error::Result<String> {
        let mut formatter = Formatter::new(&self.term)?;
        formatter
            .set_format(Format::Plain)?
            .set_unwrap(true)?
            .set_trim(true)?;
        let text = formatter.format_alloc(None)?;
        Ok(String::from_utf8_lossy(&text).into_owned())
    }

    pub(crate) fn select_all(&mut self) {
        if let Ok(Some(all)) = self.term.select_all() {
            self.term.set_selection(Some(&all)).ok();
        }
    }

    /// Whether the selection's drag went past the top or bottom, for the viewport to follow.
    #[cfg(test)]
    pub(crate) fn autoscrolling(&self) -> bool {
        (self.selecting.autoscroll(&self.term)).is_ok_and(|to| to != gesture::Autoscroll::None)
    }

    /// Scrolls a row the way the drag went past, and takes the selection on to `at` on the
    /// surface. A press the scrolling lost leaves the selection as it was.
    pub(crate) fn select_autoscroll(
        &mut self,
        at: mouse::Position,
        rectangle: bool,
    ) -> libghostty_vt::error::Result<()> {
        (self.tick)
            .set_position(f64::from(at.x), f64::from(at.y))?
            .set_rectangle(rectangle)?;
        let cell = viewport(at, self.size);
        let selection =
            (self.tick).apply(&mut self.selecting, &self.term, cell, geometry(self.size))?;
        if let Some(selection) = selection {
            self.term.set_selection(Some(&selection))?;
        }
        Ok(())
    }

    pub(crate) fn paste(&self, text: &str) -> Vec<u8> {
        let bracketed = self.term.mode(Mode::BRACKETED_PASTE).unwrap_or(false);
        // Text copied on Windows ends its lines in CRLF, which would encode as two returns.
        let mut data = text.replace("\r\n", "\n").into_bytes();
        let mut bytes = vec![0; data.len() + 12];
        let written = paste::encode(&mut data, bracketed, &mut bytes).unwrap_or(0);
        bytes.truncate(written);
        bytes
    }

    /// The screen with its scrollback, modes and title, as what builds the same in a fresh one.
    /// An alternate screen comes without the one behind it.
    #[cfg(unix)]
    pub(crate) fn screen(&self) -> libghostty_vt::error::Result<Vec<u8>> {
        use libghostty_vt::fmt::Extras;

        let mut formatter = Formatter::new(&self.term)?;
        formatter
            .set_format(Format::Vt)?
            .set_trim(false)?
            .set_extras(
                Extras::MODES
                    | Extras::SCROLLING_REGION
                    | Extras::PWD
                    | Extras::KEYBOARD
                    | Extras::CURSOR
                    | Extras::STYLE
                    | Extras::HYPERLINK
                    | Extras::PROTECTION
                    | Extras::KITTY_KEYBOARD
                    | Extras::CHARSETS,
            )?;
        let title = self.term.title().unwrap_or_default();
        let mut screen = b"\x1b]2;".to_vec();
        screen.extend_from_slice(title);
        screen.extend_from_slice(b"\x1b\\");
        screen.extend_from_slice(&formatter.format_alloc(None)?);
        Ok(screen)
    }

    /// What to draw, with what's selected in `chosen`'s selection colours, or the default
    /// colours swapped where it sets none, as Ghostty does. While the program holds the screen,
    /// the frame it began updating from, until it's done or the hold times out.
    /// The frame before, the same one, when nothing changed.
    pub(crate) fn frame(&mut self, chosen: &Colors) -> libghostty_vt::error::Result<Arc<Frame>> {
        self.end_timed_out_hold();
        let hold = self.hold.take();
        if let Some(frame) = hold.as_ref().map(|hold| hold.frame.clone()) {
            self.hold.set(hold);
            return Ok(frame);
        }
        let mut drawer = self.drawer.borrow_mut();
        if drawer.chosen != *chosen {
            drawer.chosen = chosen.clone();
            // libghostty doesn't know these colours, so every row is drawn in them again.
            drawer.redraw_all = true;
        }
        drawer.frame(&self.term)
    }

    /// Ends the program's hold on the screen if it timed out, drawn or not, and returns whether
    /// it did.
    pub(crate) fn end_timed_out_hold(&mut self) -> bool {
        let hold = self.hold.take();
        if hold
            .as_ref()
            .is_some_and(|hold| hold.since.elapsed() < HOLD_TIMEOUT)
        {
            self.hold.set(hold);
            return false;
        }
        // Setting the mode doesn't call back, so the hold is over here.
        hold.is_some() && self.term.set_mode(Mode::SYNC_OUTPUT, false).is_ok()
    }

    /// When the program's hold on the screen times out, if it holds it.
    pub(crate) fn hold_deadline(&self) -> Option<Instant> {
        let hold = self.hold.take();
        let deadline = hold.as_ref().map(|hold| hold.since + HOLD_TIMEOUT);
        self.hold.set(hold);
        deadline
    }

    /// Whether the terminal is on screen, for holds to take the frame they began from.
    pub(crate) fn set_capturing(&self, shown: bool) {
        self.capturing.set(shown);
    }
}

/// What frames are drawn from, shared with the callback that takes one as a hold begins.
struct Drawer {
    state: RenderState<'static>,
    rows: RowIterator<'static>,
    cells: CellIterator<'static>,
    /// The selection colours frames draw in: those the last frame drawn was asked for.
    chosen: Colors,
    /// The rows the last frame drew, by id. libghostty marks those that changed since, so the
    /// rest are drawn as they were, as Ghostty's renderer does: a program rewriting a line
    /// many times a second draws that line, not the screen.
    drawn: HashMap<RowId, Arc<Row>>,
    images: ImageIterator<'static>,
    /// What the last frame's images were read at. Any of it changing means they're read again.
    images_drawn: Option<ImagesRead>,
    /// The last frame drawn, again while nothing changed.
    last: Arc<Frame>,
    /// Whether every row is to be drawn again, as libghostty can't tell.
    redraw_all: bool,
}

/// What a frame's images were read at.
#[derive(Clone, Copy, PartialEq)]
struct ImagesRead {
    /// The generation of the image list, which changes as images are placed or move.
    placements: u64,
    /// The generation of the images' storage, which changes as an image still being sent
    /// arrives, where the list's doesn't.
    storage: u64,
    /// The cells' size in pixels. Images are placed in cells from their size in pixels, and
    /// neither generation need change with it.
    cell: (u32, u32),
}

/// The frame a program's hold on the screen began from, and when.
struct Hold {
    frame: Arc<Frame>,
    since: Instant,
}

impl Drawer {
    /// The frame now, as [`Vt::frame`]. One that fails partway leaves rows marked drawn that
    /// it didn't keep, so the next draws them all.
    fn frame(
        &mut self,
        term: &libghostty_vt::Terminal<'static, '_>,
    ) -> libghostty_vt::error::Result<Arc<Frame>> {
        let frame = self.draw(term);
        match &frame {
            Ok(frame) => self.last = frame.clone(),
            Err(_) => self.redraw_all = true,
        }
        frame
    }

    fn draw(
        &mut self,
        term: &libghostty_vt::Terminal<'static, '_>,
    ) -> libghostty_vt::error::Result<Arc<Frame>> {
        let snapshot = self.state.update(term)?;
        let colors = snapshot.colors()?;
        let state = snapshot.cursor()?;
        // Both cells of a wide character draw from the leading column.
        let position = state
            .viewport
            .map(|c| (c.x.saturating_sub(u16::from(c.at_wide_tail)), c.y));
        let cursor = position.filter(|_| state.visible);
        let cursor_style = state.visual_style;
        let mut frame = Frame {
            cursor_position: position,
            background: colors.background,
            foreground: colors.foreground,
            cursor_color: colors.cursor.unwrap_or(colors.foreground),
            ..Frame::default()
        };
        let last = &self.last;
        // A program setting the default colours (OSC 10 and 11) marks no row, but a row is
        // drawn in them. The palette, the selection and the size mark every row.
        let recoloured = (frame.background, frame.foreground) != (last.background, last.foreground);
        let full =
            std::mem::take(&mut self.redraw_all) || recoloured || snapshot.dirty()? == Dirty::Full;
        // Nor does the cursor moving, or the program reshaping it.
        let cursor_changed = position != last.cursor_position
            || cursor.map(|_| cursor_style) != last.cursor.as_ref().map(|c| c.style);
        // Nor does an image being placed or moved.
        let images_now = ImagesRead {
            placements: snapshot.image_placements_generation()?,
            storage: term.kitty_graphics()?.map_or(Ok(0), |g| g.generation())?,
            cell: cell_pixels(term)?,
        };
        let images_changed = self.images_drawn != Some(images_now);
        if !full
            && !cursor_changed
            && !images_changed
            && frame.cursor_color == last.cursor_color
            && snapshot.dirty()? == Dirty::Clean
        {
            return Ok(self.last.clone());
        }
        frame.images = match images_changed {
            true => placements(
                &mut self.images,
                &snapshot,
                term,
                images_now.cell,
                &last.images,
            )?,
            false => last.images.clone(),
        };
        self.images_drawn = Some(images_now);
        let selected_bg = (self.chosen.selection_background).unwrap_or(colors.foreground);
        let selected_fg = (self.chosen.selection_foreground).unwrap_or(colors.background);
        let mut rows = self.rows.update(&snapshot)?;
        let mut cell_text = String::new();
        let mut uri = Vec::from([0; 256]);
        let mut drawn_now = HashMap::with_capacity(self.drawn.len());
        let mut y = 0;
        while let Some(row) = rows.next() {
            let id = row.id()?;
            // The cursor's row is drawn again for the text under it.
            let cursor_here = cursor.is_some_and(|(_, row)| row == y);
            let unchanged = !full && !cursor_here && !row.dirty()?;
            if let Some(drawn) = unchanged.then(|| self.drawn.get(&id)).flatten() {
                drawn_now.insert(id, drawn.clone());
                frame.rows.push(drawn.clone());
                y += 1;
                continue;
            }
            let mut drawn = Row::default();
            let selected = row.selection()?.map(|range| range.start_x..=range.end_x);
            // May say so of a row that has none, so each cell is asked again.
            let linking = row.raw_row()?.has_hyperlink()?;
            let mut cells = self.cells.update(row)?;
            let mut x = 0;
            while let Some(cell) = cells.next() {
                let at = x;
                x += 1;
                let raw = cell.raw_cell()?;
                let wide = match raw.wide()? {
                    CellWide::Narrow => false,
                    CellWide::Wide => true,
                    CellWide::SpacerTail | CellWide::SpacerHead => continue,
                };
                cell_text.clear();
                if cell.graphemes_len()? > 0 {
                    cell.graphemes_utf8(&mut cell_text)?;
                }
                // A kitty placeholder marks where an image shows, which is drawn from the
                // frame's images, not as text.
                if cell_text.is_empty() || cell_text.starts_with(KITTY_PLACEHOLDER) {
                    cell_text.clear();
                    cell_text.push(' ');
                }
                let attributes = cell.style()?;
                let mut fg = cell.fg_color()?.unwrap_or(colors.foreground);
                let mut bg = cell.bg_color()?.unwrap_or(colors.background);
                if attributes.inverse {
                    std::mem::swap(&mut fg, &mut bg);
                }
                if selected.as_ref().is_some_and(|range| range.contains(&at)) {
                    (fg, bg) = (selected_fg, selected_bg);
                }
                if attributes.invisible {
                    fg = bg;
                }
                let style = Style {
                    fg,
                    bg: (bg != colors.background).then_some(bg),
                    bold: attributes.bold,
                    underline: attributes.underline,
                    strikethrough: attributes.strikethrough,
                    faint: attributes.faint,
                };
                let width = if wide { 2 } else { 1 };
                if cursor == Some((at, y)) {
                    frame.cursor = Some(Cursor {
                        x: at,
                        y,
                        width,
                        text: cell_text.clone(),
                        style: cursor_style,
                    });
                }
                let link = match linking && raw.has_hyperlink()? {
                    true => {
                        let uri = link_uri(term, at, y, &mut uri)?;
                        // Cells of one link share what it links to with the run before.
                        match drawn.runs.last().and_then(|last| last.link.as_ref()) {
                            Some(last) if last.as_bytes() == uri => Some(last.clone()),
                            _ => (std::str::from_utf8(uri).ok())
                                .filter(|uri| !uri.is_empty())
                                .map(Arc::from),
                        }
                    }
                    false => None,
                };
                let start = drawn.text.len();
                drawn.text.push_str(&cell_text);
                let end = (drawn.text.len(), at + width);
                match drawn.runs.last_mut() {
                    Some(last)
                        if last.style == style && last.link == link && !wide && !last.wide =>
                    {
                        (last.text.end, last.columns.end) = end;
                    }
                    _ => drawn.runs.push(Run {
                        text: start..end.0,
                        columns: at..end.1,
                        wide,
                        style,
                        link,
                    }),
                }
            }
            row.set_dirty(false)?;
            let drawn = Arc::new(drawn);
            drawn_now.insert(id, drawn.clone());
            frame.rows.push(drawn);
            y += 1;
        }
        self.drawn = drawn_now;
        snapshot.set_dirty(Dirty::Clean)?;
        Ok(Arc::new(frame))
    }
}

/// The images `snapshot` has in view, in the order to draw them, placed on cells of `cell`
/// pixels, with the pixels of each read from `term` only when they changed since `before`.
fn placements(
    images: &mut ImageIterator<'static>,
    snapshot: &Snapshot<'static, '_>,
    term: &libghostty_vt::Terminal<'static, '_>,
    (cell_width, cell_height): (u32, u32),
    before: &[Placement],
) -> libghostty_vt::error::Result<Vec<Placement>> {
    // When Kitty graphics are disabled at build time there is nothing to draw.
    let Some(graphics) = term.kitty_graphics()? else {
        return Ok(Vec::new());
    };
    let (cell_width, cell_height) = (cell_width.max(1) as f32, cell_height.max(1) as f32);
    // By z-index, and as Ghostty orders those alike, by image id.
    let mut placements: Vec<((i32, u32), Placement)> = Vec::new();
    let mut iteration = images.update(snapshot)?;
    while let Some(placement) = iteration.next() {
        // Any other protocol a later libghostty adds has its own storage.
        if !matches!(placement.protocol(), Ok(ImageProtocol::Kitty)) {
            continue;
        }
        let (id, generation) = (placement.image_id()?, placement.image_generation()?);
        let kept = (before.iter())
            .chain(placements.iter().map(|(_, placement)| placement))
            .find(|shown| shown.image.generation == generation)
            .map(|shown| shown.image.clone());
        let image = match kept {
            Some(image) => image,
            // Still being sent, it shows once it's all there.
            None => match image(&graphics, id)? {
                Some(image) => Arc::new(image),
                None => continue,
            },
        };
        let offset_x = placement.cell_offset_x()? as f32 / cell_width;
        let offset_y = placement.cell_offset_y()? as f32 / cell_height;
        placements.push((
            (placement.z()?, id),
            Placement {
                image,
                x: placement.viewport_col()? as f32 + offset_x,
                y: placement.viewport_row()? as f32 + offset_y,
                width: placement.pixel_width()? as f32 / cell_width,
                height: placement.pixel_height()? as f32 / cell_height,
                source_x: placement.source_x()?,
                source_y: placement.source_y()?,
                source_width: placement.source_width()?,
                source_height: placement.source_height()?,
                layer: placement.layer()?,
            },
        ));
    }
    placements.sort_by_key(|(order, _)| *order);
    Ok(placements
        .into_iter()
        .map(|(_, placement)| placement)
        .collect())
}

/// The size of `term`'s cells in pixels, as it was last sized: what programs are told and what
/// images are sized in.
fn cell_pixels(
    term: &libghostty_vt::Terminal<'static, '_>,
) -> libghostty_vt::error::Result<(u32, u32)> {
    let (cols, rows) = (term.cols()?.max(1), term.rows()?.max(1));
    Ok((
        term.width_px()? / u32::from(cols),
        term.height_px()? / u32::from(rows),
    ))
}

/// The pixels of the image `id` in `graphics`, in RGBA, if they've all arrived.
fn image(
    graphics: &graphics::Graphics<'_>,
    id: u32,
) -> libghostty_vt::error::Result<Option<Image>> {
    let Some(image) = graphics.image(id) else {
        return Ok(None);
    };
    let Some(data) = image.data()? else {
        return Ok(None);
    };
    let (width, height) = (image.width()?, image.height()?);
    let rgba: Vec<u8> = match image.format()? {
        // PNGs are decoded to RGBA as they arrive.
        ImageFormat::Rgba | ImageFormat::Png => data.to_vec(),
        ImageFormat::Rgb => (data.as_chunks::<3>().0.iter())
            .flat_map(|&[r, g, b]| [r, g, b, 255])
            .collect(),
        ImageFormat::GrayAlpha => (data.as_chunks::<2>().0.iter())
            .flat_map(|&[gray, alpha]| [gray, gray, gray, alpha])
            .collect(),
        ImageFormat::Gray => data.iter().flat_map(|&g| [g, g, g, 255]).collect(),
        _ => return Ok(None),
    };
    if rgba.len() as u64 != u64::from(width) * u64::from(height) * 4 {
        return Ok(None);
    }
    Ok(Some(Image {
        generation: image.generation()?,
        width,
        height,
        rgba,
    }))
}

/// Has libghostty decode the PNGs programs send with kitty graphics, once for the process.
fn install_png_decoder() {
    static INSTALLED: Once = Once::new();
    INSTALLED.call_once(|| {
        // SAFETY: libghostty is reached only through a `Vt`, and this runs before the first is
        // made, while any other thread making one waits for it, so no thread is inside
        // libghostty.
        let installed = unsafe { graphics::set_png_decoder(Some(Box::new(RustPngDecoder::new()))) };
        if let Err(err) = installed {
            tracing::warn!("couldn't install the PNG decoder, so PNG images won't show: {err}");
        }
    });
}

/// What the cell at `x` and `y` on the viewport links to (OSC 8), empty if nothing, read into
/// `uri`, which grows to fit it.
fn link_uri<'uri>(
    term: &libghostty_vt::Terminal<'static, '_>,
    x: u16,
    y: u16,
    uri: &'uri mut Vec<u8>,
) -> libghostty_vt::error::Result<&'uri [u8]> {
    let at = PointCoordinate { x, y: u32::from(y) };
    let cell = term.grid_ref(GridPoint::Viewport(at))?;
    let len = match cell.hyperlink_uri(uri) {
        Err(Error::OutOfSpace { required }) => {
            uri.resize(required, 0);
            cell.hyperlink_uri(uri)?
        }
        len => len?,
    };
    Ok(&uri[..len])
}

/// Whether `background` reads as light or dark, by its perceived brightness, as Ghostty tells.
fn scheme_of(background: RgbColor) -> ColorScheme {
    let RgbColor { r, g, b } = background;
    let brightness = 0.299 * f32::from(r) + 0.587 * f32::from(g) + 0.114 * f32::from(b);
    match brightness > 127.5 {
        true => ColorScheme::Light,
        false => ColorScheme::Dark,
    }
}

/// The viewport cell under `at` on the surface, or the nearest one when it's outside.
fn viewport(at: mouse::Position, size: Size) -> PointCoordinate {
    let index = |at: f32, cell: u16, count: u16| {
        ((at / f32::from(cell.max(1))).max(0.) as u16).min(count.saturating_sub(1))
    };
    PointCoordinate {
        x: index(at.x, size.cell_width, size.cols),
        y: u32::from(index(at.y, size.cell_height, size.rows)),
    }
}

/// The surface the selection gesture measures drags and edges on.
fn geometry(size: Size) -> gesture::Geometry {
    gesture::Geometry {
        columns: u32::from(size.cols),
        cell_width: u32::from(size.cell_width.max(1)),
        padding_left: 0,
        screen_height: u32::from(size.rows) * u32::from(size.cell_height),
    }
}

fn mods_spent_on_text(mods: Mods) -> Mods {
    let layout_mods = if cfg!(target_os = "macos") {
        Mods::SHIFT | Mods::ALT
    } else {
        Mods::SHIFT
    };
    mods & layout_mods
}

fn encoder_size(size: Size) -> mouse::EncoderSize {
    let (cell_width, cell_height) = (u32::from(size.cell_width), u32::from(size.cell_height));
    mouse::EncoderSize {
        screen_width: u32::from(size.cols) * cell_width,
        screen_height: u32::from(size.rows) * cell_height,
        cell_width: cell_width.max(1),
        cell_height: cell_height.max(1),
        padding_top: 0,
        padding_bottom: 0,
        padding_right: 0,
        padding_left: 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIZE: Size = Size {
        cols: 80,
        rows: 24,
        cell_width: 8,
        cell_height: 16,
    };

    #[test]
    fn the_text_has_what_scrolled_off_the_screen() {
        let mut vt = Vt::new(SIZE).unwrap();
        for n in 1..=30 {
            vt.write(format!("line {n}\r\n").as_bytes());
        }
        let text = vt.text().unwrap();
        assert!(
            text.starts_with("line 1\n"),
            "the scrollback comes first: {text:?}"
        );
        assert!(
            text.trim_end().ends_with("line 30"),
            "and the screen's last line last: {text:?}"
        );
    }

    #[test]
    fn the_text_joins_a_line_the_terminal_wrapped() {
        let mut vt = Vt::new(SIZE).unwrap();
        let long = "x".repeat(100);
        vt.write(format!("{long}\r\n").as_bytes());
        assert_eq!(
            vt.text().unwrap().trim_end(),
            long,
            "a line wider than the screen is still one line"
        );
    }

    /// A 2×1 PNG: a red pixel, then a blue one.
    const RED_BLUE_PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAIAAAABCAYAAAD0In+KAAAADklEQVR4nGP4z8AAQv8BD/kD/YURmXYAAAAASUVORK5CYII=";

    #[test]
    fn a_png_sent_as_pi_sends_it_shows_over_the_cells_it_asked_for() {
        let mut vt = Vt::new(SIZE).unwrap();
        vt.write(b"before\r\n");
        vt.write(format!("\x1b_Ga=T,f=100,q=2,c=4,r=2;{RED_BLUE_PNG}\x1b\\").as_bytes());
        let frame = vt.frame(&Colors::default()).unwrap();
        let [placement] = frame.images.as_slice() else {
            panic!("one image shows: {:?}", frame.images);
        };
        assert_eq!(
            (placement.x, placement.y),
            (0., 1.),
            "at the cursor, on the line after the text"
        );
        assert_eq!(
            (placement.width, placement.height),
            (4., 2.),
            "stretched over the 4 columns and 2 rows asked for"
        );
        let image = &placement.image;
        assert_eq!(
            (image.width, image.height, image.rgba.as_slice()),
            (2, 1, [255, 0, 0, 255, 0, 0, 255, 255].as_slice()),
            "the PNG decoded to RGBA"
        );
        assert_eq!(
            placement.layer,
            ImageLayer::AboveText,
            "z 0, the default, draws over the text"
        );
    }

    #[test]
    fn an_image_at_its_own_size_takes_fewer_cells_as_they_grow() {
        let mut vt = Vt::new(SIZE).unwrap();
        vt.write(format!("\x1b_Ga=T,f=100,q=2;{RED_BLUE_PNG}\x1b\\").as_bytes());
        assert_eq!(
            vt.frame(&Colors::default()).unwrap().images[0].width,
            2. / 8.,
            "2 pixels wide, a quarter of an 8-pixel cell"
        );
        vt.resize(Size {
            cell_width: 16,
            cell_height: 32,
            ..SIZE
        });
        assert_eq!(
            vt.frame(&Colors::default()).unwrap().images[0].width,
            2. / 16.,
            "it keeps its pixels as the cells double, which changes nothing libghostty counts"
        );
    }

    #[test]
    fn an_image_deleted_no_longer_shows() {
        let mut vt = Vt::new(SIZE).unwrap();
        vt.write(format!("\x1b_Ga=T,f=100,q=2,c=4,r=2;{RED_BLUE_PNG}\x1b\\").as_bytes());
        assert_eq!(
            vt.frame(&Colors::default()).unwrap().images.len(),
            1,
            "shown before it's deleted"
        );
        vt.write(b"\x1b_Ga=d,d=A,q=2\x1b\\");
        assert!(
            vt.frame(&Colors::default()).unwrap().images.is_empty(),
            "pi deletes every image as it clears the screen"
        );
    }

    #[test]
    fn images_at_one_z_index_are_drawn_in_the_order_of_their_ids() {
        let mut vt = Vt::new(SIZE).unwrap();
        // Sent in neither the order of their ids nor its reverse.
        for id in [3, 7, 5] {
            let at = format!("\x1b[H\x1b_Ga=T,f=100,q=2,i={id},c=4,r=2;{RED_BLUE_PNG}\x1b\\");
            vt.write(at.as_bytes());
        }
        let frame = vt.frame(&Colors::default()).unwrap();
        let generations: Vec<_> = (frame.images.iter())
            .map(|placement| placement.image.generation)
            .collect();
        // Generations count up as images arrive.
        let mut sent = generations.clone();
        sent.sort();
        let [three, seven, five] = sent[..] else {
            panic!("all three show: {generations:?}");
        };
        assert_eq!(
            generations,
            [three, five, seven],
            "drawn by id, image 3 at the bottom, as in Ghostty"
        );
    }

    #[test]
    fn a_kitty_placeholder_is_not_drawn_as_text() {
        let mut vt = Vt::new(SIZE).unwrap();
        vt.write("a\u{10EEEE}\u{0305}\u{0305}b".as_bytes());
        assert_eq!(
            first_row(&mut vt),
            "a b",
            "the image it marks is drawn there instead"
        );
    }

    #[test]
    fn an_image_scrolls_with_the_text() {
        let mut vt = Vt::new(SIZE).unwrap();
        vt.write(format!("\x1b_Ga=T,f=100,q=2,c=4,r=2;{RED_BLUE_PNG}\x1b\\").as_bytes());
        assert_eq!(
            vt.frame(&Colors::default()).unwrap().images[0].y,
            0.,
            "on the top row before the text scrolls"
        );
        for _ in 0..30 {
            vt.write(b"\r\n");
        }
        let frame = vt.frame(&Colors::default()).unwrap();
        assert!(
            frame.images.is_empty(),
            "scrolled off the top, it's out of view: {:?}",
            frame.images
        );
    }

    #[test]
    fn a_program_asking_for_status_is_answered_before_what_it_asked_after() {
        let mut vt = Vt::new(SIZE).unwrap();
        vt.write(b"\x1b]7501;?\x07\x1b[c");
        let replies = String::from_utf8(vt.take_replies()).unwrap();
        assert!(
            replies.starts_with("\x1b]7501;?:states=") && replies.contains("\x1b[?"),
            "Claude Code takes the attributes as the end of the replies, so these come first: {replies:?}"
        );
    }

    #[test]
    fn reports_on_the_root_record_are_the_status() {
        let mut vt = Vt::new(SIZE).unwrap();
        vt.write(b"\x1b]7501;state=working:app=claude-code\x07");
        assert_eq!(vt.reported(), Some(Status::Working));
        assert_eq!(vt.reported(), None, "a report is told once");

        vt.write(b"\x1b]7501;state=done:id=build\x07\x1b]7501;state=clear:id=build\x07");
        assert_eq!(vt.reported(), None, "a part of the work isn't the status");

        vt.write(b"\x1b]7501;state=blocked:kind=permission:msg=QXBwbHk/\x07");
        assert_eq!(vt.reported(), Some(Status::Blocked("Apply?".into())));

        vt.write(b"\x1b]7501;state=error\x07");
        assert_eq!(vt.reported(), Some(Status::Failed(String::new())));

        vt.write(b"\x1b]7501;state=done\x07\x1bc");
        assert_eq!(vt.reported(), Some(Status::Idle), "a full reset forgets it");
    }

    #[test]
    fn progress_reports_are_the_status_too() {
        let mut vt = Vt::new(SIZE).unwrap();
        vt.write(b"\x1b]9;4;0\x07");
        assert_eq!(vt.reported(), Some(Status::Idle), "nothing was under way");

        vt.write(b"\x1b]9;4;3\x07");
        assert_eq!(vt.reported(), Some(Status::Working), "pi's, while it works");

        vt.write(b"\x1b]9;4;0;\x07");
        assert_eq!(
            vt.reported(),
            Some(Status::Done),
            "Claude Code's, at a turn's end"
        );

        vt.write(b"\x1b]9;4;0;\x07\x1b]9;4;3;\x07");
        assert_eq!(
            vt.reported(),
            Some(Status::Working),
            "and at the next one's start"
        );

        vt.write(b"\x1b]9;4;1;40\x07");
        assert_eq!(
            vt.reported(),
            Some(Status::Working),
            "and with how far it got"
        );

        vt.write(b"\x1b]9;4;2\x07\x1b]9;4;1;60\x07");
        assert_eq!(
            vt.reported(),
            Some(Status::Working),
            "an error, as it goes on"
        );

        vt.write(b"\x1b]9;4;0\x07");
        assert_eq!(
            vt.reported(),
            Some(Status::Failed(String::new())),
            "work with an error ends failed"
        );

        vt.write(b"\x1b]9;4;3\x07\x1b]9;4;0\x07");
        assert_eq!(
            vt.reported(),
            Some(Status::Done),
            "the error was the last work's"
        );
    }

    #[test]
    fn a_program_reporting_its_status_is_heard_over_its_progress() {
        let mut vt = Vt::new(SIZE).unwrap();
        vt.write(b"\x1b]9;4;3\x07\x1b]7501;state=blocked\x07\x1b]9;4;3\x07");
        assert_eq!(
            vt.reported(),
            Some(Status::Blocked(String::new())),
            "the progress it goes on reporting doesn't say it works"
        );

        vt.write(b"\x1b]7501;state=done\x07\x1b]9;4;0\x07");
        assert_eq!(
            vt.reported(),
            Some(Status::Done),
            "nor does its removal after say it's idle"
        );

        vt.reporter_gone();
        vt.write(b"\x1b]9;4;3\x07");
        assert_eq!(
            vt.reported(),
            Some(Status::Working),
            "the next program is heard by its progress"
        );
    }

    #[test]
    fn a_program_copying_puts_its_text_on_the_clipboard() {
        let mut vt = Vt::new(SIZE).unwrap();
        // "copied!" in base64, as nvim and tmux send it.
        vt.write(b"\x1b]52;c;Y29waWVkIQ==\x07");
        assert_eq!(
            vt.copied().as_deref(),
            Some("copied!"),
            "OSC 52 writes the clipboard"
        );
        assert_eq!(vt.copied(), None, "a copy is told once");
        vt.write(b"\x1b]52;p;cHJpbWFyeQ==\x07");
        assert_eq!(
            vt.copied().as_deref(),
            Some("primary"),
            "the primary selection is the clipboard too"
        );
    }

    #[test]
    fn a_program_asking_to_read_the_clipboard_is_not_answered() {
        let mut vt = Vt::new(SIZE).unwrap();
        vt.write(b"\x1b]52;c;?\x07");
        assert_eq!(
            (vt.take_replies(), vt.copied()),
            (Vec::new(), None),
            "what the user copied stays theirs"
        );
    }

    #[test]
    fn a_line_break_copied_on_windows_pastes_as_one() {
        let mut vt = Vt::new(SIZE).unwrap();
        assert_eq!(
            vt.paste("one\r\ntwo"),
            b"one\rtwo",
            "a shell runs a line once, with no empty one after it"
        );
        vt.write(b"\x1b[?2004h");
        assert_eq!(
            vt.paste("one\r\ntwo"),
            b"\x1b[200~one\ntwo\x1b[201~",
            "a program that asked for bracketed pastes gets a plain line break"
        );
    }

    #[test]
    fn focus_is_told_only_to_a_program_that_asks() {
        let mut vt = Vt::new(SIZE).unwrap();
        assert_eq!(
            vt.focus(false),
            b"",
            "unasked, a shell would read it as typed"
        );
        vt.write(b"\x1b[?1004h");
        assert_eq!(
            (vt.focus(false), vt.focus(true)),
            (b"\x1b[O".to_vec(), b"\x1b[I".to_vec()),
            "nvim asks (1004) and is told the terminal lost the keys, then has them again"
        );
    }

    const DARK: RgbColor = RgbColor {
        r: 0x29,
        g: 0x29,
        b: 0x29,
    };
    const LIGHT: RgbColor = RgbColor {
        r: 0xff,
        g: 0xff,
        b: 0xff,
    };

    #[test]
    fn a_program_asking_is_told_when_the_background_turns_light_or_dark() {
        let mut vt = Vt::new(SIZE).unwrap();
        assert_eq!(
            vt.set_colors(&Colors::default(), DARK, LIGHT),
            b"",
            "unasked, nothing is told"
        );
        vt.write(b"\x1b[?2031h");
        assert_eq!(
            vt.set_colors(&Colors::default(), LIGHT, DARK),
            b"\x1b[?997;2n",
            "asked (2031), a light background is told"
        );
        assert_eq!(
            vt.set_colors(&Colors::default(), LIGHT, DARK),
            b"",
            "and nothing more while it stays light"
        );
        let colors = Colors {
            background: Some(DARK),
            ..Colors::default()
        };
        assert_eq!(
            vt.set_colors(&colors, LIGHT, DARK),
            b"\x1b[?997;1n",
            "a theme's own dark background is told, over the app's light one"
        );
    }

    #[test]
    fn a_program_asking_whether_the_background_is_light_or_dark_is_told() {
        let mut vt = Vt::new(SIZE).unwrap();
        vt.set_colors(&Colors::default(), LIGHT, DARK);
        vt.write(b"\x1b[?996n");
        assert_eq!(
            vt.take_replies(),
            b"\x1b[?997;2n",
            "asked (996), it says light"
        );
    }

    #[test]
    fn a_program_asking_for_in_band_size_reports_is_told_each_resize() {
        let mut vt = Vt::new(SIZE).unwrap();
        let wider = Size { cols: 100, ..SIZE };
        assert_eq!(vt.resize(wider), b"", "unasked, the shell has SIGWINCH");
        vt.write(b"\x1b[?2048h");
        vt.take_replies();
        assert_eq!(
            String::from_utf8(vt.resize(SIZE)).unwrap(),
            "\x1b[48;24;80;384;640t",
            "nvim asks for 2048 and redraws only once it reads the new rows, columns and pixels"
        );
    }

    #[test]
    fn a_program_asking_for_the_cell_size_is_told_it() {
        let mut vt = Vt::new(SIZE).unwrap();
        vt.write(b"\x1b[16t");
        assert_eq!(
            String::from_utf8(vt.take_replies()).unwrap(),
            "\x1b[6;16;8t",
            "pi sizes images in cells by the cells' height and width in pixels"
        );
    }

    fn first_row(vt: &mut Vt) -> String {
        let frame = vt.frame(&Colors::default()).unwrap();
        frame.rows[0].text.trim_end().to_owned()
    }

    #[test]
    fn a_synchronized_update_shows_the_frame_from_before_until_it_is_done() {
        let mut vt = Vt::new(SIZE).unwrap();
        vt.write(b"before");
        vt.write(b"\x1b[?2026h\x1b[2J\x1b[Hhalf");
        assert_eq!(
            first_row(&mut vt),
            "before",
            "a redraw half done never shows"
        );
        vt.write(b" done\x1b[?2026l");
        assert_eq!(
            first_row(&mut vt),
            "half done",
            "it shows at once when done"
        );

        vt.write(b"\x1b[?2026h\x1b[2J\x1b[Hnext\x1b[?2026l\x1b[?2026h\x1b[2J\x1b[Hpart");
        assert_eq!(
            first_row(&mut vt),
            "next",
            "a redraw done between two frames shows, though the next began before them"
        );
        vt.resize(Size { cols: 100, ..SIZE });
        assert_eq!(
            (vt.hold_deadline(), first_row(&mut vt).as_str()),
            (None, "part"),
            "a resize ends the hold, so the screen shows as it is, as nvim redraws for it"
        );
    }

    #[test]
    fn out_of_sight_a_hold_keeps_no_frame() {
        let mut vt = Vt::new(SIZE).unwrap();
        vt.set_capturing(false);
        vt.write(b"before\x1b[?2026hafter");
        assert_eq!(
            (vt.hold_deadline(), first_row(&mut vt).as_str()),
            (None, "beforeafter"),
            "a terminal out of sight draws nothing, so there's no frame to keep"
        );
    }

    #[test]
    fn a_hold_never_ended_times_out() {
        let mut vt = Vt::new(SIZE).unwrap();
        vt.write(b"before\x1b[?2026hafter");
        assert!(vt.hold_deadline().is_some(), "the program holds the screen");
        let mut hold = vt.hold.take().unwrap();
        hold.since -= HOLD_TIMEOUT;
        vt.hold.set(Some(hold));
        assert_eq!(
            first_row(&mut vt),
            "beforeafter",
            "a program that never says it's done is drawn as it is once the hold times out"
        );
        assert_eq!(vt.hold_deadline(), None, "and the hold is over");
    }

    #[test]
    fn a_key_without_an_unshifted_codepoint_does_not_take_the_last_keys() {
        let mut vt = Vt::new(SIZE).unwrap();
        vt.write(b"\x1b[>1u");
        vt.key(Key::A, Mods::empty(), Some("a".into()), Some('a'));
        let sent = vt.key(Key::Space, Mods::SHIFT, Some(" ".into()), None);
        assert_eq!(
            String::from_utf8(sent).unwrap(),
            " ",
            "shift+space after an a types a space, not the a's kitty report with shift"
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn option_types_what_the_layout_puts_there_under_the_kitty_protocol() {
        let mut vt = Vt::new(SIZE).unwrap();
        vt.write(b"\x1b[>1u");
        let hash = vt.key(Key::Digit3, Mods::ALT, Some("#".into()), Some('3'));
        assert_eq!(
            hash, b"#",
            "a British layout's hash is typed, not reported as alt+3"
        );
        let shifted = Mods::ALT | Mods::SHIFT;
        let ring = vt.key(Key::A, shifted, Some("\u{c5}".into()), Some('a'));
        assert_eq!(
            String::from_utf8(ring).unwrap(),
            "\u{c5}",
            "option and shift together type too"
        );
        let word_left = vt.key(Key::ArrowLeft, Mods::ALT, None, None);
        assert_eq!(
            String::from_utf8(word_left).unwrap(),
            "\x1b[1;3D",
            "option on a key without text stays a modifier"
        );
    }

    #[test]
    fn wheel_reports_to_a_program_tracking_the_mouse() {
        let mut vt = Vt::new(SIZE).unwrap();
        vt.write(b"\x1b[?1003h\x1b[?1006h");
        let at = mouse::Position { x: 20., y: 40. };
        let up = vt.wheel(2., at, Mods::empty());
        let down = vt.wheel(-1., at, Mods::empty());
        assert_eq!(
            (up, down),
            (
                b"\x1b[<64;3;3M\x1b[<64;3;3M".to_vec(),
                b"\x1b[<65;3;3M".to_vec()
            ),
            "two notches up then one down over cell 3,3 are SGR wheel buttons 64 and 65"
        );
    }

    #[test]
    fn a_drag_reports_its_press_each_cell_it_crosses_and_its_release() {
        let mut vt = Vt::new(SIZE).unwrap();
        vt.write(b"\x1b[?1002h\x1b[?1006h");
        let cell = |col: f32, row: f32| mouse::Position {
            x: col * 8. + 4.,
            y: row * 16. + 8.,
        };
        let left = Some(mouse::Button::Left);
        let mut send = |action, button, at| {
            String::from_utf8(vt.mouse(action, button, at, Mods::empty())).unwrap()
        };
        let sent = [
            send(mouse::Action::Motion, None, cell(1., 1.)),
            send(mouse::Action::Press, left, cell(2., 1.)),
            send(mouse::Action::Motion, left, cell(5., 1.)),
            send(mouse::Action::Motion, left, cell(5.2, 1.)),
            send(mouse::Action::Release, left, cell(5., 1.)),
        ];
        assert_eq!(
            sent,
            ["", "\x1b[<0;3;2M", "\x1b[<32;6;2M", "", "\x1b[<0;6;2m"],
            "button tracking (1002) hears no motion without a button, and a drag only as it \
             reaches another cell"
        );
    }

    #[test]
    fn selected_cells_draw_in_the_default_colours_swapped() {
        let mut vt = Vt::new(SIZE).unwrap();
        vt.write(b"hello world");
        let cell = |x| {
            let point = PointCoordinate { x, y: 0 };
            vt.term.grid_ref(GridPoint::Viewport(point)).unwrap()
        };
        let hello = libghostty_vt::selection::Selection::new(cell(0), cell(4), false);
        vt.term.set_selection(Some(&hello)).unwrap();
        let frame = vt.frame(&Colors::default()).unwrap();
        let row = &frame.rows[0];
        let backgrounds: Vec<_> = (row.runs.iter())
            .map(|run| (row.text[run.text.clone()].trim_end(), run.style.bg))
            .take(2)
            .collect();
        assert_eq!(
            backgrounds,
            [("hello", Some(frame.foreground)), (" world", None)],
            "only the selection is drawn, on the foreground colour"
        );
    }

    #[test]
    fn runs_take_their_columns_and_a_wide_character_has_one_of_its_own() {
        let mut vt = Vt::new(SIZE).unwrap();
        vt.write("ab漢cd".as_bytes());
        let frame = vt.frame(&Colors::default()).unwrap();
        let row = &frame.rows[0];
        let runs: Vec<_> = (row.runs.iter())
            .map(|run| (row.text[run.text.clone()].trim_end(), run.columns.clone()))
            .collect();
        assert_eq!(
            runs,
            [("ab", 0..2), ("漢", 2..4), ("cd", 4..80)],
            "the wide character takes two columns, so what follows it starts two on"
        );
    }

    /// The text of each run on the first row with what it links to, without the blanks after.
    fn links(vt: &mut Vt) -> Vec<(String, Option<String>)> {
        let frame = vt.frame(&Colors::default()).unwrap();
        let row = &frame.rows[0];
        (row.runs.iter())
            .map(|run| {
                let text = row.text[run.text.clone()].trim_end().to_owned();
                (text, run.link.as_deref().map(str::to_owned))
            })
            .filter(|(text, _)| !text.is_empty())
            .collect()
    }

    #[test]
    fn a_run_takes_what_its_cells_link_to() {
        let mut vt = Vt::new(SIZE).unwrap();
        vt.write(b"see \x1b]8;;https://example.com\x1b\\the docs\x1b]8;;\x1b\\ for more");
        assert_eq!(
            links(&mut vt),
            [
                ("see".to_owned(), None),
                (
                    "the docs".to_owned(),
                    Some("https://example.com".to_owned())
                ),
                (" for more".to_owned(), None),
            ],
            "only the cells written between OSC 8's opening and closing link, in a run of their own"
        );
    }

    #[test]
    fn links_side_by_side_in_one_style_are_runs_of_their_own() {
        let mut vt = Vt::new(SIZE).unwrap();
        vt.write(b"\x1b]8;;https://a.example\x1b\\one\x1b]8;;https://b.example\x1b\\two");
        assert_eq!(
            links(&mut vt),
            [
                ("one".to_owned(), Some("https://a.example".to_owned())),
                ("two".to_owned(), Some("https://b.example".to_owned())),
            ],
            "each link is told apart though nothing else about the cells differs"
        );
    }

    #[test]
    fn a_link_longer_than_the_buffer_is_read_whole() {
        let mut vt = Vt::new(SIZE).unwrap();
        let uri = format!("https://example.com/{}", "a".repeat(1000));
        vt.write(format!("\x1b]8;;{uri}\x1b\\long\x1b]8;;\x1b\\").as_bytes());
        assert_eq!(
            links(&mut vt),
            [("long".to_owned(), Some(uri))],
            "the buffer grows to fit a URI past its first 256 bytes"
        );
    }

    #[test]
    fn only_rows_that_changed_are_drawn_again() {
        let mut vt = Vt::new(SIZE).unwrap();
        let text = |frame: &Frame| -> Vec<String> {
            (frame.rows.iter())
                .map(|row| row.text.trim_end().to_owned())
                .collect()
        };
        vt.write(b"first\r\nsecond\r\n");
        let before = vt.frame(&Colors::default()).unwrap();
        vt.write(b"third");
        let after = vt.frame(&Colors::default()).unwrap();
        assert!(
            Arc::ptr_eq(&before.rows[0], &after.rows[0]),
            "a row that didn't change is the one drawn before"
        );
        assert_eq!(
            text(&after)[..3],
            ["first", "second", "third"],
            "the changed one is drawn"
        );

        for n in 0..29 {
            vt.write(format!("\r\nline {n}").as_bytes());
        }
        vt.frame(&Colors::default()).unwrap();
        vt.write(b"\r\nline 29");
        let scrolled = vt.frame(&Colors::default()).unwrap();
        let expected: Vec<String> = (6..30).map(|n| format!("line {n}")).collect();
        assert_eq!(
            text(&scrolled),
            expected,
            "scrolled, each row shows what it should"
        );
    }

    #[test]
    fn a_screen_that_did_not_change_is_the_frame_before() {
        let mut vt = Vt::new(SIZE).unwrap();
        vt.write(b"hello");
        let before = vt.frame(&Colors::default()).unwrap();
        let motion = mouse::Position { x: 4., y: 8. };
        vt.mouse(mouse::Action::Motion, None, motion, Mods::empty());
        let after = vt.frame(&Colors::default()).unwrap();
        assert!(
            Arc::ptr_eq(&before, &after),
            "the mouse over a program not tracking it changes nothing to draw"
        );
        vt.write(b"\x1b[H");
        let moved = vt.frame(&Colors::default()).unwrap();
        assert_eq!(
            (moved.cursor.as_ref()).map(|cursor| (cursor.x, cursor.y)),
            Some((0, 0)),
            "the cursor moving is drawn, though it marks no row"
        );
    }

    #[test]
    fn the_cursor_covers_the_character_from_either_of_its_columns() {
        let mut vt = Vt::new(SIZE).unwrap();
        vt.write("a哈b🙂".as_bytes());
        for (column, x, width, text) in [
            (2, 1, 2, "哈"),
            (3, 1, 2, "哈"),
            (4, 3, 1, "b"),
            (6, 4, 2, "🙂"),
        ] {
            vt.write(format!("\x1b[{column}G").as_bytes());
            let frame = vt.frame(&Colors::default()).unwrap();
            assert_eq!(frame.cursor_position, Some((x, 0)));
            assert_eq!(
                frame
                    .cursor
                    .as_ref()
                    .map(|c| (c.x, c.width, c.text.as_str())),
                Some((x, width, text)),
                "cursor at column {column}"
            );
        }
    }

    #[test]
    fn the_input_position_follows_a_hidden_cursor_across_wide_cells() {
        let mut vt = Vt::new(SIZE).unwrap();
        vt.write("a哈b\x1b[?25l".as_bytes());
        for (column, x) in [(1, 0), (3, 1), (4, 3)] {
            vt.write(format!("\x1b[{column}G").as_bytes());
            let frame = vt.frame(&Colors::default()).unwrap();
            assert!(frame.cursor.is_none());
            assert_eq!(frame.cursor_position, Some((x, 0)));
        }
    }

    #[test]
    fn a_preedit_covers_whole_characters_at_its_right_edge() {
        let mut vt = Vt::new(SIZE).unwrap();
        vt.write("ab哈🙂cd\r".as_bytes());
        let frame = vt.frame(&Colors::default()).unwrap();
        for (typed, covered) in [(1, 1), (2, 2), (3, 4), (4, 4), (5, 6), (7, 7)] {
            assert_eq!(frame.preedit_columns(typed), covered);
        }
    }

    #[test]
    fn preparing_to_type_reveals_the_input_cell_and_clears_the_selection() {
        let mut vt = Vt::new(SIZE).unwrap();
        vt.write(&b"history\r\n".repeat(50));
        vt.scroll(50., mouse::Position { x: 0., y: 0. }, Mods::empty());
        vt.select_all();
        assert!(vt.selected().is_some());
        assert_eq!(vt.frame(&Colors::default()).unwrap().cursor_position, None);

        vt.typed();
        assert_eq!(vt.selected(), None);
        assert_eq!(
            vt.frame(&Colors::default()).unwrap().cursor_position,
            Some((0, SIZE.rows - 1))
        );
    }

    #[test]
    fn the_cursor_takes_the_shape_the_program_sets() {
        let mut vt = Vt::new(SIZE).unwrap();
        vt.write(b"hello");
        let block = vt.frame(&Colors::default()).unwrap();
        assert_eq!(
            block.cursor.as_ref().map(|cursor| cursor.style),
            Some(CursorVisualStyle::Block),
            "a block until the program says otherwise"
        );
        // As nvim does entering insert mode.
        vt.write(b"\x1b[6 q");
        let bar = vt.frame(&Colors::default()).unwrap();
        assert_eq!(
            bar.cursor.as_ref().map(|cursor| cursor.style),
            Some(CursorVisualStyle::Bar),
            "the new shape is drawn, though it marks no row and the cursor stays put"
        );
    }

    #[test]
    fn rows_are_drawn_again_in_colours_a_program_sets() {
        let mut vt = Vt::new(SIZE).unwrap();
        let (black, white) = (
            RgbColor { r: 0, g: 0, b: 0 },
            RgbColor {
                r: 255,
                g: 255,
                b: 255,
            },
        );
        vt.set_colors(&Colors::default(), black, white);
        vt.write(b"hello\r\n");
        vt.frame(&Colors::default()).unwrap();
        vt.write(b"\x1b]10;rgb:ff/00/00\x07");
        let frame = vt.frame(&Colors::default()).unwrap();
        assert_eq!(
            frame.rows[0].runs[0].style.fg,
            RgbColor { r: 255, g: 0, b: 0 },
            "text in the default colour turns red with it, though OSC 10 marks no row"
        );
    }

    #[test]
    fn the_wheel_sends_arrows_to_an_alternate_screen() {
        let mut vt = Vt::new(SIZE).unwrap();
        assert_eq!(
            vt.alternate_scroll(1.),
            None,
            "the primary screen scrolls its own history"
        );
        vt.write(b"\x1b[?1049h");
        assert_eq!(
            vt.alternate_scroll(2.),
            Some(b"\x1b[A\x1b[A".to_vec()),
            "an alternate screen asks for arrows (1007) unless it says otherwise, as in Ghostty"
        );
        vt.write(b"\x1b[?1h");
        assert_eq!(
            vt.alternate_scroll(-1.),
            Some(b"\x1bOB".to_vec()),
            "in application cursor mode the arrows are the application's"
        );
        vt.write(b"\x1b[?1007l");
        assert_eq!(vt.alternate_scroll(1.), None, "unless it turns them off");
    }

    /// The text of each run on the first row drawn on a background of its own.
    fn highlighted(vt: &mut Vt) -> Vec<String> {
        let frame = vt.frame(&Colors::default()).unwrap();
        let row = &frame.rows[0];
        (row.runs.iter())
            .filter(|run| run.style.bg.is_some())
            .map(|run| row.text[run.text.clone()].trim_end().to_owned())
            .collect()
    }

    #[test]
    fn a_double_click_dragged_selects_by_word() {
        let mut vt = Vt::new(SIZE).unwrap();
        vt.write(b"hello brave new world");
        let over = |col: f32| mouse::Position {
            x: col * 8. + 4.,
            y: 8.,
        };
        vt.select_press(over(7.), false).unwrap();
        vt.select_release(over(7.)).unwrap();
        assert_eq!(
            highlighted(&mut vt),
            Vec::<String>::new(),
            "a click selects nothing"
        );
        vt.select_press(over(7.), true).unwrap();
        assert_eq!(
            highlighted(&mut vt),
            ["brave"],
            "a second click in a row takes the word"
        );
        vt.select_drag(over(18.), false).unwrap();
        assert_eq!(
            highlighted(&mut vt),
            ["brave new world"],
            "dragging from it takes whole words up to the one under the pointer"
        );
        vt.select_release(over(18.)).unwrap();
        vt.select_press(over(7.), false).unwrap();
        assert_eq!(
            highlighted(&mut vt),
            Vec::<String>::new(),
            "a click a while later is a first click again, and clears it"
        );
    }

    #[test]
    fn a_selection_dragged_above_the_top_scrolls_up_a_row_a_tick() {
        let mut vt = Vt::new(SIZE).unwrap();
        for n in 0..60 {
            vt.write(format!("line {n}\r\n").as_bytes());
        }
        let row = |row: f32| mouse::Position {
            x: 4.,
            y: row * 16. + 8.,
        };
        let first_row = |vt: &mut Vt| {
            vt.frame(&Colors::default()).unwrap().rows[0]
                .text
                .trim_end()
                .to_owned()
        };
        assert_eq!(
            first_row(&mut vt),
            "line 37",
            "the screen shows the last lines"
        );
        vt.select_press(row(5.), false).unwrap();
        vt.select_drag(row(-1.), false).unwrap();
        assert!(vt.autoscrolling(), "above the top it asks to scroll");
        for _ in 0..3 {
            vt.select_autoscroll(row(-1.), false).unwrap();
        }
        assert_eq!(
            first_row(&mut vt),
            "line 34",
            "three ticks scroll three rows"
        );
        assert_eq!(
            highlighted(&mut vt),
            ["line 34"],
            "the selection follows to the top"
        );
        vt.select_release(row(-1.)).unwrap();
        assert!(!vt.autoscrolling(), "letting go stops it");
    }

    #[test]
    fn copying_all_joins_what_the_terminal_wrapped() {
        let size = Size {
            cols: 10,
            rows: 4,
            ..SIZE
        };
        let mut vt = Vt::new(size).unwrap();
        assert_eq!(vt.selected(), None, "nothing is selected to copy");
        vt.write(b"0123456789abc  \r\nend");
        vt.select_all();
        assert_eq!(
            vt.selected().as_deref(),
            Some("0123456789abc\nend"),
            "a line wrapped at the edge copies as one, with no trailing blanks or rows"
        );
    }

    #[cfg(unix)]
    fn plain(vt: &Vt) -> String {
        let mut formatter = Formatter::new(&vt.term).unwrap();
        formatter
            .set_format(Format::Plain)
            .unwrap()
            .set_trim(false)
            .unwrap();
        let text = formatter.format_alloc(None).unwrap();
        String::from_utf8(text.to_vec()).unwrap()
    }

    #[cfg(unix)]
    #[test]
    fn a_screen_written_into_a_fresh_terminal_builds_the_same() {
        let size = Size {
            cols: 20,
            rows: 4,
            ..SIZE
        };
        let mut vt = Vt::new(size).unwrap();
        vt.write(b"\x1b[31mred\x1b[0m\r\n");
        for n in 0..10 {
            vt.write(format!("line {n}\r\n").as_bytes());
        }
        vt.write(b"\x1b]2;working\x07\x1b[?2004h\x1b[2;5Hhere");

        let mut fresh = Vt::new(size).unwrap();
        fresh.write(&vt.screen().unwrap());

        assert_eq!(
            plain(&fresh),
            plain(&vt),
            "the same text, scrollback included"
        );
        assert!(
            plain(&fresh).starts_with("red\nline 0"),
            "the scrollback is there"
        );
        let cursor = |vt: &Vt| (vt.term.cursor_x().unwrap(), vt.term.cursor_y().unwrap());
        assert_eq!(cursor(&fresh), cursor(&vt), "the cursor is where it was");
        assert_eq!(
            fresh.term.title().unwrap(),
            b"working",
            "the title carries over"
        );
        assert!(
            fresh.term.mode(Mode::BRACKETED_PASTE).unwrap(),
            "the modes the shell set carry over"
        );
    }

    #[test]
    fn what_waits_on_the_user_is_most_urgent() {
        let blocked = Status::Blocked("Apply?".into());
        let statuses = [
            Status::Idle,
            Status::Done,
            Status::Working,
            Status::Failed(String::new()),
            blocked.clone(),
        ];
        assert_eq!(
            Status::most_urgent(&statuses),
            Some(&blocked),
            "nothing goes on until the user acts"
        );
    }

    #[test]
    fn what_went_wrong_is_more_urgent_than_what_is_under_way() {
        let failed = Status::Failed("Crashed".into());
        assert_eq!(
            Status::most_urgent(&[Status::Working, failed.clone()]),
            Some(&failed),
            "it stopped, and the other goes on by itself"
        );
    }

    #[test]
    fn what_is_under_way_is_more_urgent_than_what_finished() {
        assert_eq!(
            Status::most_urgent(&[Status::Done, Status::Working]),
            Some(&Status::Working),
            "the row doesn't say finished while something still runs"
        );
    }

    #[test]
    fn what_finished_is_more_urgent_than_nothing() {
        assert_eq!(
            Status::most_urgent(&[Status::Idle, Status::Done]),
            Some(&Status::Done),
            "a result is for the user to look at"
        );
    }

    #[test]
    fn the_first_of_those_alike_stands_for_them() {
        let (first, second) = (
            Status::Blocked("First".into()),
            Status::Blocked("Second".into()),
        );
        assert_eq!(
            Status::most_urgent(&[first.clone(), second]),
            Some(&first),
            "a row's own terminal comes first, so its reason wins"
        );
    }

    #[test]
    fn no_statuses_have_no_most_urgent() {
        assert_eq!(Status::most_urgent(&[]), None, "there's nothing to show");
    }
}

//! An experimental native GitButler client built on GPUI, for macOS, Windows and Linux.
// Built into the desktop app, this runs as GitButler itself, so a panic here quits GitButler:
// failures are handled rather than unwrapped, and a lint is set aside with `#[expect]`, which
// fails the build once it's needless. A task let go of with `let _` is cancelled, and each
// `unsafe` block says why it's sound.
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::todo,
    clippy::unimplemented,
    clippy::unreachable,
    clippy::allow_attributes,
    clippy::dbg_macro,
    clippy::let_underscore_must_use,
    clippy::undocumented_unsafe_blocks
)]
// Indexes and byte offsets go through `get`, `split_once` and the like: what's drawn skips what's
// gone, as a row a reload just took away, and the rest returns early rather than make up a value.
#![cfg_attr(not(test), deny(clippy::indexing_slicing, clippy::string_slice))]
// What blocks is kept off the UI thread, which tests don't run on: snapbox, for one, looks for
// the file its snapshot is in.
#![cfg_attr(test, allow(clippy::disallowed_methods))]

mod app;
#[expect(clippy::disallowed_methods, reason = "its work runs off the UI thread")]
mod backend;
mod clipboard;
use but_ui_gpui::clock;
mod command_editor;
mod commands;
mod commit_blocked;
mod control;
mod detail;
#[cfg(feature = "dev-script")]
#[expect(
    clippy::disallowed_methods,
    reason = "a development tool, driving the app as a user"
)]
mod dev;
mod edits;
mod fps;
mod help;
mod keymap;
mod layout_menu;
mod links;
mod menu_bar;
mod navigator;
mod open_in;
mod overlays;
mod palette;
mod pr;
mod projects;
mod rebuild;
mod settings;
mod state;
mod status_bar;
#[cfg(feature = "stories")]
mod stories;
mod terminal;
mod theme;
mod transfer;
mod ui;
mod whats_new;

/// What the desktop app's binary gives the client when it starts it instead of its web one.
#[derive(Clone)]
pub struct Embedded {
    /// The desktop app's version, as its updates count it.
    pub version: String,
    /// The desktop app's update feed for this build and version, which answers with a newer
    /// version or with nothing; `None` when the build doesn't look for updates.
    pub update_feed: Option<String>,
    pub check_every: std::time::Duration,
    /// Installed from a `.deb` or `.rpm`, which the system's package manager owns and the
    /// updater can't replace, so a new version is downloaded and installed by hand.
    pub manual_install: bool,
}

impl gpui::Global for Embedded {}

/// Set when the client's window can't open and it starts the desktop app's binary again:
/// that launch opens the web app, and takes the variable out before its own relaunches.
pub const WEB_APP_ONCE: &str = "GITBUTLER_WEB_APP_ONCE";

/// Set to the client's version when it starts the desktop app's binary to install the update
/// its feed offers: that run opens no window, installs it with the web app's updater, and
/// writes how much it has downloaded, in percent, a line each time it changes.
pub const INSTALL_UPDATE: &str = "GITBUTLER_INSTALL_UPDATE";

/// How a run with [`INSTALL_UPDATE`] ends when its binary is another version than the client's
/// and the feed has nothing newer: the update was installed while the client ran, and starting
/// the binary again opens it. Not 3, which C's `abort` ends a run with on Windows.
pub const UPDATE_INSTALLED_BEFORE: i32 = 42;

/// How small the window can be made, in logical pixels, but for its width while it's narrowed
/// to the navigator.
const LEAST_WINDOW_WIDTH: f32 = 900.;
const LEAST_WINDOW_HEIGHT: f32 = 500.;

/// Where a dev script's windows open: never shown, and should anything show one anyway, off to
/// the side, where AppKit leaves only an edge on screen.
fn off_screen(size: gpui::Size<gpui::Pixels>) -> gpui::WindowBounds {
    use crate::ui::fixed;

    gpui::WindowBounds::Windowed(gpui::Bounds::new(
        gpui::point(fixed(-10000.), fixed(-10000.)),
        size,
    ))
}

/// Open a window and give it to `then`. GPUI opens it from the event loop, once the caller is done.
fn open_window<V: gpui::Render>(
    options: gpui::WindowOptions,
    build: impl FnOnce(&mut gpui::Window, &mut gpui::App) -> gpui::Entity<V> + 'static,
    then: impl FnOnce(anyhow::Result<gpui::WindowHandle<V>>, &mut gpui::App) + 'static,
    cx: &mut gpui::App,
) {
    let window = cx.open_window(options, build);
    cx.spawn(async move |cx| {
        let window = window.await;
        cx.update(|cx| then(window, cx));
    })
    .detach();
}

/// How a window of the app opens, its headers standing in for a title bar.
fn window_options(
    title: gpui::SharedString,
    bounds: gpui::WindowBounds,
    display_id: Option<gpui::DisplayId>,
    least: gpui::Size<gpui::Pixels>,
) -> gpui::WindowOptions {
    use crate::ui::fixed;

    let scripted = app::scripted();
    gpui::WindowOptions {
        window_bounds: Some(bounds),
        display_id,
        titlebar: Some(gpui::TitlebarOptions {
            title: Some(title),
            appears_transparent: true,
            traffic_light_position: Some(gpui::point(fixed(14.), fixed(15.))),
        }),
        window_min_size: Some(least),
        focus: !scripted,
        show: !scripted,
        // macOS only. The headers drag the window and take its title bar's double
        // click (`ui::drags_window`), so AppKit leaves the title bar to them, and
        // doesn't hold each click there back to see whether a second one follows.
        app_owns_titlebar_drag: true,
        // Linux only. The app draws the frame itself, as it has no title bar
        // elsewhere either, and the window goes with the desktop app's launcher,
        // which names the executable as its window class.
        window_decorations: Some(gpui::WindowDecorations::Client),
        app_id: std::env::current_exe()
            .ok()
            .and_then(|exe| Some(exe.file_name()?.to_str()?.to_owned())),
        ..Default::default()
    }
}

/// The desktop app's binary, to start again. On Linux an AppImage's own file: this one is
/// inside it, from a mount that goes once this process ends.
fn this_app() -> std::io::Result<std::path::PathBuf> {
    match std::env::var_os("APPIMAGE") {
        Some(appimage) => Ok(appimage.into()),
        None => std::env::current_exe(),
    }
}

/// Start the desktop app's binary again, as its web app once with `web_once`.
#[expect(
    clippy::disallowed_methods,
    reason = "called in `backend::run`, or when the window failed to open"
)]
fn relaunch(web_once: bool) -> std::io::Result<()> {
    let mut app = std::process::Command::new(this_app()?);
    if web_once {
        app.env(WEB_APP_ONCE, "1");
    }
    app.spawn()?;
    Ok(())
}

/// Install the update the desktop app's feed offers with a run of its binary, telling
/// `progress` how much it has downloaded, in percent. Waits until it's installed, and says
/// whether it was installed before this run, while the client of `version` ran.
#[expect(clippy::disallowed_methods, reason = "called in `backend::run`")]
fn install_update(version: &str, progress: impl Fn(u8)) -> anyhow::Result<bool> {
    use std::io::BufRead as _;
    use std::process::{Command, Stdio};

    let mut install = Command::new(this_app()?);
    // `CREATE_NO_WINDOW`: a debug build is a console program, which would open a console.
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut install, 0x0800_0000);
    let mut install = install
        .env(INSTALL_UPDATE, version)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    if let Some(stdout) = install.stdout.take() {
        for line in std::io::BufReader::new(stdout).lines() {
            if let Ok(percent) = line?.trim().parse() {
                progress(percent);
            }
        }
    }
    let output = install.wait_with_output()?;
    if output.status.code() == Some(UPDATE_INSTALLED_BEFORE) {
        return Ok(true);
    }
    if !output.status.success() {
        anyhow::bail!("{}", String::from_utf8_lossy(&output.stderr).trim());
    }
    Ok(false)
}

/// The desktop app's icon for this build's channel, as its bundle has it.
#[cfg(target_os = "macos")]
fn channel_icon() -> &'static [u8] {
    use but_path::AppChannel;
    match AppChannel::new() {
        AppChannel::Release => include_bytes!("../../gitbutler-tauri/icons/release/icon.icns"),
        AppChannel::Nightly => include_bytes!("../../gitbutler-tauri/icons/nightly/icon.icns"),
        AppChannel::Dev => include_bytes!("../../gitbutler-tauri/icons/dev/icon.icns"),
    }
}

/// Whether this process runs from an app bundle's executable, as from the dev app that `make
/// but-gpui-app-dev` makes.
#[cfg(target_os = "macos")]
fn runs_from_bundle() -> bool {
    std::env::current_exe().is_ok_and(|exe| backend::rebuild::is_bundled(&exe))
}

/// Give the Dock `icon`, an image in any format `NSImage` reads. A binary run on its own has
/// no bundle to carry one, so the Dock would show a terminal's.
#[cfg(target_os = "macos")]
fn set_dock_icon(icon: &[u8]) {
    use objc2::rc::{Allocated, Retained};
    use objc2::runtime::AnyObject;
    use objc2::{class, msg_send};
    use objc2_foundation::NSData;

    let icon = NSData::with_bytes(icon);
    // SAFETY: AppKit's documented `NSImage` and `NSApplication` messages, sent on the main
    // thread once the application exists, with the argument types they take.
    unsafe {
        let alloc: Allocated<AnyObject> = msg_send![class!(NSImage), alloc];
        let image: Option<Retained<AnyObject>> = msg_send![alloc, initWithData: &*icon];
        let Some(image) = image else {
            return;
        };
        let app: Retained<AnyObject> = msg_send![class!(NSApplication), sharedApplication];
        let _: () = msg_send![&*app, setApplicationIconImage: &*image];
    }
}

/// Start the log, before anything that could write to it. The desktop app's binary calls it
/// before its own setup for the client, which logs too.
pub use backend::logs::init as init_logging;

/// Run this binary from the dev app `make but-gpui-app-dev` makes, when a restart from there
/// started it. First thing in `main`.
pub use backend::rebuild::run_from_dev_app;

#[cfg(feature = "stories")]
pub use stories::run as run_stories;

/// X11 to start on, when Wayland's socket is dead and the environment names both. GPUI would
/// try only Wayland, and panic. `WAYLAND_DISPLAY` can outlive its session, as in tmux.
#[cfg(target_os = "linux")]
fn x11_for_dead_wayland() -> Option<gpui::WindowingRequest> {
    use gpui::{GraphicalEnvironment, WindowingRequest};

    // A connection the launcher opened itself, which GPUI uses over the one named.
    if std::env::var_os("WAYLAND_SOCKET").is_some() {
        return None;
    }
    let named = GraphicalEnvironment::detect();
    let wayland = named.wayland_display.as_ref().filter(|it| !it.is_empty())?;
    named.x11_display.as_ref().filter(|it| !it.is_empty())?;
    // `WAYLAND_DISPLAY` can be a whole path too, which `join` then takes as it is.
    let folder = named.xdg_runtime_dir.clone().unwrap_or_default();
    let socket = std::path::PathBuf::from(folder).join(wayland);
    let err = std::os::unix::net::UnixStream::connect(&socket).err()?;
    tracing::warn!("no Wayland at {socket:?}, so starting on X11: {err}");
    Some(WindowingRequest::Windowed(GraphicalEnvironment {
        wayland_display: None,
        ..named
    }))
}

/// Run the app until it quits: open its window on this thread, which must be the process's
/// main thread, as macOS draws windows from there. `embedded` when the desktop app's binary
/// starts it. Call [`init_logging`] first.
pub fn run(embedded: Option<Embedded>) {
    #[cfg(feature = "dev-script")]
    dev::mark_launch();
    use gpui::{App, Bounds, QuitMode, WindowBounds, prelude::*, size};

    use crate::app::AppView;
    use crate::ui::fixed;

    // With the app already running, this launch hands it its links and is done.
    let Some(incoming_links) = backend::links::hand_off() else {
        return;
    };
    // Out of the folder it was started in, as an app opened from Finder is: Git can't open any
    // project once that folder is deleted, as a linked worktree it was started from can be.
    if let Err(err) = std::env::set_current_dir("/") {
        tracing::warn!("couldn't leave the folder the app started in: {err}");
    }
    backend::init();
    backend::metrics::start(embedded.as_ref().map(|embedded| embedded.version.clone()));
    // The desktop app writes to the same files, so say which app this is.
    tracing::info!(
        version = embedded.as_ref().map(|embedded| embedded.version.as_str()),
        channel = backend::settings::channel(),
        os = std::env::consts::OS,
        "starting the GPUI client"
    );

    // Before the terminals, as taking those lets the build handing them over exit.
    #[cfg(unix)]
    let tilings = backend::rebuild::handed_tilings();
    // Before anything starts a process that would inherit their masters.
    #[cfg(unix)]
    let handed = but_tty::handed();

    // Before the platform, which takes `WAYLAND_SOCKET` out of the environment.
    #[cfg(target_os = "linux")]
    let x11 = x11_for_dead_wayland();
    let platform = gpui_platform::current_platform(false);
    let app = match state::screen_reader_on() {
        true => gpui::Application::with_platform(platform),
        false => gpui::Application::new_inaccessible(platform),
    };
    #[cfg(target_os = "linux")]
    let app = match x11 {
        Some(x11) => app.with_windowing(x11),
        None => app,
    };
    // Before `run`, as the link that launched the app can arrive while it starts.
    let links = links::listen(&app, incoming_links);
    app.with_assets(ui::Assets)
        .with_quit_mode(QuitMode::LastWindowClosed)
        .run(|cx: &mut App| {
            // Before the other quit handlers run, and so outside the little time GPUI gives
            // what they return, as it sends what's queued.
            cx.on_app_quit(|_| {
                backend::metrics::quit();
                async {}
            })
            .detach();
            // GPUI awaits what quit handlers return only once they've all run, the store's
            // save included, so this writes out what they logged.
            cx.on_app_quit(|_| async { backend::logs::flush_at_quit() })
                .detach();
            // Without them, text falls back to the system's fonts.
            if let Err(err) = cx.text_system().add_fonts(ui::fonts()) {
                tracing::error!("couldn't load the bundled fonts: {err:#}");
            }
            backend::SVG_RENDERER.set(cx.svg_renderer()).ok();
            #[cfg(target_os = "linux")]
            ui::prewarm_fonts(cx);
            match embedded {
                Some(embedded) => cx.set_global(embedded),
                // A bundle gives the Dock its icon: the desktop app's, or the dev app's.
                #[cfg(target_os = "macos")]
                None if !runs_from_bundle() => set_dock_icon(channel_icon()),
                None => {}
            }
            if let Some(rebuild) = backend::rebuild::Rebuild::detect() {
                cx.set_global(rebuild);
            }
            // GPUI has no alerts of its own on Linux, and its stand-in cuts long text off.
            #[cfg(target_os = "linux")]
            cx.set_prompt_builder(ui::alert::alert);
            help::register(cx);
            // For the metrics: an operation a key press starts says so.
            cx.intercept_keystrokes(|_, _, _| backend::metrics::input(backend::metrics::Via::Key))
                .detach();
            cx.on_action(|_: &app::Hide, cx| cx.hide());
            cx.on_action(|_: &app::HideOthers, cx| cx.hide_other_apps());
            cx.on_action(|_: &app::ShowAll, cx| cx.unhide_other_apps());
            // The menu bar, as `assets/keymaps/menus.json` lays it out. Set again whenever the
            // keymap changes, as the menu bar takes the keys when it's set.
            let set_menus = |cx: &mut App| {
                let menus = keymap::menus::built(&keymap::bar_menus(cx), cx);
                cx.set_menus(menus);
            };

            // A script drives a window no one sees, so its run keeps out of the Dock, the menu
            // bar and the keys of the app in front. Its shots draw it all the same.
            let scripted = app::scripted();
            if scripted {
                cx.set_activation_policy(gpui::ActivationPolicy::Accessory);
            }
            // Before the window, which opens where the saved state says.
            let store = cx.new(state::Store::new);
            #[cfg(unix)]
            store.update(cx, |store, cx| {
                store.adopt_terminals(handed, cx);
                store.adopt_tilings(tilings);
            });
            keymap::bind(&store, set_menus, cx);
            let default_size = size(fixed(1360.), fixed(860.));
            let (display_id, bounds) = match store.read(cx).window_place(cx) {
                _ if scripted => (None, off_screen(default_size)),
                Some((display, bounds)) => (Some(display), bounds),
                None => (
                    None,
                    WindowBounds::Windowed(Bounds::centered(None, default_size, cx)),
                ),
            };
            let view_store = store.clone();
            open_window(
                window_options(
                    "GitButler".into(),
                    bounds,
                    display_id,
                    size(fixed(LEAST_WINDOW_WIDTH), fixed(LEAST_WINDOW_HEIGHT)),
                ),
                |window, cx| cx.new(|cx| AppView::new(view_store, window, cx)),
                move |window, cx| {
                    let window = match window {
                        Ok(window) => window,
                        Err(err) => {
                            tracing::error!("couldn't open the window: {err:#}");
                            // As when the GPU's drivers can't draw it. Started by the desktop app,
                            // GitButler then opens as its web app: with the setting that opens this
                            // client on, quitting alone would keep it from opening at all.
                            if cx.has_global::<Embedded>() {
                                backend::metrics::fell_back_to_web(&err);
                                if let Err(err) = relaunch(true) {
                                    tracing::error!("couldn't open the web app instead: {err:#}");
                                }
                            }
                            return cx.quit();
                        }
                    };
                    // With the window minimized no window is active, so the menu's Quit comes here.
                    // It asks the window first, as ⌘Q does.
                    cx.on_action(move |_: &app::Quit, cx| {
                        window
                            .update(cx, |app, window, cx| app.quit(&app::Quit, window, cx))
                            .unwrap_or_else(|_| cx.quit())
                    });
                    links::follow(links, window, cx);
                    #[cfg(unix)]
                    control::listen(window.into(), cx);
                    #[cfg(feature = "dev-script")]
                    dev::run_from_env(window.into(), cx);
                    if !scripted {
                        cx.activate(true);
                    }
                },
                cx,
            );
            // After the window, so that what's listed is handled once it's open: where the last run
            // left off reaches it as an event.
            store.update(cx, |store, cx| store.load_projects(cx));
        });
}

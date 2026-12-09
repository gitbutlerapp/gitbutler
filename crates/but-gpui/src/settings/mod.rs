//! Settings: one large modal, its pages down the left, the app's and then
//! the project's, each a column of cards, with a search across all of them. Changes apply
//! as they're made. What only this app uses is kept with its other
//! state; fetching is GitButler's shared setting; a project's settings are its own.

use std::collections::HashMap;

use gpui::{
    AnyElement, App, ClickEvent, Context, DismissEvent, Entity, EventEmitter, FocusHandle,
    Focusable, ScrollHandle, SharedString, Subscription, Task, Window, actions, div, prelude::*,
};

mod accounts;
mod ai;
mod cli;
mod keyboard;
mod launchers;
mod mesh;
mod metrics;
mod project;

use crate::app::{AppHandle, AppView, SelectNext, SelectPrevious};
use crate::backend::settings::{self as backend, Program, ProjectSettings};
use crate::backend::{InactiveAfter, MergedWorktrees};
use crate::overlays::MenuItem;
use crate::state::{
    NavigatorPlace, Prefs, ProjectEntry, ProjectId, ScopeLines, Store, TerminalRuns, TileDragFeel,
};
use crate::theme::{Accent, Appearance, CodeSize, Corners, Density, Ground, Shade, Theme, UiScale};
use crate::ui::Text;
use crate::ui::fold::{self, Folds};
use crate::ui::modal::{ModalSize, modal};
use crate::ui::scrollbar::{Scroll, scrolled};
use crate::ui::text_input::{InputEvent, TextInput};
use crate::ui::{
    self, ButtonStyle, Icon, Switch, button, dp, error_summary, field, h_flex, icon, muted, select,
    side_row, switch, v_flex,
};

pub use cli::welcome_card;

actions!(
    settings,
    [
        OpenSettings,
        OpenKeyboardShortcuts,
        OpenBriefsSettings,
        FocusSearch
    ]
);

/// " ⌥Z in a diff turns it on and off.", with the keys bound to `action`, or nothing when no key
/// is, as the user's keymap can leave it.
fn keys_in_diff(action: &dyn gpui::Action, does: &str, cx: &App) -> String {
    crate::ui::shortcut(action, cx)
        .map_or_else(String::new, |keys| format!(" {keys} in a diff {does}."))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, strum::IntoStaticStr, strum::EnumString)]
// As a `but://open` link names the page (`page=`), so renaming one renames its links: see
// `crate::links`.
#[strum(serialize_all = "kebab-case")]
pub(crate) enum AppPage {
    General,
    Appearance,
    Keyboard,
    Ai,
    Git,
    Integrations,
    Experimental,
    Developer,
}

impl AppPage {
    pub(crate) const ALL: [AppPage; 8] = [
        AppPage::General,
        AppPage::Appearance,
        AppPage::Keyboard,
        AppPage::Ai,
        AppPage::Git,
        AppPage::Integrations,
        AppPage::Experimental,
        AppPage::Developer,
    ];

    /// The pages this build has: Developer only in a build of its own, not a nightly or a
    /// release.
    pub(crate) fn shown() -> impl Iterator<Item = AppPage> + use<> {
        let dev = backend::dev_build();
        (AppPage::ALL.into_iter()).filter(move |page| dev || *page != AppPage::Developer)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, strum::IntoStaticStr, strum::EnumString)]
// As a `but://open` link names the page (`page=`), so renaming one renames its links: see
// `crate::links`.
#[strum(serialize_all = "kebab-case")]
pub(crate) enum ProjectPage {
    Project,
    Git,
}

impl ProjectPage {
    pub(crate) const ALL: [ProjectPage; 2] = [ProjectPage::Project, ProjectPage::Git];
}

/// A page of settings, in the sidebar's order: the app's, then each project's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Page {
    App(AppPage),
    Project(ProjectId, ProjectPage),
}

impl Page {
    fn project(&self) -> Option<&ProjectId> {
        match self {
            Page::App(_) => None,
            Page::Project(project, _) => Some(project),
        }
    }

    fn title(&self) -> &'static str {
        match self {
            Page::App(AppPage::General) => "General",
            Page::App(AppPage::Appearance) => "Appearance",
            Page::App(AppPage::Keyboard) => "Keyboard",
            Page::App(AppPage::Ai) => "AI",
            Page::App(AppPage::Git) | Page::Project(_, ProjectPage::Git) => "Git",
            Page::App(AppPage::Integrations) => "Integrations",
            Page::App(AppPage::Experimental) => "Experimental",
            Page::App(AppPage::Developer) => "Developer",
            Page::Project(_, ProjectPage::Project) => "Project",
        }
    }

    fn icon(&self) -> Icon {
        match self {
            Page::App(AppPage::General) => Icon::Settings,
            Page::App(AppPage::Appearance) => Icon::Contrast,
            Page::App(AppPage::Keyboard) => Icon::Keyboard,
            Page::App(AppPage::Ai) => Icon::Ai,
            Page::App(AppPage::Git) | Page::Project(_, ProjectPage::Git) => Icon::Pr,
            Page::App(AppPage::Integrations) => Icon::Plug,
            Page::App(AppPage::Experimental) => Icon::Lab,
            Page::App(AppPage::Developer) => Icon::TextCode,
            Page::Project(_, ProjectPage::Project) => Icon::Mixer,
        }
    }
}

/// A page's link in the sidebar, which the focus moves along.
#[derive(Clone)]
struct Link {
    page: Page,
    focus: FocusHandle,
}

impl Link {
    fn new(page: Page, cx: &mut App) -> Self {
        Link {
            page,
            focus: cx.focus_handle().tab_stop(true),
        }
    }
}

/// The projects the sidebar lists, each group by name: the watched ones, then those not
/// watched, all of them while they're shown, else only the one shown, and how many that
/// leaves out. A search lists every project its words are all in the name of.
struct Listed {
    watched: Vec<ProjectId>,
    unwatched: Vec<ProjectId>,
    hidden: usize,
}

/// What folds in the sidebar: a project's row over its Git page's link, or the projects not
/// watched under the ones that are.
#[derive(Clone, PartialEq, Eq, Hash)]
enum SidebarFold {
    Project(ProjectId),
    Unwatched,
}

impl Listed {
    fn iter(&self) -> impl Iterator<Item = &ProjectId> {
        self.watched.iter().chain(&self.unwatched)
    }
}

/// A card of rows, one setting each, under a heading unless it's the page's first.
struct Card {
    heading: Option<SharedString>,
    rows: Vec<Row>,
}

impl Card {
    fn new(heading: Option<&'static str>, rows: Vec<Row>) -> Self {
        Card {
            heading: heading.map(SharedString::from),
            rows,
        }
    }
}

/// The hover group of a row, for a control shown only while the pointer is on it.
const ROW_GROUP: &str = "settings-row";

/// One setting: what it's called, what it does, and the control that changes it.
struct Row {
    title: SharedString,
    description: SharedString,
    control: AnyElement,
    /// What leads it at 28px, as Cell's `leading`: the account's picture, a machine's glyph.
    leading: Option<AnyElement>,
    /// A light after its title, as Cell's `online`: a machine's, while it's connected.
    light: Option<AnyElement>,
    /// What shows under its description, as a command to copy.
    below: Option<AnyElement>,
    /// More that a search finds it by, as a command's keys.
    keywords: SharedString,
}

impl Row {
    fn new(
        title: impl Into<SharedString>,
        description: impl Into<SharedString>,
        control: impl IntoElement,
    ) -> Self {
        Row {
            title: title.into(),
            description: description.into(),
            control: control.into_any_element(),
            leading: None,
            light: None,
            below: None,
            keywords: SharedString::default(),
        }
    }

    fn with_leading(mut self, leading: impl IntoElement) -> Self {
        self.leading = Some(leading.into_any_element());
        self
    }

    fn with_light(mut self, light: impl IntoElement) -> Self {
        self.light = Some(light.into_any_element());
        self
    }

    fn with_below(mut self, below: impl IntoElement) -> Self {
        self.below = Some(below.into_any_element());
        self
    }

    fn with_keywords(mut self, keywords: impl Into<SharedString>) -> Self {
        self.keywords = keywords.into();
        self
    }
}

/// How often background fetching can run, in minutes; `None` is off.
const FETCH_INTERVALS: [Option<u64>; 5] = [None, Some(5), Some(15), Some(30), Some(60)];

fn interval_label(minutes: Option<u64>) -> String {
    match minutes {
        None => "Off".into(),
        Some(60) => "Every hour".into(),
        Some(minutes) => format!("Every {minutes} minutes"),
    }
}

pub struct SettingsView {
    store: Entity<Store>,
    app: AppHandle,
    /// The diff's settings change through it, as its own toggles do.
    detail: Entity<crate::detail::Detail>,
    search: Entity<TextInput>,
    page: Page,
    /// The shown project's settings as last read, or why they couldn't be; `None` while first
    /// read.
    project_settings: Option<Result<ProjectSettings, SharedString>>,
    name: Entity<TextInput>,
    editors: Vec<Program>,
    terminals: Vec<Program>,
    /// The command terminals opened here run, as typed until saved.
    terminal_command: Entity<TextInput>,
    /// A custom accent, as typed.
    accent_color: Entity<TextInput>,
    /// The commands "New terminal with command" offers, as typed until saved.
    launchers: launchers::Launchers,
    fetch_interval: Option<u64>,
    /// The desktop app opens this client at start: GitButler's `featureFlags.gpui`. `None`
    /// while first read, as the metrics are, and their switches aren't drawn until then: one
    /// drawn off first would slide over to what's read.
    open_at_start: Option<bool>,
    /// GitButler's apps send usage metrics, and error reports.
    usage_metrics: Option<bool>,
    error_reporting: Option<bool>,
    accounts: accounts::Accounts,
    ai: ai::Ai,
    keyboard: keyboard::Keyboard,
    /// How the last signing test went, while it applies to the project shown.
    signing: Option<Result<(), SharedString>>,
    /// How fetching and then pushing went in the last credentials test of the project shown,
    /// each `None` while it runs.
    credentials: Option<[Option<Result<(), SharedString>>; 2]>,
    /// The credentials test running: a new test or another project's settings drop it, so only
    /// its own results show.
    _credentials_test: Task<()>,
    app_links: Vec<Link>,
    /// Each listed project's row, and its Project page's link while it's shown.
    project_focus: HashMap<ProjectId, FocusHandle>,
    /// The shown project's Git page's link.
    project_git_focus: FocusHandle,
    /// The sidebar lists the projects not watched too.
    more: bool,
    /// What's opening or closing in the sidebar.
    folds: Folds<SidebarFold>,
    pages_scroll: ScrollHandle,
    cards_scroll: ScrollHandle,
    _subscriptions: Vec<Subscription>,
    _load: Task<()>,
}

impl EventEmitter<DismissEvent> for SettingsView {}

impl Focusable for SettingsView {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.search.focus_handle(cx)
    }
}

impl SettingsView {
    fn new(
        store: Entity<Store>,
        app: AppHandle,
        detail: Entity<crate::detail::Detail>,
        page: Page,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search = cx.new(|cx| TextInput::new("Search settings", false, cx));
        let name = cx.new(|cx| TextInput::new("Project name", false, cx));
        let command = store.read(cx).prefs.terminal_command.clone();
        let terminal_command = cx.new(|cx| {
            let mut input = TextInput::new("Command", false, cx);
            input.load(command, cx);
            input
        });
        let accent = store.read(cx).prefs.accent_color.clone();
        let accent_color = cx.new(|cx| {
            let mut input = TextInput::new("A colour, as #3b82f6", false, cx);
            input.load(accent, cx);
            input
        });
        let launchers = Self::launchers(&store, window, cx);
        let ai = ai::Ai::new(window, cx);
        let subscriptions = vec![
            cx.subscribe_in(&search, window, |this, search, event, _, cx| match event {
                InputEvent::Changed => {
                    // A search may match the AI page's rows, which load when needed.
                    if !search.read(cx).text().trim().is_empty() {
                        this.ensure_ai(cx);
                    }
                    cx.notify()
                }
                InputEvent::Cancel if search.read(cx).text().is_empty() => cx.emit(DismissEvent),
                InputEvent::Cancel => search.update(cx, |search, cx| search.set_text("", cx)),
                InputEvent::Submit => {}
            }),
            // The target and the project's name show what the store has.
            cx.observe(&store, |_, _, cx| cx.notify()),
            cx.subscribe_in(&name, window, |this, _, event, window, cx| match event {
                InputEvent::Submit => this.save_name(cx),
                InputEvent::Changed => cx.notify(),
                InputEvent::Cancel => {
                    this.reset_name(cx);
                    this.back_to_search(window, cx);
                }
            }),
            cx.subscribe_in(
                &terminal_command,
                window,
                |this, _, event, window, cx| match event {
                    InputEvent::Submit => {
                        this.save_terminal_command(cx);
                        this.back_to_search(window, cx);
                    }
                    InputEvent::Changed => {}
                    InputEvent::Cancel => {
                        this.reset_terminal_command(cx);
                        this.back_to_search(window, cx);
                    }
                },
            ),
            // The app takes on a custom accent as soon as the field holds a colour.
            cx.subscribe_in(
                &accent_color,
                window,
                |this, _, event, window, cx| match event {
                    InputEvent::Changed => this.save_accent_color(window, cx),
                    InputEvent::Submit => this.back_to_search(window, cx),
                    InputEvent::Cancel => {
                        this.reset_accent_color(cx);
                        this.back_to_search(window, cx);
                    }
                },
            ),
            // The command saves as the field's left, and as Settings closes with it focused.
            cx.on_blur(&terminal_command.focus_handle(cx), window, |this, _, cx| {
                this.save_terminal_command(cx)
            }),
            cx.on_release(|this, cx| this.save_terminal_command(cx)),
            cx.on_release(|this, cx| this.save_terminal_launchers(cx)),
        ];
        let unwatched = (page
            .project()
            .and_then(|project| store.read(cx).project(project)))
        .is_some_and(|entry| !entry.expanded);
        let mut view = Self {
            store,
            app,
            detail,
            search,
            page: Page::App(AppPage::General),
            project_settings: None,
            name,
            editors: Vec::new(),
            terminals: Vec::new(),
            terminal_command,
            accent_color,
            launchers,
            fetch_interval: None,
            open_at_start: None,
            usage_metrics: None,
            error_reporting: None,
            accounts: Default::default(),
            ai,
            keyboard: Default::default(),
            signing: None,
            credentials: None,
            _credentials_test: Task::ready(()),
            app_links: (AppPage::shown())
                .map(|page| Link::new(Page::App(page), cx))
                .collect(),
            project_focus: HashMap::new(),
            project_git_focus: cx.focus_handle().tab_stop(true),
            more: unwatched,
            folds: Folds::default(),
            pages_scroll: ScrollHandle::new(),
            cards_scroll: ScrollHandle::new(),
            _subscriptions: subscriptions,
            _load: Task::ready(()),
        };
        view.show_page(page, cx);
        view.load_accounts(cx);
        // A terminal may have installed `but` meanwhile.
        (view.store).update(cx, |store, cx| store.read_cli(cx));
        view.load_app_settings(cx);
        view
    }

    /// Read the app's settings shown here, as saved, which a change that failed left as
    /// they were.
    fn load_app_settings(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let loaded = crate::backend::run(|| {
                Ok((
                    backend::editors(),
                    backend::terminals(),
                    backend::fetch_interval(),
                    backend::opens_at_start(),
                    crate::backend::metrics::enabled(),
                ))
            })
            .await;
            if let Ok((editors, terminals, fetch_interval, open_at_start, (usage, errors))) = loaded
            {
                this.update(cx, |this, cx| {
                    this.editors = editors;
                    this.terminals = terminals;
                    this.fetch_interval = fetch_interval;
                    this.open_at_start = Some(open_at_start);
                    this.usage_metrics = Some(usage);
                    this.error_reporting = Some(errors);
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
    }

    fn error(&self, title: &str, err: anyhow::Error, cx: &mut App) {
        self.store
            .update(cx, |store, cx| store.failed(title.to_owned(), &err, cx));
    }

    /// Run `op` in the background, report it if it fails, then `reload` what it changed so
    /// the dialog shows the result.
    fn apply(
        &mut self,
        failed: &'static str,
        op: impl FnOnce() -> anyhow::Result<()> + Send + 'static,
        reload: fn(&mut Self, &mut Context<Self>),
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx| {
            let result = crate::backend::run(op).await;
            this.update(cx, |this, cx| {
                if let Err(err) = result {
                    this.error(failed, err, cx);
                }
                reload(this, cx);
            })
            .ok();
        })
        .detach();
    }

    /// The menu `items` makes from this view, open where `event` clicked once the update
    /// running now is over.
    fn open_menu(
        &self,
        event: &ClickEvent,
        items: impl FnOnce(&mut Self, &mut Context<Self>) -> Vec<MenuItem> + 'static,
        cx: &mut Context<Self>,
    ) {
        (self.app).open_menu(&cx.entity().downgrade(), event.position(), items, cx);
    }

    /// A select showing `label`, whose menu sets one of `options` through `set` and ticks
    /// the one `label` names.
    fn choice<T: Clone + 'static>(
        &self,
        id: &'static str,
        label: impl Into<SharedString>,
        options: impl IntoIterator<Item = (T, String)>,
        set: impl Fn(&mut Self, T, &mut Window, &mut Context<Self>) + Clone + 'static,
        cx: &Context<Self>,
    ) -> AnyElement {
        let label = label.into();
        let this = cx.entity().downgrade();
        let items: Vec<MenuItem> = options
            .into_iter()
            .map(|(value, option)| {
                let (this, set) = (this.clone(), set.clone());
                let ticked = option == *label;
                MenuItem::new(option, move |_, window, cx| {
                    (this.update(cx, |this, cx| set(this, value.clone(), window, cx))).ok();
                })
                .ticked(ticked)
            })
            .collect();
        select(id, label, Theme::get(cx))
            .on_click(move |event, _, cx| {
                let items = items.clone();
                (this.update(cx, |this, cx| this.open_menu(event, move |_, _| items, cx))).ok();
            })
            .into_any_element()
    }

    /// Where files and the project open.
    fn program_rows(&self, cx: &Context<Self>) -> Vec<Row> {
        let prefs = &self.store.read(cx).prefs;
        let name_of = |programs: &[Program], id: Option<&String>, unset: &str| {
            id.and_then(|id| programs.iter().find(|(p, _)| p == id))
                .map_or_else(|| unset.to_owned(), |(_, name)| name.clone())
        };
        let editor = name_of(&self.editors, prefs.editor.as_ref(), "Ask the first time");
        let terminal = name_of(&self.terminals, prefs.terminal.as_ref(), "Terminal");
        let editor = self.choice(
            "editor",
            editor,
            (self.editors.iter()).map(|(id, name)| (id.clone(), name.clone())),
            |this, id: String, _, cx| {
                this.store
                    .update(cx, |store, cx| store.set_prefs(|p| p.editor = Some(id), cx));
            },
            cx,
        );
        let terminal = self.choice(
            "terminal",
            terminal,
            (self.terminals.iter()).map(|(id, name)| (id.clone(), name.clone())),
            |this, id: String, _, cx| {
                this.store.update(cx, |store, cx| {
                    store.set_prefs(|p| p.terminal = Some(id), cx)
                });
            },
            cx,
        );
        vec![
            Row::new(
                "Editor",
                "Where \"Open in editor\" opens files, at the line you're on.",
                editor,
            ),
            Row::new(
                "Terminal",
                "Where \"Open in terminal\" opens the project.",
                terminal,
            ),
        ]
    }

    /// What terminals opened here start, with the command they run under it while it's picked.
    fn terminal_run_row(&self, window: &Window, cx: &Context<Self>) -> Row {
        let prefs = &self.store.read(cx).prefs;
        let store = self.store.clone();
        let runs = segmented(
            "terminal-runs",
            [
                (TerminalRuns::LoginShell, "Login shell"),
                (TerminalRuns::Command, "Custom command"),
            ],
            prefs.terminal_runs,
            move |runs, _, cx| {
                store.update(cx, |store, cx| {
                    store.set_prefs(|p| p.terminal_runs = runs, cx)
                });
            },
            Theme::get(cx),
        );
        let row = Row::new(
            "New terminals run",
            "What terminals opened here start. A command runs through your shell, and its \
             terminal closes when it exits.",
            runs,
        )
        .with_keywords("shell command");
        if prefs.terminal_runs != TerminalRuns::Command {
            return row;
        }
        let focused = self.terminal_command.focus_handle(cx).is_focused(window);
        row.with_below(field(&self.terminal_command, focused, Theme::get(cx)))
    }

    /// Whether closing a terminal asks first.
    fn terminal_close_row(&self, cx: &Context<Self>) -> Row {
        Row::new(
            "Confirm closing terminals",
            "",
            self.pref_switch(
                "confirm-terminal-close",
                self.store.read(cx).prefs.confirm_terminal_close,
                |p| p.confirm_terminal_close ^= true,
                cx,
            ),
        )
        .with_keywords("ask prompt warning shell tile")
    }

    fn screen_reader_row(&self, cx: &Context<Self>) -> Row {
        Row::new(
            "Screen reader support",
            "Lets VoiceOver and other screen readers read the app. Takes effect when the app next \
             starts. On a Mac with a Touch Bar, closing a window with this on can crash the app.",
            self.pref_switch(
                "screen-reader",
                self.store.read(cx).prefs.screen_reader,
                |p| p.screen_reader ^= true,
                cx,
            ),
        )
        .with_keywords("accessibility a11y voiceover")
    }

    /// The look: a preset, then the accent, ground, corners and density it's made of or set
    /// apart.
    fn look_rows(&self, window: &Window, cx: &Context<Self>) -> Vec<Row> {
        let theme = Theme::get(cx);
        let prefs = &self.store.read(cx).prefs;
        let own_colours = theme.own_colours();
        let colours_note = "Only in GitButler's colours: a theme brings its own.";
        let (store, app) = (self.store.clone(), self.app.clone());
        let presets: Vec<_> = crate::theme::presets()
            .map(|(name, corners, density)| (Some((corners, density)), name))
            .collect();
        let current = (crate::theme::presets())
            .any(|(_, c, d)| (c, d) == (prefs.corners, prefs.density))
            .then_some((prefs.corners, prefs.density));
        let preset = segmented(
            "preset",
            presets,
            current,
            {
                let (store, app) = (store.clone(), app.clone());
                move |picked: Option<(Corners, Density)>, window, cx| {
                    let Some((corners, density)) = picked else {
                        return;
                    };
                    store.update(cx, |store, cx| {
                        store.set_prefs(
                            |p| {
                                p.corners = corners;
                                p.density = density;
                            },
                            cx,
                        )
                    });
                    app_look(&app, window, cx);
                }
            },
            theme,
        );
        let accent = segmented(
            "accent",
            [
                (Accent::Teal, "Teal"),
                (Accent::Blue, "Blue"),
                (Accent::Purple, "Purple"),
                (Accent::Custom, "Custom"),
            ],
            prefs.accent,
            {
                let (store, app) = (store.clone(), app.clone());
                move |accent, window, cx| {
                    store.update(cx, |store, cx| store.set_prefs(|p| p.accent = accent, cx));
                    app_look(&app, window, cx);
                }
            },
            theme,
        );
        let ground = segmented(
            "ground",
            [
                (Ground::Gray, "Gray"),
                (Ground::Slate, "Slate"),
                (Ground::Sage, "Sage"),
                (Ground::Sand, "Sand"),
            ],
            prefs.ground,
            {
                let (store, app) = (store.clone(), app.clone());
                move |ground, window, cx| {
                    store.update(cx, |store, cx| store.set_prefs(|p| p.ground = ground, cx));
                    app_look(&app, window, cx);
                }
            },
            theme,
        );
        let corners = segmented(
            "corners",
            [
                (Corners::Sharp, "Sharp"),
                (Corners::Soft, "Soft"),
                (Corners::Round, "Round"),
            ],
            prefs.corners,
            {
                let (store, app) = (store.clone(), app.clone());
                move |corners, window, cx| {
                    store.update(cx, |store, cx| store.set_prefs(|p| p.corners = corners, cx));
                    app_look(&app, window, cx);
                }
            },
            theme,
        );
        let density = segmented(
            "density",
            [
                (Density::Compact, "Compact"),
                (Density::Balanced, "Balanced"),
                (Density::Spacious, "Spacious"),
            ],
            prefs.density,
            move |density, window, cx| {
                store.update(cx, |store, cx| store.set_prefs(|p| p.density = density, cx));
                app_look(&app, window, cx);
            },
            theme,
        );
        let mut accent = Row::new(
            "Accent",
            match own_colours {
                true => {
                    "The colour of primary buttons, ticks and what's picked out. Custom takes any \
                     colour, set so text on it still reads."
                }
                false => colours_note,
            },
            accent,
        )
        .with_keywords("color colour theme primary");
        if prefs.accent == Accent::Custom {
            let focused = self.accent_color.focus_handle(cx).is_focused(window);
            accent = accent.with_below(field(&self.accent_color, focused, theme));
        }
        vec![
            Row::new(
                "Preset",
                "Corners and density together. Changing either makes the look your own.",
                preset,
            )
            .with_keywords("style theme look"),
            accent,
            Row::new(
                "Ground",
                match own_colours {
                    true => "The gray everything sits on: neutral, or a touch cool, green or warm.",
                    false => colours_note,
                },
                ground,
            )
            .with_keywords("background gray grey neutral tint theme"),
            Row::new(
                "Corners",
                "How round buttons, cards and popovers are.",
                corners,
            )
            .with_keywords("radius rounded"),
            Row::new(
                "Density",
                "How tall buttons and controls are, and the room beside their labels.",
                density,
            )
            .with_keywords("compact spacious size height"),
        ]
    }

    /// Keep the custom accent as typed once it's a colour, and draw the app in it.
    fn save_accent_color(&self, window: &mut Window, cx: &mut Context<Self>) {
        let color = self.accent_color.read(cx).text().trim().to_owned();
        if crate::theme::parse_hex(&color).is_none()
            || color == self.store.read(cx).prefs.accent_color
        {
            return;
        }
        (self.store).update(cx, |store, cx| {
            store.set_prefs(|p| p.accent_color = color, cx)
        });
        app_look(&self.app, window, cx);
    }

    fn reset_accent_color(&mut self, cx: &mut Context<Self>) {
        let color = self.store.read(cx).prefs.accent_color.clone();
        (self.accent_color).update(cx, |input, cx| input.set_text(color, cx));
    }

    /// Save the command as typed, unless it's what's saved already.
    fn save_terminal_command(&self, cx: &mut App) {
        let command = self.terminal_command.read(cx).text().trim().to_owned();
        if command == self.store.read(cx).prefs.terminal_command {
            return;
        }
        (self.store).update(cx, |store, cx| {
            store.set_prefs(|p| p.terminal_command = command, cx)
        });
    }

    fn reset_terminal_command(&mut self, cx: &mut Context<Self>) {
        let command = self.store.read(cx).prefs.terminal_command.clone();
        (self.terminal_command).update(cx, |input, cx| input.set_text(command, cx));
    }

    /// The theme, then how diffs show.
    fn appearance_cards(&self, cx: &Context<Self>) -> Vec<Card> {
        let theme = Theme::get(cx);
        let prefs = &self.store.read(cx).prefs;
        let (store, app) = (self.store.clone(), self.app.clone());
        let appearance = segmented(
            "appearance",
            [
                (Appearance::System, "System"),
                (Appearance::Light, "Light"),
                (Appearance::Dark, "Dark"),
            ],
            prefs.appearance,
            move |choice, window, cx| {
                store.update(cx, |store, cx| {
                    store.set_prefs(|prefs| prefs.appearance = choice, cx)
                });
                app.update_later(window, cx, |app, window, cx| {
                    app.apply_appearance(window, cx)
                });
            },
            theme,
        );
        let detail = self.detail.clone();
        let code = segmented(
            "code",
            [
                (CodeSize::Small, "Small"),
                (CodeSize::Medium, "Medium"),
                (CodeSize::Large, "Large"),
            ],
            prefs.code_size,
            move |size, _, cx| {
                detail.update(cx, |detail, cx| detail.set_code_size(size, cx));
            },
            theme,
        );
        let appearance = Row::new(
            "Appearance",
            "Match the system's light or dark mode, or always use one theme.",
            appearance,
        );
        let scheme_select = |shade: Shade| {
            let (id, name) = match shade {
                Shade::Light => ("light-scheme", "Light"),
                Shade::Dark => ("dark-scheme", "Dark"),
            };
            let app = self.app.clone();
            let label = prefs.scheme(shade).label().to_owned();
            let scheme = select(id, label.clone(), theme)
                .aria_label(format!("{name} theme {label}"))
                .on_click(move |_, window, cx| {
                    app.update_later(window, cx, move |app, window, cx| {
                        app.pick_color_scheme(shade, window, cx)
                    })
                });
            h_flex()
                .gap(dp(8.))
                .child(
                    div()
                        .text_13()
                        .text_color(theme.muted_foreground)
                        .child(name),
                )
                .child(scheme)
        };
        let schemes = Row::new(
            "Theme",
            "The colours the app and its terminals use in light and in dark mode.",
            v_flex()
                .items_end()
                .gap(dp(8.))
                .child(scheme_select(Shade::Light))
                .child(scheme_select(Shade::Dark)),
        )
        .with_keywords("colour color scheme ghostty light dark");
        let percent = |scale: UiScale| format!("{}%", scale.percent());
        let size = self.choice(
            "ui-scale",
            percent(prefs.ui_scale),
            UiScale::STEPS.map(|scale| (scale, percent(scale))),
            |this, scale, window, cx| {
                (this.app).update_later(window, cx, move |app, _, cx| app.set_ui_scale(scale, cx))
            },
            cx,
        );
        let size = Row::new(
            "Interface size",
            crate::ui::keys_text(
                "How large everything draws, as a browser zooms. ⌘+ and ⌘− step it, ⌘0 puts it back.",
            ),
            size,
        );
        let app = self.app.clone();
        let diff_font = (prefs.diff_font.clone()).unwrap_or_else(|| theme.mono_font.to_string());
        let diff_font = select("diff-font", diff_font, theme).on_click(move |_, window, cx| {
            app.update_later(window, cx, |app, window, cx| app.pick_diff_font(window, cx))
        });
        let status_bar = self.status_bar_row(cx);
        let terminal_overview = self.terminal_overview_row(cx);
        let focus_outline = Row::new(
            "Outline what has the keys",
            "The card or pane your typing goes to has a darker edge.",
            self.pref_switch(
                "focus-outline",
                prefs.focus_outline,
                |p| p.focus_outline ^= true,
                cx,
            ),
        )
        .with_keywords("focus border ring edge");
        let navigator_place = self.navigator_place_row(cx);
        let app = self.app.clone();
        let mut diff = vec![
            Row::new("Code size", "How large code shows in diffs.", code),
            Row::new("Font", "The font of code in diffs.", diff_font),
            Row::new(
                "Font ligatures",
                "Code joins pairs of characters like != and == into one symbol, if the font has them.",
                self.pref_switch("ligatures", prefs.ligatures, |p| p.ligatures ^= true, cx)
                    .on_click(move |_, window, cx| {
                        app.update_later(window, cx, |app, window, cx| {
                            app.apply_appearance(window, cx)
                        })
                    }),
            ),
            Row::new(
                "Wrap long lines",
                crate::ui::keys_text(&format!(
                    "Diff lines wider than the pane continue on the next row.{}",
                    keys_in_diff(&crate::detail::ToggleWrap, "turns it on and off", cx)
                )),
                switch("wrap", prefs.wrap, theme)
                    .large()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.detail.update(cx, |detail, cx| detail.toggle_wrap(cx));
                    })),
            ),
            Row::new(
                "Side by side",
                crate::ui::keys_text(&format!(
                    "Diffs show the old lines beside the new ones.{}",
                    keys_in_diff(&crate::detail::ToggleSplit, "switches", cx)
                )),
                switch("split", prefs.split, theme)
                    .large()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.detail.update(cx, |detail, cx| detail.toggle_split(cx));
                    })),
            ),
            Row::new(
                "Semantic context",
                "Each hunk's box names the function or type it changes, and a short one shows \
                 whole around it. deltoids reads it from the code with tree-sitter, for Rust, \
                 TypeScript, JavaScript, Python, Go and 15 other languages, though not Svelte. \
                 Off, diffs skip reading it, and load a little faster.",
                switch("semantic", !prefs.no_semantic_context, theme)
                    .large()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.detail.update(cx, |detail, cx| {
                            detail
                                .set_semantic_context(|prefs| prefs.no_semantic_context ^= true, cx)
                        });
                    })),
            ),
        ];
        diff.splice(
            5..5,
            [self.single_file_row(cx)]
                .into_iter()
                .chain(self.diff_layout_rows(cx)),
        );
        if !prefs.no_semantic_context {
            let detail = self.detail.clone();
            let scope = segmented(
                "scope",
                [
                    (ScopeLines::Short, "20 lines"),
                    (ScopeLines::Medium, "50 lines"),
                    (ScopeLines::Long, "200 lines"),
                ],
                prefs.whole_scopes,
                move |lines, _, cx| {
                    detail.update(cx, |detail, cx| {
                        detail.set_semantic_context(|prefs| prefs.whole_scopes = lines, cx)
                    });
                },
                theme,
            );
            diff.push(Row::new(
                "Whole scopes up to",
                "The most unchanged lines a function or type may add around its hunks to show \
                 whole. A longer one keeps three lines of context.",
                scope,
            ));
        }
        let navigator = vec![
            Row::new(
                "Show branches' commits",
                crate::ui::keys_text(
                    "Branches in the navigator start with their commits listed. Off, each starts \
                     folded to one row, which ↩ or its chevron opens.",
                ),
                self.pref_switch(
                    "branches-open",
                    !prefs.branches_start_folded,
                    |p| p.branches_start_folded ^= true,
                    cx,
                ),
            ),
            Row::new(
                "Show all of a branch's commits",
                "An open branch in the navigator lists every commit it has. Off, it lists the \
                 first eight, then how many more, which a click lists too.",
                self.pref_switch(
                    "all-branch-commits",
                    prefs.all_branch_commits,
                    |p| p.all_branch_commits ^= true,
                    cx,
                ),
            ),
            Row::new(
                "Open branches on click",
                "Clicking a branch in the navigator lists its commits too, and folds the ones the \
                 last click listed. Off, a click only selects it.",
                self.pref_switch(
                    "branch-click-opens",
                    prefs.click_opens_branch,
                    |p| p.click_opens_branch ^= true,
                    cx,
                ),
            ),
            Row::new(
                "Worktrees go inactive after",
                "A linked worktree with nothing uncommitted folds away after the others once \
                 it's gone this long without a commit or checkout.",
                self.choice(
                    "inactive-after",
                    prefs.inactive_after.label(),
                    InactiveAfter::ALL.map(|after| (after, after.label().to_owned())),
                    |this, after, _, cx| {
                        this.store
                            .update(cx, |store, cx| store.set_inactive_after(after, cx))
                    },
                    cx,
                ),
            )
            .with_keywords("stale"),
        ];
        let folder_stops = Row::new(
            "Step through folders",
            crate::ui::keys_text(
                "↑ and ↓, or j and k, stop on a file tree's folders too, showing what changed in \
                 each, and the fold keys fold and unfold them. Off, they go from file to file.",
            ),
            self.pref_switch(
                "folder-stops",
                prefs.folder_stops,
                |p| p.folder_stops ^= true,
                cx,
            ),
        );
        let text_label = |size: Option<u8>| match size {
            Some(size) => format!("{size} pt"),
            None => "As Ghostty's".to_owned(),
        };
        let sizes = std::iter::once(None).chain((9..=28).map(Some));
        let terminal_text = self.choice(
            "terminal-text",
            text_label(prefs.terminal_text),
            sizes.map(|size| (size, text_label(size))),
            |this, size, _, cx| {
                (this.store).update(cx, |store, cx| store.set_terminal_text(size, cx))
            },
            cx,
        );
        let terminal_text = Row::new(
            "Text size",
            "How large text shows in terminals opened here. Their colours follow the colour scheme.",
            terminal_text,
        );
        let app = self.app.clone();
        let terminal_font = (prefs.terminal_font.clone()).unwrap_or_else(|| "As Ghostty's".into());
        let terminal_font =
            select("terminal-font", terminal_font, theme).on_click(move |_, window, cx| {
                app.update_later(window, cx, |app, window, cx| {
                    app.pick_terminal_font(window, cx)
                })
            });
        let terminal_font = Row::new(
            "Font",
            "The font of terminals opened here. As Ghostty's follows your Ghostty config.",
            terminal_font,
        );
        vec![
            Card::new(
                None,
                vec![
                    appearance,
                    schemes,
                    size,
                    navigator_place,
                    status_bar,
                    terminal_overview,
                    focus_outline,
                ],
            ),
            Card::new(Some("Navigator"), navigator),
            Card::new(Some("File list"), vec![folder_stops]),
            Card::new(Some("Diff"), diff),
            Card::new(Some("Terminal"), vec![terminal_font, terminal_text]),
        ]
    }

    fn fetch_row(&self, cx: &Context<Self>) -> Row {
        let control = self.choice(
            "fetch",
            interval_label(self.fetch_interval),
            FETCH_INTERVALS.map(|minutes| (minutes, interval_label(minutes))),
            |this, minutes: Option<u64>, _, cx| {
                this.fetch_interval = minutes;
                cx.notify();
                this.apply(
                    "Couldn't change how often to fetch",
                    move || backend::set_fetch_interval(minutes),
                    Self::load_app_settings,
                    cx,
                );
            },
            cx,
        );
        Row::new(
            "Fetch automatically",
            "Keeps the target and each branch's remote current, for every expanded project. \
             GitButler's other apps share this.",
            control,
        )
    }

    fn merged_worktrees_row(&self, cx: &Context<Self>) -> Row {
        Row::new(
            "Merged worktrees",
            "When an update finds a linked worktree's branch merged, archive the worktree or \
             delete its folder, closing its terminals. One with uncommitted files is left alone.",
            self.choice(
                "merged-worktrees",
                self.store.read(cx).prefs.merged_worktrees.label(),
                MergedWorktrees::ALL.map(|merged| (merged, merged.label().to_owned())),
                |this, merged, _, cx| {
                    this.store.update(cx, |store, cx| {
                        store.set_prefs(|prefs| prefs.merged_worktrees = merged, cx)
                    })
                },
                cx,
            ),
        )
        .with_keywords("archive delete clean up")
    }

    fn composer_row(&self, cx: &Context<Self>) -> Row {
        Row::new(
            "Start commits with nothing checked",
            "The commit box opens with every file unchecked, and you check the ones that go \
             in. Off, they all start checked.",
            self.pref_switch(
                "composer-starts-unchecked",
                self.store.read(cx).prefs.composer_starts_unchecked,
                |p| p.composer_starts_unchecked ^= true,
                cx,
            ),
        )
        .with_keywords("selected unselected staging auto-select default files")
    }

    /// A switch for one of this app's own preferences, which a click turns over with `flip`.
    fn pref_switch(
        &self,
        id: &'static str,
        on: bool,
        flip: fn(&mut Prefs),
        cx: &Context<Self>,
    ) -> Switch {
        switch(id, on, Theme::get(cx))
            .large()
            .on_click(cx.listener(move |this, _, _, cx| {
                this.store.update(cx, |store, cx| store.set_prefs(flip, cx))
            }))
    }

    /// A switch's click for one of GitButler's settings, which this view holds in `value` once
    /// read: it shows the change at once, saves it with `save`, then `reload`s what was saved.
    fn toggle_saved(
        value: fn(&mut Self) -> Option<&mut bool>,
        failed: &'static str,
        save: fn(bool) -> anyhow::Result<()>,
        reload: fn(&mut Self, &mut Context<Self>),
        cx: &Context<Self>,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
        cx.listener(move |this, _, _, cx| {
            // Its switch is drawn only once it's read.
            let Some(value) = value(this) else { return };
            *value ^= true;
            let on = *value;
            cx.notify();
            this.apply(failed, move || save(on), reload, cx);
        })
    }

    /// Nothing until it's read.
    fn start_row(&self, cx: &Context<Self>) -> Option<Row> {
        let start = switch("open-at-start", self.open_at_start?, Theme::get(cx))
            .large()
            .on_click(Self::toggle_saved(
                |this| this.open_at_start.as_mut(),
                "Couldn't change what opens at start",
                backend::set_opens_at_start,
                Self::load_app_settings,
                cx,
            ));
        Some(Row::new(
            "Open this app at start",
            "GitButler opens this app rather than its web app when it starts, as \
             featureFlags.gpui in its settings.json says. Starting it with --gpui opens this app \
             either way.",
            start,
        ))
    }

    fn briefs_row(&self, cx: &Context<Self>) -> Row {
        let on = self.store.read(cx).briefs;
        let flip = cx.listener(move |this, _, _, cx| {
            this.store.update(cx, |store, cx| {
                store.briefs = !on;
                cx.notify();
            });
            this.apply(
                "Couldn't change briefs",
                move || backend::set_briefs(!on),
                // What was saved, which a failure leaves as it was.
                |this, cx| {
                    let on = backend::briefs();
                    this.store.update(cx, |store, cx| {
                        store.briefs = on;
                        cx.notify();
                    });
                },
                cx,
            );
        });
        Row::new(
            "Briefs",
            "Show the brief about a branch on a tab of its page. Every few minutes, open projects \
             ask GitButler's server about their newest branches, by the repository's address and \
             the branches' names and commits.",
            switch("briefs", on, Theme::get(cx)).large().on_click(flip),
        )
    }

    fn single_file_row(&self, cx: &Context<Self>) -> Row {
        let on = self.store.read(cx).single_file_diff;
        let flip = cx.listener(move |this, _, _, cx| {
            this.store.update(cx, |store, cx| {
                store.single_file_diff = !on;
                cx.notify();
            });
            this.apply(
                "Couldn't change the single file diff",
                move || backend::set_single_file_diff(!on),
                // What was saved, which a failure leaves as it was.
                |this, cx| {
                    let on = backend::single_file_diff();
                    this.store.update(cx, |store, cx| {
                        store.single_file_diff = on;
                        cx.notify();
                    });
                },
                cx,
            );
        });
        Row::new(
            "Single file diff",
            "The diff shows only the file selected in the file list, filling the pane, with \
             its changed lines marked beside the scrollbar. The file list stays beside it.",
            switch("single-file-diff", on, Theme::get(cx))
                .large()
                .on_click(flip),
        )
        .with_keywords("all-in-one one file at a time per screen")
    }

    /// Whether the navigator goes beside the panes or across the window's top.
    fn navigator_place_row(&self, cx: &Context<Self>) -> Row {
        let store = self.store.clone();
        let place = self.store.read(cx).prefs.navigator_place;
        let pick = move |place, _: &mut Window, cx: &mut App| {
            store.update(cx, |store, cx| {
                store.set_prefs(|prefs| prefs.navigator_place = place, cx)
            })
        };
        Row::new(
            "Navigator position",
            "Across the top, each project is a tab, and pointing at one shows what's in it.",
            segmented(
                "navigator-place",
                [(NavigatorPlace::Side, "Side"), (NavigatorPlace::Top, "Top")],
                place,
                pick,
                Theme::get(cx),
            ),
        )
        .with_keywords("sidebar tabs horizontal layout")
    }

    /// The terminal overview's switch, on while it shows.
    fn terminal_overview_row(&self, cx: &Context<Self>) -> Row {
        let shown = !self.store.read(cx).prefs.hide_terminal_overview;
        Row::new(
            "Show terminal overview",
            "Every terminal open, on every project, under the navigator.",
            self.pref_switch(
                "terminal-overview",
                shown,
                |p| p.hide_terminal_overview ^= true,
                cx,
            ),
        )
        .with_keywords("agents status sidebar panel")
    }

    /// The status bar's switch, on while it shows.
    fn status_bar_row(&self, cx: &Context<Self>) -> Row {
        let shown = !self.store.read(cx).prefs.hide_status_bar;
        Row::new(
            "Show status bar",
            "The bar along the window's bottom, with what's under way and the keys for it.",
            self.pref_switch("status-bar", shown, |p| p.hide_status_bar ^= true, cx),
        )
        .with_keywords("minimal compact footer hide")
    }

    /// Where the messages go and which controls the diff draws.
    fn diff_layout_rows(&self, cx: &Context<Self>) -> [Row; 3] {
        let prefs = &self.store.read(cx).prefs;
        [
            Row::new(
                "Commit messages in the diff",
                "Commit and branch pages list their messages above the files in place of \
                 their headers, and uncommitted changes go without theirs.",
                self.pref_switch(
                    "messages-in-diff",
                    prefs.messages_in_diff,
                    |p| p.messages_in_diff ^= true,
                    cx,
                ),
            )
            .with_keywords("minimal compact header"),
            Row::new(
                "Show full commit messages",
                "Commit pages start with the whole message open under its title. Off, they show \
                 the title, and the button beside it opens the rest.",
                self.pref_switch(
                    "full-messages",
                    prefs.full_messages,
                    |p| p.full_messages ^= true,
                    cx,
                ),
            )
            .with_keywords("body description expand"),
            Row::new(
                "Show diff controls",
                "The bar over the diff, and the line counts and buttons in file headers. Off, \
                 keys and menus still have them.",
                self.pref_switch(
                    "diff-controls",
                    !prefs.hide_diff_controls,
                    |p| p.hide_diff_controls ^= true,
                    cx,
                ),
            )
            .with_keywords("minimal compact toolbar hide"),
        ]
    }

    fn fps_row(&self, cx: &Context<Self>) -> Row {
        let on = self.store.read(cx).prefs.show_fps;
        Row::new(
            "Show FPS",
            "The frames drawn in the last second, in the window's top right corner. When a \
             frame of the last three seconds was much slower, its pace shows beside them in \
             amber, and a graph before them shows how long each frame of those seconds took. \
             While it shows, the window draws every frame it can, so a slow view brings \
             them down.",
            self.pref_switch("show-fps", on, |p| p.show_fps ^= true, cx),
        )
        .with_keywords("frames per second performance")
    }

    fn menu_bar_row(&self, cx: &Context<Self>) -> Row {
        let on = self.store.read(cx).prefs.menu_bar_everywhere;
        Row::new(
            "Draw the menu bar",
            "The menu bar the app draws on Windows and Linux, a button in the window's top left \
             corner that opens the menus, drawn here too, to try it.",
            self.pref_switch(
                "menu-bar-everywhere",
                on,
                |p| p.menu_bar_everywhere ^= true,
                cx,
            ),
        )
        .with_keywords("menus windows linux")
    }

    /// How dragging a tile by its bar feels, each a few values to try, for this run of the
    /// app.
    fn tile_drag_rows(&self, cx: &Context<Self>) -> Vec<Row> {
        vec![
            self.tile_drag_row(
                ("tile-lift", "Lift"),
                "How far the pointer moves before the tile comes off.",
                |f| &mut f.lift,
                [
                    (2., "2px"),
                    (4., "4px"),
                    (8., "8px"),
                    (12., "12px"),
                    (20., "20px"),
                ],
                cx,
            ),
            self.tile_drag_row(
                ("tile-wait", "Wait"),
                "How long the pointer rests over a place before the other tiles make room.",
                |f| &mut f.wait,
                [
                    (0., "0ms"),
                    (50., "50ms"),
                    (100., "100ms"),
                    (200., "200ms"),
                    (350., "350ms"),
                ],
                cx,
            ),
            self.tile_drag_row(
                ("tile-bar", "Bar zone"),
                "How far down a tile its bar's row reaches, where a tile dragged onto it lands \
                 beside it or in its place, rather than above or below it.",
                |f| &mut f.bar,
                [
                    (32., "32px"),
                    (48., "48px"),
                    (64., "64px"),
                    (96., "96px"),
                    (128., "128px"),
                ],
                cx,
            ),
            self.tile_drag_row(
                ("tile-edge", "Edge zone"),
                "How far in from the left and bottom of all the tiles the pointer lands one along \
                 that side.",
                |f| &mut f.edge,
                [
                    (16., "16px"),
                    (24., "24px"),
                    (32., "32px"),
                    (48., "48px"),
                    (64., "64px"),
                ],
                cx,
            ),
            self.tile_drag_row(
                ("tile-right-edge", "Right edge zone"),
                "How far in from the right of all the tiles the pointer lands one along it.",
                |f| &mut f.right_edge,
                [
                    (32., "32px"),
                    (64., "64px"),
                    (96., "96px"),
                    (128., "128px"),
                    (192., "192px"),
                ],
                cx,
            ),
            self.tile_drag_row(
                ("tile-reflow", "Reflow"),
                "How long the other tiles take to move out of the way.",
                |f| &mut f.reflow,
                [
                    (80., "80ms"),
                    (110., "110ms"),
                    (150., "150ms"),
                    (220., "220ms"),
                    (400., "400ms"),
                ],
                cx,
            ),
            self.tile_drag_row(
                ("tile-resize", "Resize"),
                "How long the dragged tile takes to grow or shrink to the room it'd land in.",
                |f| &mut f.resize,
                [
                    (0., "0ms"),
                    (80., "80ms"),
                    (110., "110ms"),
                    (150., "150ms"),
                    (250., "250ms"),
                ],
                cx,
            ),
            self.tile_drag_row(
                ("tile-row-zone", "Row zone"),
                "How far in from the left and right of all the tiles a row dragged from the \
                 navigator lands as a tile.",
                |f| &mut f.row_zone,
                [
                    (48., "48px"),
                    (64., "64px"),
                    (96., "96px"),
                    (128., "128px"),
                    (192., "192px"),
                ],
                cx,
            ),
            self.tile_drag_row(
                ("tile-row-wait", "Row wait"),
                "How long a row rests in one of those zones before its tile starts to slide in.",
                |f| &mut f.row_wait,
                [
                    (0., "0ms"),
                    (80., "80ms"),
                    (150., "150ms"),
                    (250., "250ms"),
                    (400., "400ms"),
                ],
                cx,
            ),
            self.tile_drag_row(
                ("tile-row-peek", "Row peek"),
                "How far a row's tile slides in while it's held there.",
                |f| &mut f.row_peek,
                [
                    (32., "32px"),
                    (48., "48px"),
                    (64., "64px"),
                    (96., "96px"),
                    (128., "128px"),
                ],
                cx,
            ),
        ]
    }

    /// A row picking one of `choices` for the `field` of how dragging a tile feels.
    fn tile_drag_row(
        &self,
        (id, title): (&str, &'static str),
        about: &'static str,
        field: fn(&mut TileDragFeel) -> &mut f32,
        choices: [(f32, &'static str); 5],
        cx: &Context<Self>,
    ) -> Row {
        let mut feel = self.store.read(cx).tile_drag_feel;
        let current = *field(&mut feel);
        let store = self.store.clone();
        let pick = move |value, _: &mut Window, cx: &mut App| {
            store.update(cx, |store, cx| {
                *field(&mut store.tile_drag_feel) = value;
                cx.notify();
            })
        };
        Row::new(
            title,
            about,
            segmented(id, choices, current, pick, Theme::get(cx)),
        )
        .with_keywords("tile drag split")
    }

    /// Escape in a field puts it back and goes to the search box, where Escape closes.
    fn back_to_search(&self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.search.focus_handle(cx), cx);
    }

    fn page_cards(&self, page: &Page, window: &Window, cx: &Context<Self>) -> Vec<Card> {
        let cards = match page {
            Page::App(AppPage::General) => vec![
                Card::new(
                    None,
                    vec![self.gitbutler_row(window, cx), self.mesh_row(cx)],
                ),
                Card::new(None, self.program_rows(cx)),
                Card::new(
                    None,
                    vec![
                        self.terminal_run_row(window, cx),
                        self.terminal_launchers_row(window, cx),
                        self.terminal_close_row(cx),
                    ],
                ),
                // Only once it's been looked for, which only macOS does.
                Card::new(None, self.cli_row(cx).into_iter().collect()),
                Card::new(Some("Accessibility"), vec![self.screen_reader_row(cx)]),
                // Last, out of the way, as the desktop app keeps it on a page of its own.
                Card::new(Some("Metrics"), self.metrics_rows(cx)),
            ],
            Page::App(AppPage::Appearance) => self.appearance_cards(cx),
            Page::App(AppPage::Keyboard) => self.keyboard_cards(cx),
            Page::App(AppPage::Ai) => vec![Card::new(None, self.ai_rows(window, cx))],
            Page::App(AppPage::Git) => vec![
                Card::new(None, vec![self.fetch_row(cx)]),
                Card::new(Some("Commits"), vec![self.composer_row(cx)]),
                Card::new(Some("Worktrees"), vec![self.merged_worktrees_row(cx)]),
            ],
            Page::App(AppPage::Integrations) => self.integration_cards(window, cx),
            Page::App(AppPage::Experimental) => {
                // Only where the desktop app's binary has this client built in.
                let start = cx
                    .has_global::<crate::Embedded>()
                    .then(|| self.start_row(cx))
                    .flatten();
                vec![Card::new(
                    None,
                    start.into_iter().chain([self.briefs_row(cx)]).collect(),
                )]
            }
            Page::App(AppPage::Developer) => vec![
                Card::new(None, vec![self.fps_row(cx), self.menu_bar_row(cx)]),
                // Here while it's worked out; other builds draw the default look (`theme_for`).
                Card::new(Some("Look"), self.look_rows(window, cx)),
                Card::new(Some("Tile dragging"), self.tile_drag_rows(cx)),
            ],
            Page::Project(project, page) => self.project_cards(project, *page, window, cx),
        };
        // Nothing for a card with no rows yet, as before what it shows has loaded.
        cards
            .into_iter()
            .filter(|card| !card.rows.is_empty())
            .collect()
    }

    fn listed_projects(&self, cx: &App) -> Listed {
        let query = self.search.read(cx).text().trim().to_lowercase();
        let mut projects: Vec<(&ProjectEntry, String)> = (self.store.read(cx).projects.iter())
            .map(|entry| (entry, entry.project.name.to_lowercase()))
            .filter(|(_, name)| query.split_whitespace().all(|word| name.contains(word)))
            .collect();
        projects.sort_by(|(_, a), (_, b)| a.cmp(b));
        let (watched, unwatched): (Vec<_>, Vec<_>) =
            (projects.into_iter().map(|(entry, _)| entry)).partition(|entry| entry.expanded);
        let all = unwatched.len();
        let more = self.folds.shows(&SidebarFold::Unwatched, self.more);
        let unwatched: Vec<ProjectId> = (unwatched.into_iter())
            .filter(|entry| more || !query.is_empty() || self.page.project() == Some(&entry.id))
            .map(|entry| entry.id.clone())
            .collect();
        Listed {
            watched: watched.into_iter().map(|entry| entry.id.clone()).collect(),
            hidden: all - unwatched.len(),
            unwatched,
        }
    }

    /// The links in the sidebar, in its order: the app's pages, then each listed project's
    /// row, which is its Project page's link, and the shown project's Git page.
    fn links(&self, cx: &App) -> Vec<Link> {
        let listed = self.listed_projects(cx);
        let projects = listed.iter().cloned().flat_map(|project| {
            let row = (self.project_focus.get(&project)).map(|focus| Link {
                page: Page::Project(project.clone(), ProjectPage::Project),
                focus: focus.clone(),
            });
            let git = (self.page.project() == Some(&project)).then(|| Link {
                page: Page::Project(project, ProjectPage::Git),
                focus: self.project_git_focus.clone(),
            });
            row.into_iter().chain(git)
        });
        self.app_links.iter().cloned().chain(projects).collect()
    }

    /// The pages a search looks through: the app's, and the shown project's, the only one
    /// whose settings are read.
    fn searched_pages(&self) -> Vec<Page> {
        let project = (self.page.project().cloned())
            .into_iter()
            .flat_map(|project| ProjectPage::ALL.map(|page| Page::Project(project.clone(), page)));
        let app = self.app_links.iter().map(|link| link.page.clone());
        app.chain(project).collect()
    }

    /// What a page is called where it isn't under its group's heading: a project's by the
    /// project too.
    fn page_name(&self, page: &Page, cx: &App) -> String {
        let project = page
            .project()
            .and_then(|id| self.store.read(cx).project(id));
        match project {
            Some(entry) => format!("{} › {}", entry.project.name, page.title()),
            None => page.title().to_owned(),
        }
    }

    /// The cards to show: the current page's, or with a `query` every row it matches, in
    /// cards named by their page.
    fn cards(&self, query: &str, window: &Window, cx: &Context<Self>) -> Vec<Card> {
        if query.is_empty() {
            return self.page_cards(&self.page, window, cx);
        }
        (self.searched_pages().into_iter())
            .flat_map(|page| {
                let name = self.page_name(&page, cx);
                let cards = self.page_cards(&page, window, cx);
                cards.into_iter().map(move |card| (name.clone(), card))
            })
            .filter_map(|(name, card)| {
                let heading = match &card.heading {
                    Some(heading) => format!("{name} › {heading}"),
                    None => name,
                };
                let rows: Vec<Row> = (card.rows.into_iter())
                    .filter(|row| {
                        let text = format!(
                            "{heading} {} {} {}",
                            row.title, row.description, row.keywords
                        );
                        let text = text.to_lowercase();
                        query.split_whitespace().all(|word| text.contains(word))
                    })
                    .collect();
                (!rows.is_empty()).then(|| Card {
                    heading: Some(heading.into()),
                    rows,
                })
            })
            .collect()
    }

    /// A card: its heading outside it, then its rows divided by
    /// hairlines.
    fn render_card(card: Card, theme: &Theme) -> AnyElement {
        v_flex()
            .gap(dp(8.))
            .children(card.heading.map(|heading| {
                div()
                    .pl(dp(16.))
                    .text_12()
                    .semibold()
                    .text_color(theme.subtle_foreground)
                    .child(heading)
            }))
            .child(
                v_flex()
                    .rounded(dp(theme.shape.popup))
                    .border_1()
                    .border_color(theme.border_subtle)
                    .bg(theme.background)
                    .overflow_hidden()
                    .children(
                        (card.rows.into_iter().enumerate())
                            .map(|(ix, row)| Self::render_row(row, ix > 0, theme)),
                    ),
            )
            .into_any_element()
    }

    /// One setting: its name over what it does, the control at the end; under a hairline
    /// unless it's the card's first.
    fn render_row(row: Row, divided: bool, theme: &Theme) -> AnyElement {
        let hint = !row.description.is_empty();
        h_flex()
            .group(ROW_GROUP)
            .p(dp(16.))
            .gap(dp(16.))
            // Against its name when there's a line under it, else on its line.
            .map(|el| {
                if hint {
                    el.items_start()
                } else {
                    el.items_center()
                }
            })
            .when(divided, |el| {
                el.border_t_1().border_color(theme.border_subtle)
            })
            .children(row.leading.map(|leading| {
                div()
                    .flex_none()
                    .text_color(theme.muted_foreground)
                    .child(leading)
            }))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(dp(6.))
                    .child(
                        h_flex()
                            .gap(dp(crate::theme::tokens::SPACE_SM))
                            .child(
                                div()
                                    .min_w_0()
                                    .text_15()
                                    .semibold()
                                    .text_color(theme.foreground)
                                    .child(row.title),
                            )
                            .children(row.light),
                    )
                    .when(hint, |el| {
                        el.child(
                            div()
                                .text_12()
                                .body()
                                .text_color(theme.muted_foreground)
                                .child(row.description),
                        )
                    })
                    .children(row.below.map(|below| div().mt(dp(4.)).child(below))),
            )
            .child(div().flex_none().child(row.control))
            .into_any_element()
    }

    /// A page's link in the sidebar, filled in while it's the one shown.
    fn page_link(
        &self,
        link: &Link,
        searching: bool,
        theme: &Theme,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let page = link.page.clone();
        let selected = !searching && self.page == page;
        // Solid while it's shown, as a side list's is with the focus.
        ui::tab_stop(
            side_row(
                SharedString::from(format!("{page:?}")),
                selected,
                true,
                theme,
            ),
            theme,
        )
        .mx_0()
        .track_focus(&link.focus)
        .child(icon(page.icon()).text_color(match selected {
            true => theme.inverse_muted_foreground,
            false => theme.muted_foreground,
        }))
        .child(page.title())
        .on_click(cx.listener(move |this, _, _, cx| this.show_page(page.clone(), cx)))
    }

    /// A listed project in the sidebar as a folder: its row shows its Project page and opens
    /// it to its Git page under it.
    fn project_entry(
        &self,
        project: &ProjectId,
        searching: bool,
        theme: &Theme,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let name = self.store.read(cx).project(project)?.project.name.clone();
        let focus = self.project_focus.get(project)?;
        let open = self.page.project() == Some(project);
        let page = Page::Project(project.clone(), ProjectPage::Project);
        let selected = !searching && self.page == page;
        let row = side_row(
            SharedString::from(format!("{page:?}")),
            selected,
            true,
            theme,
        );
        let row = ui::tab_stop(row, theme)
            .mx_0()
            .track_focus(focus)
            .child(fold::chevron(
                "fold",
                open,
                match selected {
                    true => theme.inverse_muted_foreground,
                    false => theme.subtle_foreground,
                },
            ))
            .child(icon(Icon::Folder).text_color(match selected {
                true => theme.inverse_muted_foreground,
                false => theme.muted_foreground,
            }))
            .child(div().flex_1().min_w_0().truncate().child(name))
            .on_click(cx.listener(move |this, _, _, cx| this.show_page(page.clone(), cx)));
        let fold = SidebarFold::Project(project.clone());
        let git = self.folds.shows(&fold, open).then(|| Link {
            page: Page::Project(project.clone(), ProjectPage::Git),
            focus: self.project_git_focus.clone(),
        });
        let git = git.map(|link| {
            let link = div()
                .pl(dp(20.))
                .child(self.page_link(&link, searching, theme, cx));
            self.folds.reveal(&fold, link)
        });
        Some(v_flex().child(row).children(git).into_any_element())
    }

    fn show_page(&mut self, page: Page, cx: &mut Context<Self>) {
        if page == Page::App(AppPage::Ai) {
            self.retry_ai();
            self.ensure_ai(cx);
        }
        let other_project = page.project() != self.page.project();
        if other_project {
            // The one shown before folds its Git page's link away as this one opens to its own.
            let folds = [(self.page.project(), false), (page.project(), true)];
            for (project, open) in folds {
                if let Some(project) = project {
                    self.folds
                        .start(SidebarFold::Project(project.clone()), open, cx);
                }
            }
        }
        self.page = page;
        if other_project {
            self.forget_project(cx);
            self.load_project(cx);
        }
        self.search.update(cx, |search, cx| search.set_text("", cx));
        cx.notify();
    }

    /// Show the page `delta` steps on in the sidebar from the link with the focus, or else the
    /// page shown, none past either end. The focus goes along with a link's, scrolled into view
    /// as Tab scrolls it.
    fn step_page(&mut self, delta: isize, window: &mut Window, cx: &mut Context<Self>) {
        let links = self.links(cx);
        let focused = links.iter().position(|link| link.focus.is_focused(window));
        let next = focused
            .or_else(|| links.iter().position(|link| link.page == self.page))
            .and_then(|at| at.checked_add_signed(delta))
            .and_then(|at| links.get(at));
        let Some(next) = next else { return };
        let (page, focus) = (next.page.clone(), next.focus.clone());
        self.show_page(page, cx);
        if focused.is_some() {
            window.focus(&focus, cx);
            if cx.has_global::<ui::FocusedAt>() {
                cx.remove_global::<ui::FocusedAt>();
            }
            window.dispatch_action(Box::new(ui::ShowFocused), cx);
        }
    }
}

impl Render for SettingsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.folds.frame();
        if self.folds.any() {
            window.request_animation_frame();
        }
        self.launchers_frame(window);
        let theme = Theme::get(cx).clone();
        let query = self.search.read(cx).text().trim().to_lowercase();
        let searching = !query.is_empty();
        // Keyboard's commands as a list, as laying out each of its rows takes too long.
        let keyboard = (!searching && self.page == Page::App(AppPage::Keyboard))
            .then(|| self.keyboard_list(cx).size_full());
        let cards = match keyboard {
            Some(_) => Vec::new(),
            None => self.cards(&query, window, cx),
        };
        let search_focused = self.search.focus_handle(cx).is_focused(window);
        let listed = self.listed_projects(cx);
        for project in listed.iter() {
            (self.project_focus.entry(project.clone()))
                .or_insert_with(|| cx.focus_handle().tab_stop(true));
        }
        let app_links =
            (self.app_links.iter()).map(|link| self.page_link(link, searching, &theme, cx));
        let any = listed.iter().next().is_some() || listed.hidden > 0;
        let projects = any.then(|| {
            let heading = |label: &'static str| {
                div()
                    .px(dp(8.))
                    .pb(dp(8.))
                    .text_12()
                    .semibold()
                    .text_color(theme.subtle_foreground)
                    .child(label)
            };
            let entries = |projects: &[ProjectId]| {
                (projects.iter())
                    .filter_map(|project| self.project_entry(project, searching, &theme, cx))
                    .collect::<Vec<_>>()
            };
            let more = match self.more {
                true => "Show fewer".to_owned(),
                false => format!("Show {} more", listed.hidden),
            };
            let more = (self.more || listed.hidden > 0).then(|| {
                div().pt(dp(4.)).child(
                    button("settings-more-projects", more)
                        .small()
                        .style(ButtonStyle::Ghost)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.more ^= true;
                            this.folds.start(SidebarFold::Unwatched, this.more, cx);
                            cx.notify();
                        })),
                )
            });
            // While they open or close, the projects not watched that the sidebar lists folded,
            // as the one shown, stay put, and the rest move as one under them.
            let at_rest = self.folds.openness(&SidebarFold::Unwatched).is_none();
            let kept = |project: &ProjectId| {
                at_rest || !query.is_empty() || self.page.project() == Some(project)
            };
            let (kept, moving): (Vec<_>, Vec<_>) = listed
                .unwatched
                .iter()
                .cloned()
                .partition(|project| kept(project));
            let not_watched =
                (!listed.watched.is_empty()).then(|| heading("Not watched").pt(dp(12.)));
            let (above, under) = match kept.is_empty() {
                true => (None, not_watched),
                false => (not_watched, None),
            };
            let moving = (!moving.is_empty()).then(|| {
                let block = v_flex().children(under).children(entries(&moving));
                self.folds.reveal(&SidebarFold::Unwatched, block)
            });
            v_flex()
                .mt(dp(16.))
                .pt(dp(16.))
                .px(dp(12.))
                .border_t_1()
                .border_color(theme.border_subtle)
                .child(heading("Projects"))
                .children(entries(&listed.watched))
                .children(above)
                .children(entries(&kept))
                .children(moving)
                .children(more)
        });
        let empty = cards.is_empty() && keyboard.is_none();
        let height = (f32::from(window.viewport_size().height) / theme.scale * 0.76).min(1000.);
        let links = v_flex()
            .id("settings-pages")
            .size_full()
            .pb(dp(12.))
            .overflow_y_scroll()
            .track_scroll(&self.pages_scroll)
            .child(
                div()
                    .px(dp(20.))
                    .pt(dp(20.))
                    .pb(dp(10.))
                    .text_16()
                    .semibold()
                    .text_color(theme.foreground)
                    .child("Settings"),
            )
            .child(
                field(&self.search, search_focused, &theme)
                    .mx(dp(12.))
                    .mb(dp(10.)),
            )
            .child(v_flex().px(dp(12.)).children(app_links))
            .children(projects);
        let cards = v_flex()
            .id("settings-cards")
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.cards_scroll)
            .child(
                v_flex()
                    .p(dp(20.))
                    .gap(dp(12.))
                    .when(empty, |el| {
                        el.child(muted(
                            if searching {
                                "No settings match"
                            } else {
                                "Loading…"
                            },
                            &theme,
                        ))
                    })
                    .children(
                        cards
                            .into_iter()
                            .map(|card| Self::render_card(card, &theme)),
                    ),
            );
        let (content, scroll) = match keyboard {
            Some(list) => (
                list.into_any_element(),
                Scroll::List(self.keyboard.list.clone()),
            ),
            None => (
                cards.into_any_element(),
                Scroll::Div(self.cards_scroll.clone()),
            ),
        };
        modal(ModalSize::Large, &theme)
            .id("settings")
            .key_context("Settings")
            // From a page link or a control, as / goes to the navigator's filter.
            .on_action(cx.listener(|this, _: &FocusSearch, window, cx| {
                (this.search).update(cx, |search, cx| search.select_all_text(cx));
                this.back_to_search(window, cx);
            }))
            .h(dp(height))
            .flex_row()
            .child(
                v_flex()
                    .w(dp(211.))
                    .flex_none()
                    .h_full()
                    .bg(theme.canvas)
                    // Its ground fills the modal's left corners, which it rounds as the modal does.
                    .rounded_l(dp(theme.shape.popup - 1.))
                    .key_context("SettingsPages")
                    .on_action(
                        cx.listener(|this, _: &SelectNext, window, cx| {
                            this.step_page(1, window, cx)
                        }),
                    )
                    .on_action(cx.listener(|this, _: &SelectPrevious, window, cx| {
                        this.step_page(-1, window, cx)
                    }))
                    .child(scrolled(
                        links,
                        "settings-pages-scrollbar",
                        Scroll::Div(self.pages_scroll.clone()),
                        &theme,
                    )),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .border_l_1()
                    .border_color(theme.border_subtle)
                    .bg(theme.background)
                    .rounded_r(dp(theme.shape.popup - 1.))
                    .child(scrolled(
                        content,
                        "settings-cards-scrollbar",
                        scroll,
                        &theme,
                    )),
            )
    }
}

impl AppView {
    /// Settings, at General, signing in to GitButler.
    pub fn sign_in(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let view = self.open_settings_at(Page::App(AppPage::General), window, cx);
        view.update(cx, |view, cx| view.log_in_to_gitbutler(window, cx));
    }

    /// Where AI gets set up, as writing with it found none: signing in to GitButler for its
    /// key, or once `signed_in`, Settings at AI. Over a form, as the pull request's, which
    /// Settings would take the place of, ask first.
    pub fn set_up_ai(&mut self, signed_in: bool, window: &mut Window, cx: &mut Context<Self>) {
        let (why, confirm) = match signed_in {
            true => ("Choose an AI provider to write with", "Open Settings"),
            false => ("Sign in to GitButler to use its AI key", "Sign in"),
        };
        let go = move |app: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
            // The form goes first, so closing Settings gives the keys back to what had them.
            app.close_modal(window, cx);
            crate::state::snack(&app.store, why, cx);
            match signed_in {
                true => {
                    app.open_settings_at(Page::App(AppPage::Ai), window, cx);
                }
                false => app.sign_in(window, cx),
            }
        };
        if self.modal.is_none() {
            return go(self, window, cx);
        }
        let answer = window.prompt(
            gpui::PromptLevel::Info,
            &format!("{why}?"),
            Some("AI isn't set up yet. What's typed in this form is lost."),
            &[confirm, "Cancel"],
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            if answer.await == Ok(0) {
                this.update_in(cx, |app, window, cx| go(app, window, cx))
                    .ok();
            }
        })
        .detach();
    }

    /// Settings, at Integrations: where a forge account gets connected.
    pub fn open_accounts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_settings_at(Page::App(AppPage::Integrations), window, cx);
    }

    pub fn open_project_settings(
        &mut self,
        project: ProjectId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_settings_at(Page::Project(project, ProjectPage::Project), window, cx);
    }

    /// Settings, where it was left as it closed, else at General; already open, it stays on
    /// the page it shows.
    pub fn open_settings(&mut self, _: &OpenSettings, window: &mut Window, cx: &mut Context<Self>) {
        if self.open_settings_view().is_some() {
            return;
        }
        // A project since removed leaves nothing to go back to.
        let left = (self.settings_left.clone()).filter(|(page, _)| {
            (page.project()).is_none_or(|project| self.store.read(cx).project(project).is_some())
        });
        let Some((page, offset)) = left else {
            self.open_settings_at(Page::App(AppPage::General), window, cx);
            return;
        };
        let view = self.open_settings_at(page, window, cx);
        view.read(cx).cards_scroll.set_offset(offset);
    }

    pub fn open_keyboard_shortcuts(
        &mut self,
        _: &OpenKeyboardShortcuts,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_settings_at(Page::App(AppPage::Keyboard), window, cx);
    }

    /// Experimental, where briefs are turned on.
    pub fn open_briefs_settings(
        &mut self,
        _: &OpenBriefsSettings,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_settings_at(Page::App(AppPage::Experimental), window, cx);
    }

    /// Settings, at `page`. Already open, it shows `page` there: built again, it would draw
    /// without what it reads until that's read, and forget what had the keys before it opened.
    pub(crate) fn open_settings_at(
        &mut self,
        page: Page,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<SettingsView> {
        if let Some(view) = self.open_settings_view() {
            view.update(cx, |view, cx| view.show_page(page, cx));
            return view;
        }
        let (store, app, detail) = (self.store.clone(), AppHandle::of(cx), self.detail.clone());
        let view = cx.new(|cx| SettingsView::new(store, app, detail, page, window, cx));
        cx.observe_release(&view, |this, view, _| {
            this.settings_left = Some((view.page.clone(), view.cards_scroll.offset()));
        })
        .detach();
        self.open_modal(view.clone(), window, cx);
        view
    }

    /// Settings, while it's the modal open.
    fn open_settings_view(&self) -> Option<Entity<SettingsView>> {
        let (view, ..) = self.modal.as_ref()?;
        view.clone().downcast().ok()
    }
}

/// A text field with Save beside it while `changed`, which runs `save`.
fn field_with_save(
    input: &Entity<TextInput>,
    changed: bool,
    save: impl Fn(&mut SettingsView, &Entity<TextInput>, &mut Context<SettingsView>) + 'static,
    window: &Window,
    cx: &Context<SettingsView>,
) -> gpui::Div {
    let focused = input.focus_handle(cx).is_focused(window);
    let saved = input.clone();
    h_flex()
        .gap(dp(6.))
        .when(changed, |el| {
            el.child(
                button(
                    SharedString::from(format!("save-{}", input.entity_id())),
                    "Save",
                )
                .style(ButtonStyle::Pop)
                .on_click(cx.listener(move |this, _, _, cx| save(this, &saved, cx))),
            )
        })
        .child(field(input, focused, Theme::get(cx)).w(dp(220.)))
}

/// In place of `page`'s settings when they couldn't be read: `title` over why, and Try again,
/// which runs `retry`.
fn read_failed(
    page: Page,
    title: &'static str,
    err: &str,
    retry: fn(&mut SettingsView, &mut Context<SettingsView>),
    cx: &Context<SettingsView>,
) -> Row {
    let again = button(SharedString::from(format!("retry-{page:?}")), "Try again")
        .small()
        .on_click(cx.listener(move |this, _, _, cx| retry(this, cx)));
    Row::new(title, error_summary(err), again)
}

/// Draw the app in the look just picked, once the update picking it is over.
fn app_look(app: &AppHandle, window: &mut Window, cx: &mut App) {
    app.update_later(window, cx, |app, window, cx| app.apply_look(window, cx));
}

/// A segmented control for a setting with a few values, `current` picked. Unlike a select's
/// menu, a segment's click doesn't run inside the app's own update, so `pick` can update the
/// app.
fn segmented<T: Copy + PartialEq + 'static>(
    id: &str,
    choices: impl IntoIterator<Item = (T, &'static str)>,
    current: T,
    pick: impl Fn(T, &mut Window, &mut App) + Clone + 'static,
    theme: &Theme,
) -> gpui::Div {
    ui::segmented(
        true,
        theme,
        choices.into_iter().map(|(choice, label)| {
            let pick = pick.clone();
            let segment = div()
                .id(SharedString::from(format!("{id}-{label}")))
                .child(label)
                .on_click(move |_, window, cx| pick(choice, window, cx));
            (segment, current == choice)
        }),
    )
}

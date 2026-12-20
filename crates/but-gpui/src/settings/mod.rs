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
mod launchers;
mod mesh;
mod metrics;
mod project;
mod themes;

use crate::app::{AppHandle, AppView, SelectNext, SelectPrevious};
use crate::backend::settings::{self as backend, Program, ProjectSettings};
use crate::backend::{InactiveAfter, MergedWorktrees};
use crate::overlays::MenuItem;
use crate::state::{Prefs, ProjectEntry, ProjectId, ScopeLines, Store};
use crate::theme::{Accent, Appearance, CodeSize, Corners, Density, Ground, Theme, UiScale};
use crate::ui::Text;
use crate::ui::fold::Folds;
use crate::ui::modal::{ModalSize, modal};
use crate::ui::scrollbar::{Scroll, scrolled};
use crate::ui::text_input::{InputEvent, TextInput};
use crate::ui::{
    self, ButtonStyle, Icon, Switch, button, dp, error_summary, field, h_flex, icon, muted, select,
    side_row, switch, v_flex,
};

pub use cli::welcome_card;

actions!(settings, [OpenSettings, OpenBriefsSettings, FocusSearch]);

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
    Ai,
    Git,
    Integrations,
    Experimental,
    Developer,
}

impl AppPage {
    pub(crate) const ALL: [AppPage; 7] = [
        AppPage::General,
        AppPage::Appearance,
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
    // A project's Git settings were a page of their own, which links may still name.
    #[strum(to_string = "project", serialize = "git")]
    Project,
}

impl ProjectPage {
    pub(crate) const ALL: [ProjectPage; 1] = [ProjectPage::Project];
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
            Page::App(AppPage::Ai) => "AI",
            Page::App(AppPage::Git) => "Git",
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
            Page::App(AppPage::Ai) => Icon::Ai,
            Page::App(AppPage::Git) => Icon::Pr,
            Page::App(AppPage::Integrations) => Icon::Plug,
            Page::App(AppPage::Experimental) => Icon::Lab,
            Page::App(AppPage::Developer) => Icon::TextCode,
            Page::Project(_, ProjectPage::Project) => Icon::Repo,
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

/// What folds in the sidebar: the projects not watched under the ones that are.
#[derive(Clone, PartialEq, Eq, Hash)]
enum SidebarFold {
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
    /// Under the rows, past a hairline: a form's buttons.
    footer: Option<AnyElement>,
}

impl Card {
    fn new(heading: Option<&'static str>, rows: Vec<Row>) -> Self {
        Card {
            heading: heading.map(SharedString::from),
            rows,
            footer: None,
        }
    }

    fn with_footer(mut self, footer: impl IntoElement) -> Self {
        self.footer = Some(footer.into_any_element());
        self
    }
}

/// The hover group of a row, for a control shown only while the pointer is on it.
const ROW_GROUP: &str = "settings-row";

/// What a row does when clicked anywhere, as a radio's row picks it.
type RowClick = Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>;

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
    /// Faded on the gray ground, as Cell's `disabled`, its control out of reach; its
    /// description says why.
    disabled: bool,
    /// What a click anywhere on it does, as a Cell that's a label for its radio.
    on_click: Option<RowClick>,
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
            disabled: false,
            on_click: None,
        }
    }

    fn on_click(mut self, handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        self.on_click = Some(Box::new(handler));
        self
    }

    fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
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
    /// How the last signing test went, while it applies to the project shown.
    signing: Option<Result<(), SharedString>>,
    /// How fetching and then pushing went in the last credentials test of the project shown,
    /// each `None` while it runs.
    credentials: Option<[Option<Result<(), SharedString>>; 2]>,
    /// The credentials test running: a new test or another project's settings drop it, so only
    /// its own results show.
    _credentials_test: Task<()>,
    app_links: Vec<Link>,
    /// Each listed project's row, its page's link.
    project_focus: HashMap<ProjectId, FocusHandle>,
    /// The sidebar lists the projects not watched too.
    more: bool,
    /// What's opening or closing in the sidebar.
    folds: Folds<SidebarFold>,
    pages_scroll: ScrollHandle,
    cards_scroll: ScrollHandle,
    /// Every colour scheme, once read.
    themes: Option<std::rc::Rc<themes::Themes>>,
    /// Appearance's More themes, while it's shown.
    theme_grid: themes::ThemeGrid,
    theme_search: Entity<TextInput>,
    _themes: Task<()>,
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
        let search = cx.new(|cx| TextInput::new("Search", false, cx));
        let name = cx.new(|cx| TextInput::new("Project name", false, cx));
        let theme_search = cx.new(|cx| TextInput::new("Search themes", false, cx));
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
                &theme_search,
                window,
                |this, search, event, window, cx| match event {
                    InputEvent::Changed => this.filter_themes(cx),
                    InputEvent::Cancel if search.read(cx).text().is_empty() => {
                        this.back_to_search(window, cx);
                    }
                    InputEvent::Cancel => search.update(cx, |search, cx| search.set_text("", cx)),
                    InputEvent::Submit => {}
                },
            ),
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
            launchers,
            fetch_interval: None,
            open_at_start: None,
            usage_metrics: None,
            error_reporting: None,
            accounts: Default::default(),
            ai,
            signing: None,
            credentials: None,
            _credentials_test: Task::ready(()),
            app_links: (AppPage::shown())
                .map(|page| Link::new(Page::App(page), cx))
                .collect(),
            project_focus: HashMap::new(),
            more: unwatched,
            folds: Folds::default(),
            pages_scroll: ScrollHandle::new(),
            cards_scroll: ScrollHandle::new(),
            themes: None,
            theme_grid: themes::ThemeGrid::default(),
            theme_search,
            _themes: Task::ready(()),
            _subscriptions: subscriptions,
            _load: Task::ready(()),
        };
        view.show_page(page, cx);
        view.load_accounts(cx);
        // A terminal may have installed `but` meanwhile.
        (view.store).update(cx, |store, cx| store.read_cli(cx));
        view.load_app_settings(cx);
        view.load_themes(cx);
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

    /// Whether closing a terminal asks first.
    fn terminal_close_row(&self, cx: &Context<Self>) -> Row {
        Row::new(
            "Ask before closing",
            "Whatever runs in it stops with it.",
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
            "Lets VoiceOver and other screen readers read the app, from its next start. On a Mac \
             with a Touch Bar, closing a window with this on can crash the app.",
            self.pref_switch(
                "screen-reader",
                self.store.read(cx).prefs.screen_reader,
                |p| p.screen_reader ^= true,
                cx,
            ),
        )
        .with_keywords("accessibility a11y voiceover")
    }

    /// The look: a preset of corners and spacing, then the accent and ground, which a theme's
    /// own colours take the place of.
    fn look_rows(&self, cx: &Context<Self>) -> Vec<Row> {
        let theme = Theme::get(cx);
        let prefs = &self.store.read(cx).prefs;
        let own_colours = theme.own_colours();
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
            move |ground, window, cx| {
                store.update(cx, |store, cx| store.set_prefs(|p| p.ground = ground, cx));
                app_look(&app, window, cx);
            },
            theme,
        );
        let theirs = "A theme brings its own colours.";
        vec![
            Row::new("Preset", "Corners and spacing together.", preset)
                .with_keywords("style theme look corners density radius spacing"),
            Row::new(
                "Accent",
                if own_colours {
                    "The colour of primary buttons and what's picked."
                } else {
                    theirs
                },
                accent,
            )
            .disabled(!own_colours)
            .with_keywords("color colour theme primary"),
            Row::new(
                "Ground",
                if own_colours {
                    "The gray everything sits on."
                } else {
                    theirs
                },
                ground,
            )
            .disabled(!own_colours)
            .with_keywords("background gray grey neutral tint theme"),
        ]
    }

    /// The theme, then how diffs show.
    fn appearance_cards(&self, window: &Window, cx: &Context<Self>) -> Vec<Card> {
        let theme = Theme::get(cx);
        let prefs = &self.store.read(cx).prefs;
        let (store, app) = (self.store.clone(), self.app.clone());
        let modes = [
            (Appearance::System, Icon::ThemeSystem, "System"),
            (Appearance::Light, Icon::ThemeLight, "Light"),
            (Appearance::Dark, Icon::ThemeDark, "Dark"),
        ];
        let appearance = ui::icon_segmented(
            false,
            theme,
            modes.map(|(choice, glyph, label)| {
                let (store, app) = (store.clone(), app.clone());
                let segment = div()
                    .id(SharedString::from(format!("appearance-{label}")))
                    .aria_label(label)
                    .tooltip(ui::Tooltip::text(label))
                    .on_click(move |_, window, cx| {
                        store.update(cx, |store, cx| {
                            store.set_prefs(|prefs| prefs.appearance = choice, cx)
                        });
                        app.update_later(window, cx, |app, window, cx| {
                            app.apply_appearance(window, cx)
                        });
                    });
                (segment, glyph, prefs.appearance == choice)
            }),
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
            "Mode",
            "Follow your system's light or dark mode, or keep one.",
            appearance,
        )
        .with_keywords("appearance light dark system");
        let schemes = self.colours_row(window, cx);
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
        let app = self.app.clone();
        let code_rows = vec![
            Row::new(
                "How code looks",
                "The font and size of code in diffs, and how it lays out.",
                div(),
            )
            .with_below(
                v_flex()
                    .gap(dp(12.))
                    .child(h_flex().gap(dp(8.)).child(diff_font).child(code))
                    .child(themes::code_preview(prefs.wrap, prefs.split, theme)),
            )
            .with_keywords("font code size"),
            Row::new(
                "Font ligatures",
                "Shows pairs like != and => as one symbol, if the font has them.",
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
        ];
        let scope_label = |lines: ScopeLines| match lines {
            ScopeLines::Short => "20 lines",
            ScopeLines::Medium => "50 lines",
            ScopeLines::Long => "200 lines",
        };
        let scope = self.choice(
            "scope",
            scope_label(prefs.whole_scopes),
            [ScopeLines::Short, ScopeLines::Medium, ScopeLines::Long]
                .map(|lines| (lines, scope_label(lines).to_owned())),
            |this, lines, _, cx| {
                this.detail.update(cx, |detail, cx| {
                    detail.set_semantic_context(|prefs| prefs.whole_scopes = lines, cx)
                });
            },
            cx,
        );
        let diff = [
            Row::new(
                "Semantic context",
                "Hunks name the function or type they change. Short ones show whole.",
                switch("semantic", !prefs.no_semantic_context, theme)
                    .large()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.detail.update(cx, |detail, cx| {
                            detail
                                .set_semantic_context(|prefs| prefs.no_semantic_context ^= true, cx)
                        });
                    })),
            )
            .with_keywords("tree-sitter function scope"),
            // Only semantic context finds a scope's edges, so this waits for it.
            Row::new(
                "Whole scopes up to",
                "The most unchanged lines a function or type may add around its hunks to show \
                 whole. A longer one keeps three lines of context.",
                scope,
            )
            .disabled(prefs.no_semantic_context),
            self.single_file_row(cx),
        ]
        .into_iter()
        .chain(self.diff_layout_rows(cx))
        .collect();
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
                 last click opened.",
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
        let app = self.app.clone();
        let terminal_font = (prefs.terminal_font.clone()).unwrap_or_else(|| "As Ghostty's".into());
        let terminal_font =
            select("terminal-font", terminal_font, theme).on_click(move |_, window, cx| {
                app.update_later(window, cx, |app, window, cx| {
                    app.pick_terminal_font(window, cx)
                })
            });
        let terminal = Row::new(
            "How terminals look",
            "As Ghostty's follows your Ghostty config. Their colours follow the colour scheme.",
            div(),
        )
        .with_below(
            v_flex()
                .gap(dp(12.))
                .child(
                    h_flex()
                        .gap(dp(8.))
                        .child(terminal_font)
                        .child(terminal_text),
                )
                .child(self.terminal_preview(cx)),
        )
        .with_keywords("terminal font text size");
        vec![
            Card::new(None, vec![appearance, schemes]),
            Card::new(
                None,
                vec![size, status_bar, terminal_overview, focus_outline],
            ),
            Card::new(Some("Navigator"), navigator),
            Card::new(Some("File list"), vec![folder_stops]),
            Card::new(Some("Code"), code_rows),
            Card::new(Some("Diff"), diff),
            Card::new(Some("Terminal"), vec![terminal]),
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
            "Keeps the target and each branch's remote current, for every expanded project.",
            control,
        )
    }

    /// What happens to a linked worktree once an update finds its branch merged: a radio each.
    fn merged_worktrees_rows(&self, cx: &Context<Self>) -> Vec<Row> {
        let current = self.store.read(cx).prefs.merged_worktrees;
        let theme = Theme::get(cx);
        MergedWorktrees::ALL
            .map(|merged| {
                let (title, about) = match merged {
                    MergedWorktrees::Keep => ("Keep it", "The worktree stays as it is."),
                    MergedWorktrees::Archive => (
                        "Archive it",
                        "Hidden from the navigator, its terminals closed. Bring it back from the \
                         project's menu.",
                    ),
                    MergedWorktrees::Delete => {
                        ("Delete its folder", "Gone from disk, its terminals closed.")
                    }
                };
                let pick = cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.store.update(cx, |store, cx| {
                        store.set_prefs(|prefs| prefs.merged_worktrees = merged, cx)
                    })
                });
                let id = SharedString::from(format!("merged-worktrees-{}", merged.label()));
                Row::new(title, about, div())
                    .with_leading(ui::radio(id, merged == current, theme))
                    .on_click(pick)
                    .with_keywords("merged worktrees archive delete clean up")
            })
            .into()
    }

    fn composer_row(&self, cx: &Context<Self>) -> Row {
        Row::new(
            "Start commits with nothing checked",
            "Off, every file starts checked.",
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
                "Couldn't switch apps",
                backend::set_opens_at_start,
                Self::load_app_settings,
                cx,
            ));
        Some(Row::new(
            "Use the native app",
            "GitButler opens this native app when it starts. Turn it off and restart GitButler to \
             go back to the previous app, with lanes.",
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
        // Briefs come from GitButler's server, which needs the account.
        let signed_out = self.store.read(cx).account.user.is_none();
        Row::new(
            "Briefs",
            if signed_out {
                "Sign in to GitButler first, on the General page."
            } else {
                "A tab on each branch's page with a short write-up of it. Open projects send \
                 GitButler the repository's address and their newest branches."
            },
            switch("briefs", on && !signed_out, Theme::get(cx))
                .large()
                .on_click(flip),
        )
        .disabled(signed_out)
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
            "Frames per second, in the window's top right corner.",
            self.pref_switch("show-fps", on, |p| p.show_fps ^= true, cx),
        )
        .with_keywords("frames per second performance")
    }

    fn menu_bar_row(&self, cx: &Context<Self>) -> Row {
        let on = self.store.read(cx).prefs.menu_bar_everywhere;
        Row::new(
            "Draw the menu bar",
            "The menu button Windows and Linux get, drawn here too.",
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
                    Some("Terminals"),
                    vec![
                        self.terminal_launchers_row(window, cx),
                        self.terminal_close_row(cx),
                    ],
                ),
                // Only once it's been looked for, which only macOS does.
                Card::new(None, self.cli_rows(cx)),
                Card::new(Some("Accessibility"), vec![self.screen_reader_row(cx)]),
                // Last, out of the way, as the desktop app keeps it on a page of its own.
                Card::new(Some("Metrics"), self.metrics_rows(cx)),
            ],
            Page::App(AppPage::Appearance) => self.appearance_cards(window, cx),
            Page::App(AppPage::Ai) => self.ai_cards(window, cx),
            Page::App(AppPage::Git) => vec![
                Card::new(None, vec![self.fetch_row(cx), self.composer_row(cx)]),
                Card::new(
                    Some("When a worktree's branch is merged"),
                    self.merged_worktrees_rows(cx),
                ),
            ],
            Page::App(AppPage::Integrations) => match self.accounts.adding.is_some() {
                true => self.connect_cards(window, cx),
                false => self.integration_cards(cx),
            },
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
                Card::new(Some("Look"), self.look_rows(cx)),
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
    /// row, its page's link.
    fn links(&self, cx: &App) -> Vec<Link> {
        let listed = self.listed_projects(cx);
        let projects = listed.iter().filter_map(|project| {
            (self.project_focus.get(project)).map(|focus| Link {
                page: Page::Project(project.clone(), ProjectPage::Project),
                focus: focus.clone(),
            })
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
            Some(entry) => entry.project.name.clone(),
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
                    footer: None,
                    heading: Some(heading.into()),
                    rows,
                })
            })
            .collect()
    }

    /// A card: its heading outside it, then its rows divided by
    /// hairlines.
    fn render_card(card: Card, theme: &Theme) -> gpui::Div {
        // Blocks rather than flex columns, down to the rows: one in another is measured again
        // and again, and Appearance, all of which is laid out on each frame, missed frames.
        div()
            .children(card.heading.map(|heading| {
                // In a hair, so it sits in from the card's rounded corner below it.
                div()
                    .pl(dp(2.))
                    .pb(dp(8.))
                    .text_12()
                    .semibold()
                    .text_color(theme.subtle_foreground)
                    .child(heading)
            }))
            .child(
                div()
                    .rounded(dp(theme.shape.popup))
                    .border_1()
                    .border_color(theme.border_subtle)
                    .bg(theme.background)
                    .overflow_hidden()
                    .children(
                        (card.rows.into_iter().enumerate())
                            .map(|(ix, row)| Self::render_row(row, ix > 0, theme)),
                    )
                    .children(card.footer.map(|footer| {
                        div()
                            .px(dp(16.))
                            .py(dp(12.))
                            .border_t_1()
                            .border_color(theme.border_subtle)
                            .child(footer)
                    })),
            )
    }

    /// One setting: its name over what it does, the control at the end; under a hairline
    /// unless it's the card's first.
    fn render_row(row: Row, divided: bool, theme: &Theme) -> AnyElement {
        let hint = !row.description.is_empty();
        // As Cell's: the ground stays and the content fades.
        let fade = if row.disabled { 0.5 } else { 1. };
        let row_id = SharedString::from(format!("row-{}", row.title));
        let (on_click, disabled) = (row.on_click, row.disabled);
        // What shows under it lines up with its name and runs past its control's column.
        let below = (row.below).map(|below| div().mt(dp(10.)).opacity(fade).child(below));
        // Against its name when there's a line under it, else on its line.
        let align = |el: gpui::Div| match hint {
            true => el.items_start(),
            false => el.items_center(),
        };
        let leading = row.leading.map(|leading| {
            div()
                .flex_none()
                .opacity(fade)
                .text_color(theme.muted_foreground)
                .child(leading)
        });
        let line = align(h_flex().gap(dp(16.)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .opacity(fade)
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
                                .pt(dp(6.))
                                .text_12()
                                .body()
                                .text_color(theme.muted_foreground)
                                .child(row.description),
                        )
                    }),
            )
            .child(div().flex_none().opacity(fade).child(row.control));
        align(h_flex().gap(dp(16.)))
            .group(ROW_GROUP)
            .relative()
            .when(row.disabled, |el| el.bg(theme.derived.disabled_ground))
            .p(dp(16.))
            .when(divided, |el| {
                el.border_t_1().border_color(theme.border_subtle)
            })
            .children(leading)
            .child(div().flex_1().min_w_0().child(line).children(below))
            // Over the control, so it doesn't answer the pointer.
            .when(row.disabled, |el| {
                el.child(div().absolute().inset_0().occlude())
            })
            .map(|el| match on_click {
                Some(handler) if !disabled => el
                    .id(row_id)
                    .hover(|el| el.bg(theme.derived.cell_hover))
                    .on_click(handler)
                    .into_any_element(),
                _ => el.into_any_element(),
            })
    }

    /// Where the page shown sits: Settings, then the page, or the project, it is. A Connect page, under Integrations, leads with a way back to it.
    fn crumbs(&self, searching: bool, cx: &Context<Self>) -> impl IntoElement {
        let crumbs = ui::breadcrumbs("settings-crumbs").level("Settings");
        let adding = (self.accounts.adding.as_ref()).filter(|_| !searching);
        let Some(adding) = adding else {
            return h_flex().child(match searching {
                true => crumbs.level("Search"),
                false => crumbs.level(self.page_name(&self.page, cx)),
            });
        };
        let back = cx.listener(|this, _: &ClickEvent, _, cx| this.stop_adding(cx));
        h_flex()
            .gap(dp(8.))
            .child(
                ui::icon_button("settings-back", Icon::ArrowLeft)
                    .tooltip("Back to Integrations")
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.stop_adding(cx))),
            )
            .child(
                crumbs
                    .link(self.page_name(&self.page, cx), back)
                    .level(adding.title()),
            )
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

    /// A listed project in the sidebar: its row is its page's link.
    fn project_entry(
        &self,
        project: &ProjectId,
        searching: bool,
        theme: &Theme,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let name = self.store.read(cx).project(project)?.project.name.clone();
        let focus = self.project_focus.get(project)?;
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
            .child(icon(page.icon()).text_color(match selected {
                true => theme.inverse_muted_foreground,
                false => theme.muted_foreground,
            }))
            .child(div().flex_1().min_w_0().truncate().child(name))
            .on_click(cx.listener(move |this, _, _, cx| this.show_page(page.clone(), cx)));
        Some(row.into_any_element())
    }

    fn show_page(&mut self, page: Page, cx: &mut Context<Self>) {
        // A Connect page is left by going to any other.
        self.stop_adding(cx);
        if page == Page::App(AppPage::Ai) {
            self.retry_ai();
            self.ensure_ai(cx);
        }
        let other_project = page.project() != self.page.project();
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
        let cards = self.cards(&query, window, cx);
        let search_focused = self.search.focus_handle(cx).is_focused(window);
        let listed = self.listed_projects(cx);
        for project in listed.iter() {
            (self.project_focus.entry(project.clone()))
                .or_insert_with(|| cx.focus_handle().tab_stop(true));
        }
        let app_links =
            (self.app_links.iter()).map(|link| self.page_link(link, searching, &theme, cx));
        let any = listed.iter().next().is_some() || listed.hidden > 0;
        let heading =
            |label: &'static str| ui::group_label(label, label, None, None, &theme).build(&theme);
        let projects = any.then(|| {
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
                ui::tab_stop(
                    ui::more_item("settings-more-projects", more, self.more, &theme).build(&theme),
                    &theme,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.more ^= true;
                    this.folds.start(SidebarFold::Unwatched, this.more, cx);
                    cx.notify();
                }))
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
            let not_watched = (!listed.watched.is_empty())
                .then(|| div().pt(dp(12.)).child(heading("Not watched")));
            let (above, under) = match kept.is_empty() {
                true => (None, not_watched),
                false => (not_watched, None),
            };
            let moving = (!moving.is_empty()).then(|| {
                let block = v_flex().children(under).children(entries(&moving));
                self.folds.reveal(&SidebarFold::Unwatched, block)
            });
            v_flex()
                .mt(dp(6.))
                .pt(dp(6.))
                .px(dp(12.))
                .gap(dp(1.))
                .border_t_1()
                .border_color(theme.border_subtle)
                .child(heading("Projects"))
                .children(entries(&listed.watched))
                .children(above)
                .children(entries(&kept))
                .children(moving)
                .children(more)
        });
        let empty = cards.is_empty();
        let height = (f32::from(window.viewport_size().height) / theme.scale * 0.76).min(1000.);
        let links = v_flex()
            .id("settings-pages")
            .size_full()
            .py(dp(12.))
            .gap(dp(12.))
            .overflow_y_scroll()
            .track_scroll(&self.pages_scroll)
            .child(
                ui::field_leading(
                    &self.search,
                    Icon::Search,
                    search_focused,
                    theme.sizes.control,
                    &theme,
                )
                // Held at its height, as a long list of projects would squeeze it.
                .flex_none()
                .mx(dp(12.)),
            )
            .child(
                v_flex()
                    .px(dp(12.))
                    .gap(dp(1.))
                    .child(heading("App"))
                    .children(app_links),
            )
            .children(projects);
        let cards = div()
            .id("settings-cards")
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.cards_scroll)
            .child(
                div()
                    .p(dp(16.))
                    // At the page's top, scrolling away with it.
                    .child(self.crumbs(searching, cx))
                    .when(empty, |el| {
                        let says = match searching {
                            true => "No settings match",
                            false => "Loading…",
                        };
                        el.child(muted(says, &theme).mt(dp(16.)))
                    })
                    .children(
                        (cards.into_iter()).map(|card| Self::render_card(card, &theme).mt(dp(16.))),
                    ),
            );
        let (content, scroll) = (
            cards.into_any_element(),
            Scroll::Div(self.cards_scroll.clone()),
        );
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
                    .w(dp(238.))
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
        false,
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

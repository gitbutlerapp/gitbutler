//! Listing projects, and opening, watching and loading their workspaces.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures::{StreamExt as _, channel::mpsc};
use gpui::{Context, SharedString, Task, WindowId};
use indexmap::IndexMap;

use super::saved::{self, SavedPlace};
use super::{
    CodePlace, LinkFrom, ProjectEntry, ProjectId, RowKey, Selection, Store, StoreEvent, Tiling,
};
use crate::backend::watch::{Background, Change as WatchChange};
use crate::backend::{
    self, Checkout, CommitId, Destination, FileChange, FullName, Project, Selected, Workspace,
    Worktree,
};
use crate::transfer::{Changes, Move, Moving, Stop, Target};

/// A watcher's event: the project, what to reload, its checkout, and individual file activity.
pub(super) type Change = (ProjectId, WatchChange, Checkout, Vec<Arc<str>>);

/// What a reload reads again: everything, the commits and branches, or just the uncommitted
/// files of the checkouts that changed.
#[derive(Debug, Default)]
pub(super) struct Reload {
    /// Everything, including cached files.
    full: bool,
    /// A caller explicitly requested a fresh status, independently of the monitor's invalidations.
    refresh_status: bool,
    /// The commits and branches, keeping the files shown but for the ones asked for below.
    commits: bool,
    /// Request an early forge poll when this project's deferred changes are shown.
    forge: bool,
    /// A hunk-lock read deferred while hidden or while an operation was writing.
    locks: bool,
    /// The main checkout's files.
    main: bool,
    /// These linked worktrees' files.
    linked: HashSet<bstr::BString>,
    /// Linked status reads left over from the previous pass. These can wait for an
    /// operation's own reload to land without holding its optimistic changes open.
    background: Background,
}

/// What asked for a project by its folder.
#[derive(Debug, Clone)]
enum Asked {
    Add,
    /// A `but://open` link, at the place in the project it names.
    Link(Vec<(String, String)>),
}

impl Reload {
    pub(super) fn full() -> Self {
        Self {
            full: true,
            refresh_status: true,
            ..Self::default()
        }
    }

    /// The commits and branches, after an operation on them, and the files of the checkouts
    /// whose `HEAD` tree it changed.
    pub(super) fn commits() -> Self {
        Self {
            commits: true,
            ..Self::default()
        }
    }

    /// The uncommitted files of `checkout`, after an operation that changed only them.
    pub(super) fn files(checkout: Checkout) -> Self {
        let mut reload = Self::default();
        reload.add(WatchChange::Files, checkout);
        reload
    }

    /// Add what a watcher invalidated without discarding simultaneous file changes.
    fn add(&mut self, change: WatchChange, checkout: Checkout) {
        match (change, checkout) {
            (WatchChange::Full, _) => self.full = true,
            (WatchChange::Commits, _) => self.commits = true,
            (WatchChange::Forge, _) => {
                self.commits = true;
                self.forge = true;
            }
            (WatchChange::Files, Checkout::Linked(name)) => {
                self.linked.insert(name);
            }
            (WatchChange::Files, Checkout::Main) => self.main = true,
        }
    }

    /// A mutation only waits for the checkouts it actually touched. Otherwise
    /// reconsider all waiting names, including on a fresh listing.
    fn schedule_background(&mut self, settling: bool) -> Option<Reload> {
        if self.full {
            return None;
        }
        if !settling {
            self.linked.extend(self.background.names.iter().cloned());
            return None;
        }
        let mut background = std::mem::take(&mut self.background);
        background.names.retain(|name| !self.linked.contains(name));
        (!background.names.is_empty()).then_some(Reload {
            background,
            ..Reload::default()
        })
    }

    pub(super) fn merge(&mut self, other: Reload) {
        self.full |= other.full;
        self.refresh_status |= other.refresh_status;
        self.commits |= other.commits;
        self.forge |= other.forge;
        self.locks |= other.locks;
        self.main |= other.main;
        self.linked.extend(other.linked);
        self.background.merge(other.background);
    }
}

/// Leave the checkout free between expensive hunk diffs. Saves during the wait share
/// one timer rather than pushing the read out indefinitely while an agent writes.
#[derive(Default)]
pub(super) enum LockRead {
    #[default]
    Ready,
    CoolingUntil(Instant),
    Waiting,
    Reading {
        again: bool,
    },
}

impl LockRead {
    /// `Some` schedules one read of the latest workspace, not the one asking now.
    fn request(&mut self, now: Instant) -> Option<Duration> {
        let wait = match self {
            Self::Ready => Duration::ZERO,
            Self::CoolingUntil(until) => until.saturating_duration_since(now),
            Self::Waiting => return None,
            Self::Reading { again } => {
                *again = true;
                return None;
            }
        };
        *self = Self::Waiting;
        Some(wait)
    }

    fn finish(&mut self, now: Instant) -> bool {
        let again = matches!(self, Self::Reading { again: true });
        *self = Self::CoolingUntil(now + Duration::from_secs(1));
        again
    }
}

/// A drawer can be shown in more than one window. Count its painted rows, not the
/// rows the list builds to measure or animate. A failed watch gets one try per visit.
#[derive(Default)]
pub(super) struct Previews {
    visible: HashMap<ProjectId, usize>,
    pinned: HashSet<ProjectId>,
    /// Open splits retain their status baselines while another page is selected.
    status_projects: HashSet<ProjectId>,
    activity: usize,
    started: HashSet<ProjectId>,
    scheduled: Option<Task<()>>,
}

impl Previews {
    fn has_open_page(&self, id: &ProjectId, selected: Option<&ProjectId>) -> bool {
        selected == Some(id) || self.pinned.contains(id)
    }

    /// Git's timestamps can establish that a project is active, but only status can
    /// reveal more recent edits. Don't scan the rest for a name search.
    fn needs_activity(&self, entry: &ProjectEntry, prefs: &super::Prefs) -> bool {
        if self.activity == 0 || entry.workspace.is_some() || entry.error.is_some() {
            return false;
        }
        let active = entry
            .project
            .last_active
            .is_some_and(ProjectEntry::active_lately);
        prefs.projects_by_activity || (prefs.active_projects_only && !active)
    }

    /// Register the other newly visible rows with `first`. Their rechecks still go through `next`.
    fn registrations(
        &mut self,
        first: ProjectId,
        projects: &[ProjectEntry],
        selected: Option<&ProjectId>,
    ) -> Vec<ProjectId> {
        let mut ids = vec![first];
        for entry in projects {
            if !entry.expanded
                && !self.has_open_page(&entry.id, selected)
                && self.visible.contains_key(&entry.id)
                && !entry.watched()
                && self.started.insert(entry.id.clone())
            {
                ids.push(entry.id.clone());
            }
        }
        ids
    }

    /// Reconsider the current viewport after each pass. An offscreen preview can retire
    /// after its last batch if no split needs its status.
    fn next(
        &mut self,
        projects: &mut [ProjectEntry],
        selected: Option<&ProjectId>,
        prefs: &super::Prefs,
        unseen: &mut IndexMap<ProjectId, Reload>,
        hidden: bool,
    ) -> Option<ProjectId> {
        // A covered window may temporarily stop painting its rows. Keep their subscriptions.
        if hidden {
            return None;
        }
        let mut busy = false;
        let mut first_read = None;
        // Keep the ID, not its queue position: retiring offscreen rows shifts positions.
        let mut refresh: Option<&ProjectId> = None;
        let mut activity = None;
        for entry in projects {
            let id = &entry.id;
            if entry.expanded || self.has_open_page(id, selected) {
                continue;
            }
            busy |= entry.loading;
            if self.visible.contains_key(id) {
                if !entry.watched() && !self.started.contains(id) {
                    first_read.get_or_insert_with(|| id.clone());
                } else if let Some(place) = unseen.get_index_of(id)
                    && refresh.is_none_or(|other| unseen.get_index_of(other) > Some(place))
                {
                    refresh = Some(id);
                }
            } else if self.needs_activity(entry, prefs)
                || (self.activity > 0
                    && (entry.loading
                        || unseen
                            .get(id)
                            .is_some_and(|reload| !reload.background.names.is_empty())))
            {
                activity.get_or_insert_with(|| id.clone());
            } else if !self.status_projects.contains(id) {
                entry.watcher = None;
                self.started.remove(id);
                unseen.shift_remove(id);
            }
        }
        if busy {
            return None;
        }
        let id = first_read.or_else(|| refresh.cloned()).or(activity)?;
        self.started.insert(id.clone());
        Some(id)
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Recovery {
    RetryLoad,
    Reopen,
    CheckFolder,
}

impl ProjectEntry {
    /// Whether the drawer's “Active in the last 7 days” filter includes this timestamp.
    pub fn active_lately(at: i64) -> bool {
        crate::ui::now() - at <= 7 * 24 * 60 * 60
    }

    fn watched(&self) -> bool {
        self.watcher
            .as_ref()
            .is_some_and(|watcher| !watcher.is_closed())
    }

    fn begin_watch(&mut self) -> bool {
        if self.registering || self.watched() {
            return false;
        }
        self.registering = true;
        true
    }

    /// Activation can set a target. Keep the preview's file lists unless a tree or files changed.
    fn activation_reload(&mut self, held: bool) -> Reload {
        let mut reload = if self.watched() && self.workspace.is_some() && self.error.is_none() {
            Reload::commits()
        } else {
            Reload {
                full: true,
                ..Reload::default()
            }
        };
        if held {
            self.loading = false;
            if let Some(queued) = self.queued.take() {
                reload.merge(queued);
            }
        }
        reload
    }

    fn recovery(&self, has_open_page: bool) -> Option<Recovery> {
        if self.loading || (!self.expanded && !has_open_page) {
            return None;
        }
        let watched = self.watched();
        if self.gone {
            // A live monitor reports restoration, even after a failed workspace load.
            return (!watched).then_some(Recovery::CheckFolder);
        }
        if !watched {
            // A successful workspace read doesn't mean the watcher started or stayed alive.
            return Some(Recovery::Reopen);
        }
        if self.error.is_some() {
            // A workspace error can be fixed without a Git event.
            return Some(Recovery::RetryLoad);
        }
        None
    }
}

/// The registry is sorted by name, while the navigator keeps watched projects in user order.
fn same_projects(current: &[ProjectEntry], listed: &[Project]) -> bool {
    if current.len() != listed.len() {
        return false;
    }
    let by_id: HashMap<_, _> = listed
        .iter()
        .map(|project| (&project.id, project))
        .collect();
    current
        .iter()
        .all(|entry| by_id.get(&entry.project.id).copied() == Some(&entry.project))
}

impl Store {
    /// Retain status for selected or split Uncommitted pages, even when off screen.
    pub(super) fn update_status_checkouts(&mut self, cx: &mut Context<Self>) {
        let mut wanted = status_checkouts(self.selection.as_ref(), &self.tilings);
        let status_projects = wanted.keys().cloned().collect();
        let status_changed = self.previews.status_projects != status_projects;
        self.previews.status_projects = status_projects;
        for entry in &mut self.projects {
            if let Some(watcher) = &mut entry.watcher {
                let checkouts = wanted.remove(&entry.id).unwrap_or_default();
                if !watcher.set_checkouts(checkouts) {
                    tracing::warn!(project = %entry.id, "couldn't update status consumers");
                }
            }
        }
        // Only the selected split's panes need foreground reloads.
        let pinned = self
            .pinned()
            .iter()
            .map(|row| row.project().clone())
            .collect();
        let previously_pinned = std::mem::replace(&mut self.previews.pinned, pinned);
        if status_changed || self.previews.pinned != previously_pinned {
            let newly_pinned: Vec<_> = self
                .previews
                .pinned
                .difference(&previously_pinned)
                .cloned()
                .collect();
            for id in newly_pinned {
                self.preview_project(&id, cx);
            }
            self.schedule_previews(cx);
        }
    }

    /// Coalesce available watcher events and reload affected projects.
    pub(super) fn reload_on_change(
        mut changed: mpsc::UnboundedReceiver<Change>,
        cx: &mut Context<Self>,
    ) -> Task<()> {
        cx.spawn(async move |this, cx| {
            while let Some(first) = changed.next().await {
                let events =
                    std::iter::once(first).chain(std::iter::from_fn(|| changed.try_recv().ok()));
                let Ok(()) = this.update(cx, |store, cx| {
                    let mut reloads: IndexMap<ProjectId, Reload> = IndexMap::new();
                    let now = crate::ui::now();
                    for (id, change, checkout, paths) in events {
                        // The monitor may have been retired while its last event was in flight.
                        if !store
                            .project(&id)
                            .is_some_and(|entry| entry.watcher.is_some())
                        {
                            continue;
                        }
                        // What the app's own operations write isn't activity in the checkout,
                        // nor is what a repository cloned inside it writes to its own .git.
                        let own = store.busy_in(&id) || store.own_write(&id, now);
                        let saved = (paths.iter())
                            .filter(|path| !path.split('/').any(|part| part == ".git"))
                            .count();
                        if saved > 0 && !own {
                            store
                                .activity
                                .entry((id.clone(), checkout.clone()))
                                .or_default()
                                .record(now, saved as u32);
                        }
                        reloads.entry(id).or_default().add(change, checkout);
                    }
                    for (id, reload) in reloads {
                        // An operation under way reads these with its own reload, hidden or not.
                        let busy = store.loads_wait_on(&id).is_some();
                        // A settings page can request a first read outside the drawer.
                        let settings = reload.full
                            && !store.previews.started.contains(&id)
                            && store
                                .project(&id)
                                .is_some_and(|entry| entry.workspace.is_none());
                        match !busy && (store.hidden || (!settings && !store.foreground(&id))) {
                            true => store.unseen.entry(id).or_default().merge(reload),
                            false => store.load(&id, reload, cx),
                        }
                    }
                    if !store.hidden && !store.unseen.is_empty() {
                        store.schedule_previews(cx);
                    }
                }) else {
                    break;
                };
            }
        })
    }

    /// Follow whether any of `window` shows. With no window showing, watchers' changes and the
    /// forge poll wait, so an agent writing while the app is behind an editor costs a file
    /// watcher and no more; shown again, each project changed meanwhile loads once.
    pub fn set_visible(&mut self, window: WindowId, visible: bool, cx: &mut Context<Self>) {
        match visible {
            true => self.shown_windows.insert(window),
            false => self.shown_windows.remove(&window),
        };
        let hidden = self.shown_windows.is_empty();
        if self.hidden != hidden {
            tracing::debug!(
                hidden,
                unseen = self.unseen.len(),
                "window visibility changed"
            );
        }
        let shown = self.hidden && !hidden;
        self.hidden = hidden;
        self.show_terminals(cx);
        if self.hidden {
            // Drawn once more, for what moves on screen to stop.
            cx.notify();
            return;
        }
        for (id, reload) in std::mem::take(&mut self.unseen) {
            if self.foreground(&id) {
                self.load(&id, reload, cx);
            } else {
                self.unseen.insert(id, reload);
            }
        }
        self.schedule_previews(cx);
        if self.forge_skipped > 0 {
            self.ask_forges(cx);
        }
        // The mesh isn't read while hidden.
        if shown {
            let selected = self.selection.as_ref().map(Selection::project);
            let missing: Vec<_> = self
                .projects
                .iter()
                .filter(|entry| {
                    !entry.expanded
                        && !entry.watched()
                        && self.previews.has_open_page(&entry.id, selected)
                })
                .map(|entry| entry.id.clone())
                .collect();
            for id in missing {
                self.preview_project(&id, cx);
            }
            self.mesh_read_now();
        }
    }

    pub fn load_projects(&mut self, cx: &mut Context<Self>) {
        let edits = self.project_edits;
        // Started now rather than once the task first runs, which at launch is after the
        // window's first frame.
        let projects = backend::run(backend::list_projects);
        cx.spawn(async move |this, cx| {
            let projects = projects.await;
            this.update(cx, |store, cx| match projects {
                Ok(projects)
                    if store.project_edits != edits
                        || (store.projects_loaded && same_projects(&store.projects, &projects)) => {
                }
                Ok(projects) => store.set_projects(projects, cx),
                Err(err) => store.failed("Couldn't list projects", &err, cx),
            })
            .ok();
        })
        .detach();
    }

    fn set_projects(&mut self, projects: Vec<Project>, cx: &mut Context<Self>) {
        // What was open last time applies to the first listing only; later ones add
        // projects the user just added, which start closed.
        // An empty one, as when the list couldn't be read and was set aside, keeps what was
        // watched for when the projects are back.
        let restored = match projects.is_empty() {
            true => self.restored.clone(),
            false => std::mem::take(&mut self.restored),
        };
        // The first listing, or the first with projects after empty ones.
        let first_load = self.projects.is_empty();
        let mut old: Vec<ProjectEntry> = std::mem::take(&mut self.projects);
        // The watched keep the order they were in, the first listing the saved one.
        let order: Vec<ProjectId> = (old.iter().filter(|entry| entry.expanded))
            .map(|entry| entry.id.clone())
            .chain(
                restored
                    .expanded
                    .iter()
                    .map(|id| ProjectId::from(id.as_str())),
            )
            .collect();
        // Projects to open if they're expanded: the new ones, and the ones whose folder
        // moved.
        let mut open = Vec::new();
        self.projects = projects
            .into_iter()
            .map(|project| {
                let id: ProjectId = project.id.clone().into();
                if let Some(ix) = old.iter().position(|entry| entry.id == id) {
                    let mut entry = old.swap_remove(ix);
                    if entry.project.path != project.path {
                        entry.read();
                        entry.loading = false;
                        entry.queued = None;
                        entry.registering = false;
                        entry.watcher = None;
                        entry.workspace = None;
                        open.push(id);
                    }
                    entry.project = project;
                    return entry;
                }
                open.push(id.clone());
                ProjectEntry {
                    expanded: restored.expanded.iter().any(|saved| saved == id.as_ref()),
                    id,
                    project,
                    workspace: None,
                    error: None,
                    gone: false,
                    target_choice: None,
                    commits_above: None,
                    loading: false,
                    queued: None,
                    registering: false,
                    watcher: None,
                }
            })
            .collect();
        self.order_projects(&order);
        // The listing has every project, loaded or not, so one it doesn't have was removed.
        self.forget_unlisted();
        // On the first launch, the project fetched last is watched, as the one GitButler was
        // last used in.
        if restored.fresh
            && let Some(entry) = (self.projects.iter_mut())
                .filter(|entry| entry.project.last_fetch.is_some())
                .max_by_key(|entry| entry.project.last_fetch)
        {
            entry.expanded = true;
        }
        // A single project is always open, and one left closed, as after removing the
        // others, has nothing loaded or watched yet. Only when the list changed: reading it
        // again as the window comes forward leaves a project the user collapsed alone.
        let changed = first_load || !open.is_empty() || !old.is_empty();
        if changed {
            tracing::debug!(
                listed = self.projects.len(),
                new_or_moved = open.len(),
                removed = old.len(),
                "project list refreshed"
            );
        }
        for removed in old {
            self.previews.started.remove(&removed.id);
            self.unseen.shift_remove(&removed.id);
            self.lock_reads.remove(&removed.id);
        }
        if let [only] = self.projects.as_mut_slice()
            && changed
            && !only.expanded
        {
            only.expanded = true;
            if !open.contains(&only.id) {
                open.push(only.id.clone());
            }
        }
        self.projects_loaded = true;
        if changed {
            self.save_soon(cx);
        }
        // A selected project that went, as when removed, leaves the first open one selected.
        self.close_terminals_gone(cx);
        if (self.selection.as_ref()).is_some_and(|s| self.project(s.project()).is_none()) {
            let first = (self.projects.iter()).find(|entry| entry.expanded);
            self.select(first.map(|entry| Selection::Project(entry.id.clone())), cx);
        }

        open.retain(|id| {
            self.previews.started.remove(id);
            self.foreground(id)
        });
        self.open_projects(open, cx);
        if changed {
            self.schedule_previews(cx);
        }
        if first_load {
            let place = saved::place_to_restore(&restored, |id| {
                self.project(id).is_some_and(|entry| entry.expanded)
            });
            let handed = (restored.handed).filter(|selection| {
                (self.project(selection.project())).is_some_and(|entry| entry.expanded)
            });
            let open = restored
                .selection
                .and_then(|id| self.project(&id).filter(|entry| entry.expanded))
                .or_else(|| self.projects.iter().find(|entry| entry.expanded))
                .map(|entry| Selection::Project(entry.id.clone()));
            match (handed, place) {
                (Some(selection), _) => self.select(Some(selection), cx),
                (None, Some(SavedPlace { project, at })) => cx.emit(StoreEvent::LinkOpened {
                    project: project.into(),
                    at,
                    from: LinkFrom::LastRun,
                }),
                (None, None) => {
                    if let Some(selection) = open {
                        self.select(Some(selection), cx);
                    }
                }
            }
        }
        cx.notify();
    }

    pub fn add_project(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.add_or_open(path, Asked::Add, cx);
    }

    /// Open the project at `path` as a `but://open` link asks, adding it first if it's new, at
    /// the place in it `at` names.
    pub fn open_from_link(
        &mut self,
        path: PathBuf,
        at: Vec<(String, String)>,
        cx: &mut Context<Self>,
    ) {
        self.add_or_open(path, Asked::Link(at), cx);
    }

    /// Add `path` and select it, as `asked`.
    fn add_or_open(&mut self, path: PathBuf, asked: Asked, cx: &mut Context<Self>) {
        self.project_edits += 1;
        cx.spawn(async move |this, cx| {
            let folder = path.clone();
            let result = backend::run(move || {
                let added = backend::add_project(&path)?;
                backend::list_projects().map(|projects| (projects, added))
            })
            .await;
            this.update(cx, |store, cx| match result {
                Ok((projects, (id, existed))) => {
                    store.project_edits += 1;
                    let id = ProjectId::from(id);
                    store.set_projects(projects, cx);
                    store.set_expanded(&id, true, cx);
                    if let Asked::Link(at) = asked {
                        return cx.emit(StoreEvent::LinkOpened {
                            project: id,
                            at,
                            from: LinkFrom::Outside,
                        });
                    }
                    store.select(Some(Selection::Project(id.clone())), cx);
                    match (existed, store.project(&id)) {
                        (true, Some(entry)) => {
                            let name = entry.project.name.clone();
                            store.snack(format!("{name} is already added"), cx)
                        }
                        _ => {
                            // A new user's first project opens the getting-started docs, as in
                            // the desktop app. Any other project listed means the user isn't new,
                            // and a dev build's user is one of us.
                            if store.projects.len() == 1 && !backend::settings::dev_build() {
                                let url = backend::metrics::with_did(crate::help::GETTING_STARTED);
                                cx.open_url(&url);
                            }
                        }
                    }
                }
                Err(err) => match err.downcast::<backend::NotARepository>() {
                    Ok(backend::NotARepository(inside)) if inside.is_empty() => {
                        store.offer_init(folder, cx)
                    }
                    Ok(backend::NotARepository(inside)) => {
                        cx.emit(StoreEvent::RepositoriesInside(folder, inside))
                    }
                    Err(err) => store.failed("Couldn't add the project", &err, cx),
                },
            })
            .ok();
        })
        .detach();
    }

    /// Select `selection` as a `but://open` link asks, as a click on its row does, with its diff
    /// open at `place` if it names one. A commit with its change id `key` is found by it once
    /// rewritten. A place the project doesn't have falls back as any selection does, at once if
    /// the project's read, otherwise once it is, and says `missing`.
    pub(crate) fn select_linked(
        &mut self,
        mut selection: Selection,
        key: Option<String>,
        place: Option<CodePlace>,
        missing: Option<&'static str>,
        cx: &mut Context<Self>,
    ) {
        let project = selection.project().clone();
        // Amended or rebased since the link was written, its commit is found by its change id:
        // now if the project's read, or else by its first read, as one an operation made is.
        let made = match (&selection, key) {
            (Selection::Commit(_, id), Some(key)) => Some(backend::Made {
                id: linked_commit(self.workspace(&project), *id, &key),
                key,
            }),
            _ => None,
        };
        if let Some(made) = &made {
            selection = Selection::Commit(project.clone(), made.id);
        }
        self.linked = missing.map(|missing| (selection.clone(), missing));
        match place {
            Some(place) if self.still_there(&selection) => {
                self.show_file(selection, place, missing.is_some(), cx)
            }
            _ => self.select_by_hand(selection, cx),
        };
        self.made = made;
        // Unlike a click, a link can name what the project doesn't have, which then says so and
        // falls back now rather than at the project's next reload.
        self.land_link(&project, cx);
        self.validate_selection(&project, cx);
    }

    /// Select `id`'s page as a link naming no place in it does, unless the selection's in it
    /// already.
    pub(crate) fn select_opened(&mut self, id: &ProjectId, cx: &mut Context<Self>) {
        if (self.selection.as_ref()).is_none_or(|s| s.project() != id) {
            self.select_by_hand(Selection::Project(id.clone()), cx);
        }
    }

    /// Once `id` is read, say so if what a link selected in it isn't there, before it falls
    /// back.
    fn land_link(&mut self, id: &ProjectId, cx: &mut Context<Self>) {
        if self.workspace(id).is_none() {
            return;
        }
        let Some((linked, missing)) = self.linked.take_if(|(linked, _)| linked.project() == id)
        else {
            return;
        };
        if self.selection.as_ref() == Some(&linked) && !self.still_there(&linked) {
            self.snack_warning(missing, cx);
        }
    }

    /// Offer to make `folder`, which isn't a Git repository, one, then add it.
    fn offer_init(&mut self, folder: PathBuf, cx: &mut Context<Self>) {
        let name = (folder.file_name()).map_or_else(
            || folder.display().to_string(),
            |name| name.to_string_lossy().into_owned(),
        );
        self.error_with_retry(
            format!("{name} isn't a Git repository yet"),
            "GitButler can make it one, as git init does, then add it.",
            "Initialize Git",
            move |_, cx| {
                let folder = folder.clone();
                cx.spawn(async move |this, cx| {
                    let path = folder.clone();
                    let made = backend::run(move || backend::init_repository(&path)).await;
                    this.update(cx, |store, cx| match made {
                        Ok(()) => store.add_project(folder, cx),
                        Err(err) => store.failed("Couldn't initialize Git", &err, cx),
                    })
                    .ok();
                })
                .detach();
            },
            cx,
        );
    }

    /// Take `id` out of GitButler; its repository stays on disk.
    pub fn remove_project(&mut self, id: &ProjectId, cx: &mut Context<Self>) {
        // Removing deletes GitButler's data in the repository, which an operation there would
        // fail partway through for, or write back.
        if self.pending(id, None, false) {
            return self.snack("Wait for its operations to finish, then remove it", cx);
        }
        let removed = id.to_string();
        self.project_edits += 1;
        cx.spawn(async move |this, cx| {
            let result = backend::run(move || {
                backend::remove_project(&removed)?;
                backend::list_projects()
            })
            .await;
            this.update(cx, |store, cx| match result {
                Ok(projects) => {
                    store.project_edits += 1;
                    store.set_projects(projects, cx);
                    store.snack("Project removed", cx);
                }
                Err(err) => store.failed("Couldn't remove the project", &err, cx),
            })
            .ok();
        })
        .detach();
    }

    pub fn set_expanded(&mut self, id: &ProjectId, expanded: bool, cx: &mut Context<Self>) {
        let Some(entry) = self.project_mut(id) else {
            return;
        };
        if entry.expanded == expanded {
            return;
        }
        entry.expanded = expanded;
        // Rows can leave the clip and return while the cards and drawer trade space.
        self.schedule_previews_after(crate::ui::fold::REORDER, cx);
        // Watched, it goes after the others watched; not, back among the rest by name.
        let mut order = self.expanded_ids();
        if expanded {
            order.retain(|other| other != id);
            order.push(id.clone());
        }
        self.order_projects(&order);
        if expanded {
            self.open_project(id, cx);
            self.mesh_read_now();
        } else if self
            .selection
            .as_ref()
            .is_some_and(|selection| selection.project() == id)
        {
            self.select(Some(Selection::Project(id.clone())), cx);
        }
        self.save_soon(cx);
        cx.notify();
    }

    /// Move project `id`'s linked worktree `name` before `before`, or after the others.
    pub fn move_worktree(
        &mut self,
        id: &ProjectId,
        name: &bstr::BStr,
        before: Option<&bstr::BStr>,
        cx: &mut Context<Self>,
    ) {
        let Some(order) = self.prefs.worktree_order.get_mut(id.as_ref()) else {
            return;
        };
        let before = before.map(ToString::to_string);
        if move_before(order, &name.to_string(), before.as_ref()) {
            self.save_soon(cx);
            cx.notify();
        }
    }

    /// `workspace`'s linked worktrees in the order project `id` keeps for them.
    pub fn worktrees_in_order<'a>(
        &self,
        id: &ProjectId,
        workspace: &'a Workspace,
    ) -> Vec<&'a Worktree> {
        let order = (self.prefs.worktree_order.get(id.as_ref())).map_or(&[][..], Vec::as_slice);
        let mut worktrees: Vec<&Worktree> = workspace.worktrees.iter().collect();
        worktrees.sort_by_cached_key(|wt| {
            let name = wt.name.to_string();
            order
                .iter()
                .position(|kept| *kept == name)
                .unwrap_or(usize::MAX)
        });
        worktrees
    }

    /// Keep project `id`'s order to the linked worktrees `workspace` lists, with those shown
    /// since the last load first, as one just recycled or created, and other new ones last.
    /// None listed, as with worktree support off, is more likely than every one removed, so
    /// it keeps the order for when they're back.
    fn order_worktrees(&mut self, id: &ProjectId, workspace: &Workspace, cx: &mut Context<Self>) {
        let listed: Vec<String> = (workspace.worktrees.iter().map(|wt| &wt.name))
            .chain(workspace.archived_worktrees.iter().map(|(name, _)| name))
            .map(ToString::to_string)
            .collect();
        if listed.is_empty() {
            return;
        }
        let shown = (self.workspace(id)).map_or_else(Vec::new, |old| just_shown(old, workspace));
        let order = self.prefs.worktree_order.entry(id.to_string()).or_default();
        let next = ordered(order, &listed, &shown);
        if next != *order {
            *order = next;
            self.save_soon(cx);
        }
    }

    /// List the watched projects as `order` has them, and the others by name.
    pub(super) fn order_projects(&mut self, order: &[ProjectId]) {
        let at = |entry: &ProjectEntry| order.iter().position(|id| *id == entry.id);
        self.projects.sort_by(|a, b| {
            let name = |entry: &ProjectEntry| entry.project.name.to_lowercase();
            at(a).cmp(&at(b)).then_with(|| name(a).cmp(&name(b)))
        });
    }

    fn open_project(&mut self, id: &ProjectId, cx: &mut Context<Self>) {
        self.open_projects(vec![id.clone()], cx);
    }

    /// Discover coverage together. Status reads follow the monitors' initial rechecks.
    fn open_projects(&mut self, ids: Vec<ProjectId>, cx: &mut Context<Self>) {
        let mut batch = None;
        let mut openings = Vec::new();
        for id in ids {
            let activate = self.project(&id).is_some_and(|entry| entry.expanded);
            let preview = !self.foreground(&id) && self.previews.started.contains(&id);
            if activate {
                self.mesh_seed(&id, cx);
            }
            let Some(entry) = self.project_mut(&id) else {
                continue;
            };
            let project = entry.project.clone();
            let start_watch = entry.begin_watch();
            // Hold reloads until registration, unless an earlier load already holds them.
            let held = !std::mem::replace(&mut entry.loading, true);
            let changes = self.changes.clone();
            let pool = start_watch.then(|| {
                batch
                    .get_or_insert_with(backend::watch::defer_registrations)
                    .pool()
            });
            openings.push(async move {
                let watch_id = id.clone();
                let path = project.path.clone();
                let watcher = backend::run(move || {
                    // A preview must not set up the target, prompt for an author or contact a forge.
                    if activate {
                        backend::activate(&project.path)?;
                    }
                    let author_missing = activate
                        && backend::settings::author_missing(&project.path)
                            .is_ok_and(|missing| missing.is_some());
                    let watcher = if let Some(pool) = pool {
                        backend::watch::prepare(&project, pool, move |change, checkout, paths| {
                            changes
                                .unbounded_send((watch_id.clone(), change, checkout, paths))
                                .ok();
                        })
                        .inspect_err(|err| {
                            tracing::warn!("Couldn't watch {}: {err:#}", project.path.display())
                        })
                        .ok()
                    } else {
                        None
                    };
                    Ok((watcher, author_missing))
                })
                .await;
                let failure = backend::load_failure(path.clone(), watcher.as_ref().err()).await;
                move |store: &mut Store, cx: &mut Context<Store>| {
                    let foreground = store.foreground(&id);
                    // If the window was covered during registration, queue the first recheck
                    // in unseen like any later change instead of tearing down the batch.
                    let skip = preview
                        && !foreground
                        && !store.busy_in(&id)
                        && !store.previews.started.contains(&id);
                    let Some(entry) = store.project_mut(&id).filter(|e| e.project.path == path)
                    else {
                        store.schedule_previews(cx);
                        return;
                    };
                    if start_watch {
                        entry.registering = false;
                    }
                    let reload = entry.activation_reload(held);
                    if skip {
                        store.schedule_previews(cx);
                        return;
                    }
                    match watcher {
                        Ok((watcher, author_missing)) => {
                            let start = watcher.filter(|_| !entry.watched());
                            let started = start.is_some();
                            if let Some(start) = start {
                                entry.watcher = Some(start());
                            }
                            if activate && entry.expanded {
                                store.refresh_forge(&id);
                                if author_missing
                                    && !std::mem::replace(&mut store.asked_author, true)
                                {
                                    cx.emit(StoreEvent::AuthorMissing(id.clone()));
                                }
                            }
                            if started {
                                return;
                            }
                        }
                        Err(err) => {
                            tracing::warn!("Couldn't open {}: {err:#}", entry.project.name);
                            entry.failed(&err, failure);
                        }
                    }
                    // Existing or unavailable monitors won't emit an initial recheck.
                    if preview && !foreground && !store.busy_in(&id) {
                        store.unseen.entry(id).or_default().merge(reload);
                        store.schedule_previews(cx);
                    } else {
                        store.load(&id, reload, cx);
                    }
                }
            });
        }
        if openings.is_empty() {
            return;
        }
        cx.spawn(async move |this, cx| {
            let ready = futures::future::join_all(openings).await;
            if let Some(batch) = batch
                && let Err(err) = backend::run(move || Ok(batch.finish()?)).await
            {
                // Gix queues failures on affected monitors so they can retry coverage.
                tracing::warn!(?err, "couldn't install all project watches");
            }
            this.update(cx, |store, cx| {
                for start in ready {
                    start(store, cx);
                }
                store.update_status_checkouts(cx);
            })
            .ok();
        })
        .detach();
    }

    /// Reload `id`'s workspace, coalescing outstanding loads.
    pub fn reload(&mut self, id: &ProjectId, cx: &mut Context<Self>) {
        self.load(id, Reload::full(), cx);
    }

    /// Reload `id` after recovering a folder or changing its target, restarting its watcher
    /// if necessary.
    pub fn reload_or_open(&mut self, id: &ProjectId, cx: &mut Context<Self>) {
        if let Some(entry) = self.project_mut(id)
            && !entry.loading
            && !entry.watched()
        {
            entry.watcher = None;
            self.open_project(id, cx);
        } else {
            self.reload(id, cx);
        }
    }

    /// On activation, recover only what the project monitors can't.
    pub fn recover_projects(&mut self, cx: &mut Context<Self>) {
        // Retry stopped preview monitors through the serial scheduler as well.
        for entry in &self.projects {
            if !entry.loading
                && self.previews.visible.contains_key(&entry.id)
                && !self.foreground(&entry.id)
            {
                if !entry.watched() {
                    self.previews.started.remove(&entry.id);
                } else if entry.error.is_some() && !entry.gone {
                    self.unseen.entry(entry.id.clone()).or_default();
                }
            }
        }
        self.schedule_previews(cx);
        let selected = self.selection.as_ref().map(Selection::project);
        let recoveries: Vec<_> = self
            .projects
            .iter()
            .filter_map(|entry| {
                entry
                    .recovery(self.previews.has_open_page(&entry.id, selected))
                    .map(|action| (entry.id.clone(), action))
            })
            .collect();
        if !recoveries.is_empty() {
            tracing::debug!(
                recoveries = recoveries.len(),
                "recovering projects on activation"
            );
        }
        for (id, recovery) in recoveries {
            match recovery {
                // A failed load already rebuilds the workspace. Keep the monitor's status.
                Recovery::RetryLoad => self.load(&id, Reload::default(), cx),
                Recovery::Reopen => self.reload_or_open(&id, cx),
                Recovery::CheckFolder => self.check_folder(id, cx),
            }
        }
    }

    /// A project missing at startup has no watcher.
    fn check_folder(&self, id: ProjectId, cx: &mut Context<Self>) {
        let Some(path) = self.path(&id) else { return };
        cx.spawn(async move |this, cx| {
            let gone = backend::folder_gone(path.clone()).await;
            this.update(cx, |store, cx| {
                let selected = store.selection.as_ref().map(Selection::project);
                if let Some(entry) = store.project(&id)
                    && entry.project.path == path
                    && entry.recovery(store.previews.has_open_page(&id, selected))
                        == Some(Recovery::CheckFolder)
                    && gone != entry.gone
                {
                    store.reload_or_open(&id, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    fn foreground(&self, id: &ProjectId) -> bool {
        self.previews
            .has_open_page(id, self.selection.as_ref().map(Selection::project))
            || self.project(id).is_some_and(|entry| entry.expanded)
    }

    /// The selected page and settings don't wait behind a slow drawer preview.
    pub fn preview_project(&mut self, id: &ProjectId, cx: &mut Context<Self>) {
        let Some(entry) = self.project(id) else {
            return;
        };
        if self.hidden || entry.expanded {
            return;
        }
        if !entry.loading && !entry.watched() {
            self.open_project(id, cx);
        } else if let Some(reload) = self.unseen.shift_remove(id) {
            self.load(id, reload, cx);
        } else if self.foreground(id) {
            self.read_locks(id, cx);
        }
    }

    /// Track a painted drawer project, or the empty result of an activity filter.
    pub fn drawer_visibility(
        &mut self,
        id: Option<ProjectId>,
        activity: bool,
        shown: bool,
        cx: &mut Context<Self>,
    ) {
        if let Some(id) = id {
            if shown {
                *self.previews.visible.entry(id).or_default() += 1;
            } else if let Some(count) = self.previews.visible.get_mut(&id) {
                *count -= 1;
                if *count == 0 {
                    self.previews.visible.remove(&id);
                    // A brief scroll or resize can otherwise rebuild the shared pool twice.
                    self.schedule_previews_after(crate::ui::fold::REORDER, cx);
                }
            }
        }
        if activity {
            if shown {
                self.previews.activity += 1;
            } else {
                self.previews.activity -= 1;
            }
        }
        self.schedule_previews(cx);
    }

    /// Let all the rows from this frame arrive and leave before choosing the next read.
    pub(super) fn schedule_previews(&mut self, cx: &mut Context<Self>) {
        if self.previews.scheduled.is_none() {
            self.schedule_previews_after(Duration::ZERO, cx);
        }
    }

    fn schedule_previews_after(&mut self, delay: Duration, cx: &mut Context<Self>) {
        self.previews.scheduled = Some(cx.spawn(async move |this, cx| {
            if !delay.is_zero() {
                cx.background_executor().timer(delay).await;
            }
            this.update(cx, |store, cx| {
                store.previews.scheduled = None;
                store.service_previews(cx);
            })
            .ok();
        }));
    }

    fn service_previews(&mut self, cx: &mut Context<Self>) {
        if let Some(id) = self.previews.next(
            &mut self.projects,
            self.selection.as_ref().map(Selection::project),
            &self.prefs,
            &mut self.unseen,
            self.hidden,
        ) {
            if let Some(reload) = self.unseen.shift_remove(&id) {
                self.load(&id, reload, cx);
            } else {
                let ids = self.previews.registrations(
                    id,
                    &self.projects,
                    self.selection.as_ref().map(Selection::project),
                );
                self.open_projects(ids, cx);
            }
        }
    }

    /// Load `id` again: all of it; or its commits and branches, keeping the files shown but
    /// for those `reload` names; or just those files, on top of the commits shown.
    pub(super) fn load(&mut self, id: &ProjectId, mut reload: Reload, cx: &mut Context<Self>) {
        if let Some(pending) = self.unseen.shift_remove(id) {
            reload.merge(pending);
        }
        // While an operation changes `id`, the reload after it reads this too, and loading
        // now would only queue in front of that one.
        if let Some(running) = self.loads_wait_on(id) {
            running.deferred.merge(reload);
            return;
        }
        if let Some(entry) = self.project_mut(id)
            && entry.loading
        {
            entry.queued.get_or_insert_default().merge(reload);
            return;
        }
        if reload.forge
            && self.forge_failed.get(id) != Some(&false)
            && self.project(id).is_some_and(|entry| entry.expanded)
        {
            self.refresh_forge(id);
        }
        let selected = self
            .selection
            .as_ref()
            .filter(|s| s.project() == id)
            .and_then(|selection| self.checkout_of(selection));
        let status_changes = if reload.refresh_status {
            None
        } else {
            self.status_changes(id)
        };
        // Take the operations only once their status scopes have been collected.
        let settles = self.reloads_finished(id);
        let Some(entry) = self.project_mut(id) else {
            self.settled(id, cx);
            return;
        };
        entry.loading = true;
        entry.queued = reload.schedule_background(settles);
        // Only a project with nothing loaded yet shows that it's loading, so other loads start
        // without a redraw.
        if entry.workspace.is_none() {
            cx.notify();
        }
        // A failed load may already have consumed coverage for any checkout. Rebuild
        // from the current snapshots before reusing rows from the workspace again.
        let (shown, kept) = match entry.workspace.as_deref() {
            Some(shown) if reload.full || entry.error.is_some() => {
                (None, backend::Kept::refresh_all(shown))
            }
            Some(shown) if reload.commits => (
                None,
                backend::Kept::from(shown, reload.main, &reload.linked),
            ),
            shown => (shown.cloned(), backend::Kept::default()),
        };
        let path = entry.project.path.clone();
        let mut status = entry.watcher.as_ref().map(|watcher| {
            if !settles && !reload.refresh_status {
                watcher.incremental_status(selected, reload.background)
            } else {
                watcher.status_requests(status_changes)
            }
        });
        let id = id.clone();
        // The main checkout's hunk locks do not change as the navigator fills in.
        let read_locks = shown.is_none() || reload.main || reload.locks;
        cx.spawn(async move |this, cx| {
            let folder = path.clone();
            let result = backend::run(move || {
                let workspace = match shown {
                    Some(shown) => backend::reload_uncommitted_with_status(
                        &path,
                        shown,
                        reload.main,
                        &reload.linked,
                        status.as_mut(),
                    ),
                    None => backend::load_workspace_with_status(&path, kept, status.as_mut()),
                }?;
                let pending = status.map(|status| status.remaining()).unwrap_or_default();
                Ok((workspace, pending))
            })
            .await;
            let failure = backend::load_failure(folder.clone(), result.as_ref().err()).await;
            this.update(cx, |store, cx| {
                // One that started before the project's operation finished, landing in front
                // of the reload after it, doesn't show what the operation did yet.
                let fresh = settles || !store.awaits_reload(&id);
                if settles {
                    store.run_done(&id, cx);
                }
                let foreground = store.foreground(&id);
                let Some(entry) = store
                    .project_mut(&id)
                    .filter(|entry| entry.project.path == folder)
                else {
                    store.schedule_previews(cx);
                    store.settled(&id, cx);
                    return;
                };
                entry.loading = false;
                let mut queued = entry.queued.take();
                let first_read = entry.workspace.is_none();
                match result {
                    Ok((workspace, pending)) => {
                        if entry.watcher.is_some() && !pending.names.is_empty() {
                            let next = if store.hidden || !foreground {
                                store.unseen.entry(id.clone()).or_default()
                            } else {
                                queued.get_or_insert_default()
                            };
                            next.background.merge(pending);
                        }
                        store.workspace_loaded(&id, workspace, fresh, cx);
                        if read_locks && foreground {
                            store.read_locks(&id, cx);
                        }
                    }
                    Err(err) => entry.failed(&err, failure),
                }
                // Checking against a stale one could drop a selection the operation just made.
                if fresh {
                    store.close_terminals_gone(cx);
                    store.land_link(&id, cx);
                    store.validate_selection(&id, cx);
                }
                // A commit's row is only found once its project is read, so the tiling a
                // restart handed over for it shows from here.
                if first_read
                    && (store.selection.as_ref()).is_some_and(|s| *s.project() == id)
                    && store.tiling().is_some()
                {
                    store.show_terminals(cx);
                    store.tiling_changed(cx);
                }
                if settles {
                    store.settled(&id, cx);
                }
                cx.emit(StoreEvent::Loaded(id.clone()));
                store.briefs_project_loaded(&id, cx);
                cx.notify();
                if let Some(queued) = queued {
                    store.load(&id, queued, cx);
                }
                if !foreground {
                    store.schedule_previews(cx);
                }
            })
            .ok();
        })
        .detach();
    }

    fn read_locks(&mut self, id: &ProjectId, cx: &mut Context<Self>) {
        let read = self.lock_reads.entry(id.clone()).or_default();
        let Some(wait) = read.request(Instant::now()) else {
            return;
        };
        if wait.is_zero() {
            return self.start_lock_read(id, cx);
        }
        let id = id.clone();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(wait).await;
            this.update(cx, |store, cx| store.start_lock_read(&id, cx))
                .ok();
        })
        .detach();
    }

    fn start_lock_read(&mut self, id: &ProjectId, cx: &mut Context<Self>) {
        if !matches!(self.lock_reads.get(id), Some(LockRead::Waiting)) {
            return;
        }
        self.lock_reads.remove(id);
        if !self.foreground(id) {
            return;
        }
        if self.hidden {
            self.unseen.entry(id.clone()).or_default().locks = true;
            return;
        }
        if let Some(running) = self.loads_wait_on(id) {
            running.deferred.locks = true;
            return;
        }
        let input = self.workspace(id).map(Workspace::lock_input);
        let (Some(path), Some(input)) = (self.path(id), input) else {
            return;
        };
        self.lock_reads
            .insert(id.clone(), LockRead::Reading { again: false });
        let id = id.clone();
        cx.spawn(async move |this, cx| {
            let read = backend::run(move || backend::locks::read_locks(&path, input)).await;
            this.update(cx, |store, cx| {
                let Some(state) = store.lock_reads.get_mut(&id) else {
                    return;
                };
                let again = state.finish(Instant::now());
                let locks = read.unwrap_or_else(|err| {
                    tracing::debug!("couldn't read what {id}'s changes build on: {err:#}");
                    Default::default()
                });
                if store.locks.get(&id) != Some(&locks) {
                    store.locks.insert(id.clone(), locks);
                    // Its lock may have gone from under the pointer, which then never leaves it.
                    store.lock_hovered.take_if(|(project, _)| *project == id);
                    cx.notify();
                }
                if again {
                    store.read_locks(&id, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// `fresh` is false for a load that started before the project's operation finished.
    fn workspace_loaded(
        &mut self,
        id: &ProjectId,
        workspace: Workspace,
        fresh: bool,
        cx: &mut Context<Self>,
    ) {
        // While a commit is being edited there's nothing else to look at or act on than its
        // files, and what was seen waits for the workspace to come back.
        if workspace.editing.is_some() {
            if let Some(entry) = self.project_mut(id) {
                entry.workspace = Some(Rc::new(workspace));
                entry.read();
            }
            let elsewhere = (self.selection.as_ref()).is_some_and(|s| {
                s.project() == id
                    && !matches!(
                        s,
                        Selection::Project(_) | Selection::Uncommitted(_, Checkout::Main)
                    )
            });
            if elsewhere {
                self.select(Some(Selection::Uncommitted(id.clone(), Checkout::Main)), cx);
            }
            return;
        }
        let seen_changed = self.update_seen(id, &workspace, fresh);
        self.note_arrivals(id, &workspace);
        // An agent amending or rebasing the selected commit gives it a new id but keeps its
        // change id, or with plain Git its author, time and message; stay on it.
        // One that's gone, as one discarded, leaves the commit in its place selected (see
        // `commit_in_place`).
        // A selected branch renamed, as an agent names one, is followed by its newest commit.
        // One gone otherwise, as one deleted elsewhere or renamed with no commit to follow it
        // by, leaves the branch now in its place selected, as the TUI does.
        let old = self.workspace(id);
        let renamed = renamed(old, &workspace);
        let (rewritten, instead) = match &self.selection {
            Some(Selection::Commit(project, commit)) if project == id => {
                let followed = follow_by_key(old, &workspace, *commit).or_else(|| {
                    let made = (self.made.as_ref()).filter(|made| made.id == *commit)?;
                    workspace.find_commit_by_key(&made.key).map(|c| c.id)
                });
                match followed {
                    Some(new) => ((new != *commit).then_some((*commit, new)), None),
                    None => (None, commit_in_place(old, &workspace, project, *commit)),
                }
            }
            Some(Selection::Branch(project, ref_name)) if project == id => {
                let to = (renamed.iter())
                    .find(|(from, _)| from == ref_name)
                    .map(|(_, to)| Some(to.clone()));
                let in_place = || {
                    let old = old?;
                    let (lane, _) = old.lane_of(ref_name.as_ref())?;
                    let before: Vec<_> = old.branches_in(&lane.checkout).collect();
                    let after: Vec<_> = workspace.branches_in(&lane.checkout).collect();
                    let branch = backend::in_place_of(&before, ref_name.as_ref(), &after)?;
                    Some(branch.ref_name.clone())
                };
                let gone = workspace.find_branch(ref_name.as_ref()).is_none();
                let branch = to.or_else(|| gone.then(in_place).flatten());
                (
                    None,
                    branch.map(|branch| Selection::Branch(id.clone(), branch)),
                )
            }
            _ => (None, None),
        };
        // Gone from a linked worktree still there with nothing in its place, as when an agent
        // checked out another branch in it, the worktree stays selected rather than the main
        // checkout.
        let home = (self.selection.as_ref())
            .filter(|s| s.project() == id && rewritten.is_none() && instead.is_none())
            .filter(|s| match s {
                // One being made isn't listed until it's made.
                Selection::Branch(_, branch) => {
                    workspace.find_branch(branch.as_ref()).is_none()
                        && (self.new_branch(id))
                            .is_none_or(|(new, _)| new.branch.ref_name != *branch)
                }
                Selection::Commit(_, commit) => workspace.find_commit(*commit).is_none(),
                _ => false,
            })
            .and_then(|s| self.worktree_for(s))
            .map(|worktree| worktree.name.clone())
            .filter(|name| workspace.worktrees.iter().any(|w| w.name == *name));
        // Picks follow rewritten commits the same way, and go when a commit is gone.
        if !self.picked.is_empty() && self.selection.as_ref().is_some_and(|s| s.project() == id) {
            let mut picks = std::mem::take(&mut self.picked);
            let old = self.workspace(id);
            picks.follow(|commit| follow_by_key(old, &workspace, *commit));
            self.picked = picks;
        }
        // The row a project was left on follows its commit too.
        if let Some(Selection::Commit(_, commit)) = self.left_on.get(id)
            && let Some(new) = follow_by_key(self.workspace(id), &workspace, *commit)
        {
            (self.left_on).insert(id.clone(), Selection::Commit(id.clone(), new));
        }
        // And what its checkouts were.
        let followed: Vec<_> = (self.left_in.iter())
            .filter(|((project, _), _)| project == id)
            .filter_map(|(at, left)| match left {
                Selection::Commit(_, commit) => {
                    let new = follow_by_key(self.workspace(id), &workspace, *commit)?;
                    Some((at.clone(), Selection::Commit(id.clone(), new)))
                }
                _ => None,
            })
            .collect();
        self.left_in.extend(followed);
        // What's being dragged follows too, so letting go still lands it.
        if let Some(mut dragged) = self.dragging.take_if(|dragged| dragged.project == *id) {
            match follow_dragged(&mut dragged.what, self.workspace(id), &workspace) {
                true => self.dragging = Some(dragged),
                false => self.snack("What's being dragged changed, so it won't land", cx),
            }
        }
        // A move follows its commits the same way, and the commit or branch they'd land at,
        // and ends once one is gone rather than land them elsewhere.
        if let Some(mut moving) = self.moving.take_if(|moving| moving.project == *id) {
            match follow_move(&mut moving, self.workspace(id), &workspace) {
                true => self.moving = Some(moving),
                false => self.snack("What was being moved changed, so the move ended", cx),
            }
        }
        self.remember_commits(id, &workspace, cx);
        self.order_worktrees(id, &workspace, cx);
        if let Some(entry) = self.project_mut(id) {
            // Archiving can change only the database; edit mode temporarily lists no worktrees.
            if workspace.editing.is_none()
                && entry.workspace.as_ref().is_some_and(|old| {
                    let names = |ws: &Workspace| -> HashSet<bstr::BString> {
                        ws.worktrees.iter().map(|w| w.name.clone()).collect()
                    };
                    names(old) != names(&workspace)
                        || old.archived_worktrees != workspace.archived_worktrees
                })
                && let Some(watcher) = &entry.watcher
            {
                watcher.reconcile_subscriptions();
            }
            entry.workspace = Some(Rc::new(workspace));
            entry.read();
        }
        if let Some((from, to)) = rewritten {
            let picked = std::mem::take(&mut self.picked);
            self.select_followed(id.clone(), from, to, cx);
            self.picked = picked;
        }
        if let Some(instead) = instead {
            self.select(Some(instead), cx);
        }
        if let Some(name) = home {
            self.select(
                Some(Selection::Checkout(id.clone(), Checkout::Linked(name))),
                cx,
            );
        }
        // A stack goes by its bottom branch, so it follows that one's rename.
        if let Some(Selection::Stack(project, bottom)) = &self.selection
            && project == id
            && let Some((_, to)) = renamed.iter().find(|(from, _)| from == bottom)
        {
            self.select(Some(Selection::Stack(id.clone(), Some(to.clone()))), cx);
        }
        for (from, to) in renamed {
            cx.emit(StoreEvent::Renamed(id.clone(), from, to));
        }
        // Not on every load, as an agent writing reloads often, and quitting saves anyway.
        if seen_changed {
            self.save_soon(cx);
        }
    }
}

/// The branches of `old` renamed in `new`, by full ref, from and to: gone by name while their
/// newest commit is on a branch `new` named, in a linked worktree too. One deleted from a
/// stack isn't renamed to the branch that was there before and took its commits, nor to no
/// name, as its commits left unnamed.
fn renamed(old: Option<&Workspace>, new: &Workspace) -> Vec<(Option<FullName>, FullName)> {
    (old.iter().flat_map(|old| old.all_branches()))
        .filter(|branch| new.find_branch(branch.ref_name.as_ref()).is_none())
        .filter_map(|branch| {
            let newest = follow_by_key(old, new, branch.commits.first()?.id)?;
            let (now, _) = new.find_commit(newest)?;
            let to = (now.ref_name.clone())
                .filter(|to| old.is_some_and(|old| old.find_branch(Some(to)).is_none()))?;
            Some((branch.ref_name.clone(), to))
        })
        .collect()
}

/// Follow the commits, branch, files or linked worktree `moving` moves, and where it lands
/// them, from `old` to `new`, saying whether they're all still there.
fn follow_move(moving: &mut Move, old: Option<&Workspace>, new: &Workspace) -> bool {
    match &mut moving.what {
        // As they would if they were dragged.
        Moving::Files(changes) => {
            if !follow_changes(changes, old, new) {
                return false;
            }
        }
        // A project's card and a terminal are where they are whatever the workspace has.
        Moving::Project(_) | Moving::Terminal { .. } => return true,
        Moving::Worktree { name, .. } => {
            if new.find_worktree(name.as_ref()).is_none() {
                return false;
            }
        }
        Moving::Commits(commits) => {
            let followed: Option<Arc<[CommitId]>> = (commits.iter())
                .map(|commit| follow_by_key(old, new, *commit))
                .collect();
            let Some(followed) = followed else {
                return false;
            };
            *commits = followed;
        }
        Moving::Branch(branch) => {
            if new.find_branch(Some(branch)).is_none() {
                return false;
            }
        }
        // Commits from outside the workspace stay as they are, as no rewrite here moves them.
        Moving::Copies(_) => {}
    }
    match &mut moving.at {
        Stop::In(Destination::AboveCommit(commit) | Destination::BelowCommit(commit)) => {
            (follow_by_key(old, new, *commit).map(|followed| *commit = followed)).is_some()
        }
        Stop::In(Destination::Branch(branch)) | Stop::NewBranch { beside: branch, .. } => {
            new.find_branch(Some(branch)).is_some()
        }
        Stop::Into(Target::Commit(commit)) => {
            (follow_by_key(old, new, *commit).map(|followed| *commit = followed)).is_some()
        }
        Stop::Into(Target::Branch(branch)) => new.find_branch(Some(branch)).is_some(),
        Stop::Into(Target::Uncommitted(checkout)) => new.uncommitted_in(checkout).is_some(),
        // One it'd go before that's gone puts it after the others.
        Stop::NewStack { .. } | Stop::Card(_) | Stop::Worktree(_) | Stop::Terminal { .. } => true,
    }
}

/// Follow what's dragged from `old` to where its commits are in `new`. False once it
/// changed past following.
fn follow_dragged(what: &mut Moving, old: Option<&Workspace>, new: &Workspace) -> bool {
    match what {
        Moving::Commits(commits) => {
            let followed: Option<Arc<[CommitId]>> = (commits.iter())
                .map(|commit| follow_from_workspace(old, new, *commit))
                .collect();
            followed.map(|followed| *commits = followed).is_some()
        }
        Moving::Files(changes) => follow_changes(changes, old, new),
        // A branch goes when it's gone, as when renamed.
        Moving::Branch(ref_name) => new.find_branch(Some(ref_name)).is_some(),
        Moving::Worktree { name, .. } => new.find_worktree(name.as_ref()).is_some(),
        // None of these are carried by the pointer, which moves them itself.
        Moving::Project(_) | Moving::Terminal { .. } | Moving::Copies(_) => true,
    }
}

/// Follow `changes` from `old` to where they are in `new`. False once they changed past
/// following.
fn follow_changes(changes: &mut Changes, old: Option<&Workspace>, new: &Workspace) -> bool {
    let Changes {
        from,
        worktree,
        files,
    } = changes;
    match from {
        // Some of a commit's file goes once the commit is rewritten, as the lines
        // picked may have moved with it, and a file of several commits once any of the later
        // ones is, as it names them as they were.
        Some(commit) => follow_from_workspace(old, new, *commit)
            .filter(|now| now == commit || files.iter().all(|f| f.hunks.is_none()))
            .filter(|_| {
                let mut later = files.iter().flat_map(|f| f.made_by.iter().skip(1));
                later.all(|later| new.find_commit(*later).is_some())
            })
            .map(|new| *commit = new)
            .is_some(),
        // Uncommitted files go when one of them is no longer uncommitted, and some of
        // a file once it changed, as the lines picked may have moved under the pick; a linked
        // worktree's whole file too, as what an agent wrote since would go along unseen, out
        // of its worktree, which undo can't bring back.
        None => {
            let uncommitted = new.uncommitted_in(worktree);
            let same = |f: &Selected, u: &FileChange| {
                (f.hunks.is_none() && !worktree.is_linked())
                    || (u.modified, u.size, u.lines) == (f.file.modified, f.file.size, f.file.lines)
            };
            uncommitted.is_some_and(|uncommitted| {
                // By path, as all of thousands can be dragged, and this runs on every reload.
                let by_path: HashMap<&str, &FileChange> =
                    (uncommitted.iter()).map(|u| (u.path.as_str(), u)).collect();
                (files.iter())
                    .all(|f| (by_path.get(f.file.path.as_str())).is_some_and(|u| same(f, u)))
            })
        }
    }
}

/// Where `commit` is in `new`, as [`follow_by_key`] says while `old` has it, and as it is when
/// it's from outside the workspace, as the target's history, which no rewrite here moves.
fn follow_from_workspace(
    old: Option<&Workspace>,
    new: &Workspace,
    commit: CommitId,
) -> Option<CommitId> {
    match old.is_some_and(|old| old.find_commit(commit).is_some()) {
        true => follow_by_key(old, new, commit),
        false => Some(commit),
    }
}

/// The id a link's commit `id`, with change id `key`, goes by in `workspace`: its own while it's
/// there, or once an agent amended or rebased it, that of the commit that kept `key`. With
/// neither it stays `id`, which the link then says is gone, as it does until the project's read.
fn linked_commit(workspace: Option<&Workspace>, id: CommitId, key: &str) -> CommitId {
    (workspace.filter(|workspace| workspace.find_commit(id).is_none()))
        .and_then(|workspace| workspace.find_commit_by_key(key))
        .map_or(id, |commit| commit.id)
}

/// Where `old`'s commit `commit` is in `new`, if it's still there: under the same id, or
/// under the new id that amending or rebasing it gave it, which keeps its key, or after Git
/// rewrote it without the key, what Git kept, as unread marks pair them.
fn follow_by_key(old: Option<&Workspace>, new: &Workspace, commit: CommitId) -> Option<CommitId> {
    if new.find_commit(commit).is_some() {
        return Some(commit);
    }
    let (_, old) = old?.find_commit(commit)?;
    (new.find_commit_by_key(&old.key))
        .or_else(|| new.commits().find(|c| c.authored == old.authored))
        .map(|c| c.id)
}

/// What's selected in place of `project`'s commit `id` of `old`, gone from `new`: the next
/// commit down in its branch that's still there, else the nearest one up, as the TUI goes on
/// after a discard, or with none, the branch if it's still there.
fn commit_in_place(
    old: Option<&Workspace>,
    new: &Workspace,
    project: &ProjectId,
    id: CommitId,
) -> Option<Selection> {
    let (branch, _) = old?.find_commit(id)?;
    let at = branch.commits.iter().position(|commit| commit.id == id)?;
    let (above, from) = branch.commits.split_at_checked(at)?;
    // Each followed as `follow_by_key` does, but with `new` indexed once and the old commit at
    // hand: finding each again in both, a debug build took 0.8s for a branch of 20,000 gone.
    let ids: HashSet<CommitId> = new.commits().map(|commit| commit.id).collect();
    let (mut keys, mut authored) = (HashMap::new(), HashMap::new());
    for commit in new.commits() {
        keys.entry(commit.key.as_str()).or_insert(commit.id);
        authored
            .entry(commit.authored.as_str())
            .or_insert(commit.id);
    }
    let next = (from.iter().skip(1).chain(above.iter().rev())).find_map(|commit| {
        (ids.contains(&commit.id).then_some(commit.id))
            .or_else(|| keys.get(commit.key.as_str()).copied())
            .or_else(|| authored.get(commit.authored.as_str()).copied())
    });
    match next {
        Some(next) => Some(Selection::Commit(project.clone(), next)),
        None => {
            let ref_name = branch.ref_name.clone()?;
            (new.find_branch(Some(&ref_name)).is_some())
                .then(|| Selection::Branch(project.clone(), Some(ref_name)))
        }
    }
}

/// Why a project didn't load: plainly when its folder or repository is gone, its index
/// sparse or commits were made on top of its workspace commit, otherwise as reported.
pub(super) fn load_error(failure: &backend::LoadFailure, err: &anyhow::Error) -> SharedString {
    if failure.folder_gone {
        "This project folder isn’t there any more.".into()
    } else if failure.repo_gone {
        "This project folder isn’t a Git repository any more.".into()
    } else if failure.sparse_index {
        "GitButler can't read a sparse index yet. `git sparse-checkout reapply \
         --no-sparse-index` keeps the sparse checkout and makes it readable."
            .into()
    } else if let Some(above) = failure.commits_above {
        format!(
            "{} on top of gitbutler/workspace came from outside GitButler, as from \
             `git commit`. Uncommitting keeps the changes, to commit to a branch.",
            crate::ui::plural(above.count, "commit")
        )
        .into()
    } else {
        backend::read_failure(err).into()
    }
}

/// File-status consumers across all open splits, shared when several tiles show one checkout.
fn status_checkouts(
    selection: Option<&Selection>,
    tilings: &HashMap<RowKey, Tiling>,
) -> HashMap<ProjectId, Vec<Checkout>> {
    let mut wanted: HashMap<ProjectId, Vec<Checkout>> = HashMap::new();
    let tiled = tilings.iter().flat_map(|(row, tiling)| {
        tiling
            .areas()
            .into_iter()
            .filter_map(move |(tile, _)| match tile.shows(row) {
                RowKey::Row(selection) | RowKey::Changes(selection) => Some(selection.clone()),
                RowKey::Commit(..) | RowKey::Tab(..) => None,
            })
    });
    for selection in selection.cloned().into_iter().chain(tiled) {
        if let Selection::Uncommitted(project, checkout) = selection {
            let checkouts = wanted.entry(project).or_default();
            if !checkouts.contains(&checkout) {
                checkouts.push(checkout);
            }
        }
    }
    wanted
}

/// Move `item` in `order` before `before`, or last, and whether it was there to move.
fn move_before<T: PartialEq>(order: &mut Vec<T>, item: &T, before: Option<&T>) -> bool {
    let Some(from) = order.iter().position(|other| other == item) else {
        return false;
    };
    if before == Some(item) {
        return false;
    }
    let item = order.remove(from);
    let at = before
        .and_then(|before| order.iter().position(|other| other == before))
        .unwrap_or(order.len());
    order.insert(at, item);
    true
}

/// The linked worktrees `new` lists that `old` didn't, as one created or shown again. With none
/// in `old`, as in edit mode or with worktree support off, they're all back rather than new.
fn just_shown(old: &Workspace, new: &Workspace) -> Vec<String> {
    if old.worktrees.is_empty() {
        return Vec::new();
    }
    (new.worktrees.iter())
        .filter(|wt| old.find_worktree(wt.name.as_ref()).is_none())
        .map(|wt| wt.name.to_string())
        .collect()
}

/// `order` with only the names `listed`: those of them `shown` first, then the others it has,
/// then the others new to it, both groups of new ones as `listed` has them.
fn ordered(order: &[String], listed: &[String], shown: &[String]) -> Vec<String> {
    let first = listed.iter().filter(|name| shown.contains(name));
    let kept = (order.iter()).filter(|name| listed.contains(name) && !shown.contains(name));
    let new = (listed.iter()).filter(|name| !order.contains(name) && !shown.contains(name));
    first.chain(kept).chain(new).cloned().collect()
}

#[cfg(test)]
mod tests {
    use crate::backend::model::build::{branch, full, workspace, worktree};
    use crate::backend::watch::{Change, Watcher};
    use crate::backend::{CommitId, Workspace, short_ref};
    use crate::state::Selection;

    use super::{Previews, Project, ProjectEntry, Recovery, Reload};
    use crate::state::Prefs;

    fn project(id: &'static str) -> ProjectEntry {
        ProjectEntry {
            project: Project {
                id: id.into(),
                name: id.into(),
                path: id.into(),
                last_active: None,
                last_fetch: None,
            },
            id: id.into(),
            expanded: false,
            workspace: None,
            error: None,
            gone: false,
            target_choice: None,
            commits_above: None,
            loading: false,
            queued: None,
            registering: false,
            watcher: None,
        }
    }

    #[test]
    fn previews_follow_the_current_viewport_one_at_a_time() {
        let mut previews = Previews::default();
        let mut projects = [project("a"), project("b"), project("c")];
        let mut unseen = Default::default();
        let prefs = Prefs::default();
        let mut next = |previews: &mut Previews, projects: &mut [ProjectEntry], hidden| {
            previews.next(projects, None, &prefs, &mut unseen, hidden)
        };
        assert_eq!(
            next(&mut previews, &mut projects, false),
            None,
            "a closed drawer does not read projects"
        );
        previews.visible.insert("b".into(), 1);
        assert_eq!(
            next(&mut previews, &mut projects, true),
            None,
            "hidden windows don't start previews"
        );
        assert_eq!(
            next(&mut previews, &mut projects, false).as_deref(),
            Some("b"),
            "only the visible project opens"
        );
        projects[1].loading = true;
        previews.visible.clear();
        previews.visible.insert("a".into(), 1);
        assert_eq!(
            next(&mut previews, &mut projects, false),
            None,
            "a read already underway holds off the next one"
        );
        previews.visible.clear();
        previews.visible.insert("c".into(), 1);
        projects[1].loading = false;
        assert_eq!(
            next(&mut previews, &mut projects, false).as_deref(),
            Some("c"),
            "rows scrolled past are not queued"
        );
        assert_eq!(
            next(&mut previews, &mut projects, false),
            None,
            "a failed watcher doesn't cause a retry loop"
        );
    }

    #[test]
    fn covering_the_window_retains_preview_watches_and_pending_changes() {
        let mut previews = Previews::default();
        let mut projects = [project("ready"), project("registering")];
        let (watcher, receiver) = Watcher::channel();
        projects[0].watcher = Some(watcher);
        for entry in &projects {
            previews.started.insert(entry.id.clone());
        }
        let mut unseen = indexmap::IndexMap::from([(projects[0].id.clone(), Reload::commits())]);
        assert_eq!(
            previews.next(&mut projects, None, &Prefs::default(), &mut unseen, true),
            None
        );
        assert!(!receiver.is_closed());
        assert!(previews.started.contains(&projects[1].id));
        previews.visible.insert(projects[0].id.clone(), 1);
        assert_eq!(
            previews
                .next(&mut projects, None, &Prefs::default(), &mut unseen, false)
                .as_deref(),
            Some("ready")
        );
        assert!(!receiver.is_closed());
        assert!(
            !previews.started.contains(&projects[1].id),
            "the visible window decides which rows left"
        );
    }

    #[test]
    fn visible_previews_register_together_and_recheck_one_at_a_time() {
        let mut previews = Previews::default();
        let mut projects = ["a", "b", "hidden", "selected", "expanded"].map(project);
        projects[4].expanded = true;
        let selected = "selected".into();
        for id in ["a", "b", "selected", "expanded"] {
            previews.visible.insert(id.into(), 1);
        }
        let mut unseen = indexmap::IndexMap::new();
        let next = |previews: &mut Previews, projects: &mut [ProjectEntry], unseen: &mut _| {
            previews.next(projects, Some(&selected), &Prefs::default(), unseen, false)
        };
        let first =
            next(&mut previews, &mut projects, &mut unseen).expect("a first visible preview");
        let ids = previews.registrations(first, &projects, Some(&selected));
        assert_eq!(ids, vec![projects[0].id.clone(), projects[1].id.clone()]);
        for id in ids {
            let mut recheck = Reload::default();
            recheck.add(Change::Full, crate::backend::Checkout::Main);
            unseen.insert(id, recheck);
        }
        let first = next(&mut previews, &mut projects, &mut unseen).expect("initial recheck");
        assert_eq!(first.as_ref(), "a");
        unseen.shift_remove(&first);
        projects[0].loading = true;
        assert_eq!(next(&mut previews, &mut projects, &mut unseen), None);
        projects[0].loading = false;
        assert_eq!(
            next(&mut previews, &mut projects, &mut unseen).as_deref(),
            Some("b")
        );
    }

    #[test]
    fn visible_previews_start_before_a_busy_project_refreshes() {
        let mut previews = Previews::default();
        let mut projects = [project("busy"), project("new")];
        let (watcher, _requests) = Watcher::channel();
        projects[0].watcher = Some(watcher);
        previews.visible.insert("busy".into(), 1);
        previews.visible.insert("new".into(), 1);
        let mut unseen = indexmap::IndexMap::from([("busy".into(), Reload::commits())]);
        let mut next = || previews.next(&mut projects, None, &Prefs::default(), &mut unseen, false);
        assert_eq!(
            next().as_deref(),
            Some("new"),
            "watcher events cannot starve a visible project's first read"
        );
        assert_eq!(
            next().as_deref(),
            Some("busy"),
            "the pending refresh still gets its turn"
        );
    }

    #[test]
    fn visible_previews_refresh_in_request_order_even_when_every_read_gets_an_event() {
        let mut previews = Previews::default();
        let mut projects = [project("a"), project("b"), project("c")];
        let mut unseen = indexmap::IndexMap::new();
        for entry in &projects {
            previews.visible.insert(entry.id.clone(), 1);
            previews.started.insert(entry.id.clone());
            unseen.insert(entry.id.clone(), Reload::commits());
        }
        for expected in ["a", "b", "c", "a", "b", "c"] {
            let id = previews
                .next(&mut projects, None, &Prefs::default(), &mut unseen, false)
                .unwrap();
            assert_eq!(id.as_ref(), expected);
            unseen.shift_remove(&id);
            unseen.entry(id).or_default().merge(Reload::commits());
        }
    }

    #[test]
    fn activity_reads_follow_visible_rows_and_release_their_monitors() {
        let mut previews = Previews::default();
        let mut projects = [project("offscreen"), project("visible")];
        let mut unseen = Default::default();
        let prefs = Prefs {
            projects_by_activity: true,
            ..Default::default()
        };
        assert_eq!(
            previews.next(&mut projects, None, &prefs, &mut unseen, false),
            None,
            "sorting alone does nothing with the drawer closed"
        );
        previews.activity = 1;
        previews.visible.insert("visible".into(), 1);
        assert_eq!(
            previews
                .next(&mut projects, None, &prefs, &mut unseen, false)
                .as_deref(),
            Some("visible"),
            "sort keys wait for visible rows"
        );
        let (watcher, visible) = Watcher::channel();
        projects[1].watcher = Some(watcher);
        assert_eq!(
            previews
                .next(&mut projects, None, &prefs, &mut unseen, false)
                .as_deref(),
            Some("offscreen"),
            "status can reveal activity not recorded by Git"
        );
        let (watcher, offscreen) = Watcher::channel();
        projects[0].watcher = Some(watcher);
        projects[0].workspace = Some(workspace(vec![], vec![]).into());
        assert_eq!(
            previews.next(&mut projects, None, &prefs, &mut unseen, false),
            None,
            "a cached activity value needs no second read"
        );
        assert!(
            offscreen.is_closed() && !visible.is_closed(),
            "only visible rows keep streaming status"
        );
        unseen.insert("visible".into(), Reload::commits());
        previews.visible.clear();
        previews.activity = 0;
        assert_eq!(
            previews.next(&mut projects, None, &prefs, &mut unseen, false),
            None,
            "leaving discards delayed monitor events"
        );
        assert!(
            visible.is_closed() && unseen.is_empty(),
            "no preview watcher or postponed read remains"
        );
    }

    #[test]
    fn filtering_only_reads_projects_whose_activity_is_unknown() {
        let mut entry = project("filtered");
        let previews = Previews {
            activity: 1,
            ..Default::default()
        };
        let prefs = Prefs {
            active_projects_only: true,
            ..Default::default()
        };
        assert!(
            previews.needs_activity(&entry, &prefs),
            "a recent working file could bring the project into view"
        );
        entry.project.last_active = Some(crate::ui::now());
        assert!(
            !previews.needs_activity(&entry, &prefs),
            "recent Git activity is enough for the filter"
        );
    }

    #[test]
    fn watching_a_preview_reuses_pending_and_live_registrations() {
        let mut entry = project("preview");
        assert!(entry.begin_watch());
        entry.expanded = true;
        assert!(
            !entry.begin_watch(),
            "the preview batch is still installing"
        );
        let (watcher, receiver) = Watcher::channel();
        entry.registering = false;
        entry.watcher = Some(watcher);
        entry.workspace = Some(workspace(vec![], vec![]).into());
        assert!(!entry.begin_watch());
        let reload = entry.activation_reload(true);
        assert!(reload.commits && !reload.full && !reload.main);
        entry.loading = true;
        entry.queued = Some(Reload::files(crate::backend::Checkout::Main));
        let reload = entry.activation_reload(true);
        assert!(
            reload.main,
            "an edit during activation still requests status"
        );
        assert!(!entry.loading && entry.queued.is_none());

        drop(receiver);
        assert!(entry.activation_reload(true).full);
        assert!(entry.begin_watch(), "a stopped monitor must be replaced");
    }

    #[test]
    fn projects_keep_their_monitors_for_visible_pages_and_split_status() {
        let mut projects = [project("selected"), project("watched"), project("pinned")];
        let (watcher, selected) = Watcher::channel();
        projects[0].watcher = Some(watcher);
        let (watcher, watched) = Watcher::channel();
        projects[1].watcher = Some(watcher);
        projects[1].expanded = true;
        let (watcher, pinned) = Watcher::channel();
        projects[2].watcher = Some(watcher);
        let mut previews = Previews {
            pinned: ["pinned".into()].into(),
            status_projects: ["pinned".into()].into(),
            ..Default::default()
        };
        let selected_id = "selected".into();
        let prefs = Prefs::default();
        let mut unseen = Default::default();
        previews.next(
            &mut projects,
            Some(&selected_id),
            &prefs,
            &mut unseen,
            false,
        );
        assert!(
            !selected.is_closed() && !watched.is_closed() && !pinned.is_closed(),
            "the drawer doesn't own foreground monitors"
        );
        previews.pinned.clear();
        let pinned_id = projects[2].id.clone();
        unseen.insert(pinned_id.clone(), Reload::commits());
        assert_eq!(
            previews.next(
                &mut projects,
                Some(&selected_id),
                &prefs,
                &mut unseen,
                false
            ),
            None,
            "the inactive split can defer its reload"
        );
        assert!(
            !pinned.is_closed() && unseen.contains_key(&pinned_id),
            "the inactive split keeps its monitor and pending reload"
        );
        previews.status_projects.clear();
        previews.next(
            &mut projects,
            Some(&selected_id),
            &prefs,
            &mut unseen,
            false,
        );
        assert!(
            pinned.is_closed() && unseen.is_empty(),
            "closing the last pane releases its watcher and pending reload"
        );
    }

    #[test]
    fn relisting_projects_ignores_display_order_but_keeps_registry_changes() {
        let current = [project("b"), project("a")];
        let mut listed = [current[1].project.clone(), current[0].project.clone()];
        assert!(super::same_projects(&current, &listed));
        assert!(!super::same_projects(&current, &listed[..1]));
        listed[0].last_fetch = Some(123);
        assert!(!super::same_projects(&current, &listed));
        listed[0].last_fetch = None;
        listed[1].path = "relocated".into();
        assert!(!super::same_projects(&current, &listed));
    }

    #[test]
    fn window_activation_leaves_checkout_recovery_to_a_live_monitor() {
        let (watcher, receiver) = Watcher::channel();
        let mut entry = project("project");
        entry.expanded = true;
        entry.watcher = Some(watcher);
        assert_eq!(entry.recovery(false), None, "a live monitor needs no help");
        entry.error = Some("load failed".into());
        assert_eq!(
            entry.recovery(false),
            Some(Recovery::RetryLoad),
            "a workspace error need not produce a Git event"
        );
        entry.gone = true;
        assert_eq!(
            entry.recovery(false),
            None,
            "gix reports restoration even after a failed load"
        );
        drop(receiver);
        assert_eq!(
            entry.recovery(false),
            Some(Recovery::CheckFolder),
            "don't reopen a missing project until its folder returns"
        );
        entry.read();
        assert_eq!(
            entry.recovery(false),
            Some(Recovery::Reopen),
            "a stopped watcher needs replacing even after a successful read"
        );
        entry.watcher = None;
        assert_eq!(
            entry.recovery(false),
            Some(Recovery::Reopen),
            "retry a watcher that failed to start"
        );
        entry.loading = true;
        assert_eq!(
            entry.recovery(false),
            None,
            "don't race an open already underway"
        );
        entry.loading = false;
        entry.expanded = false;
        assert_eq!(
            entry.recovery(false),
            None,
            "leave collapsed projects alone"
        );
        assert_eq!(
            entry.recovery(true),
            Some(Recovery::Reopen),
            "a selected or pinned preview also needs its monitor replaced"
        );
    }

    #[test]
    fn status_demand_shares_checkouts_across_selected_and_split_pages() {
        use crate::backend::Checkout;
        use crate::state::{Axis, RowKey, Tile, Tiling};

        let selected = Selection::Uncommitted("project".into(), Checkout::Main);
        let linked = Selection::Uncommitted("project".into(), Checkout::Linked("agent".into()));
        let other = Selection::Uncommitted("other".into(), Checkout::Main);
        let mut tiling = Tiling::default();
        for pinned in [
            RowKey::Row(selected.clone()),
            RowKey::Row(linked.clone()),
            RowKey::Changes(linked),
            RowKey::Row(Selection::Checkout(
                "project".into(),
                Checkout::Linked("idle".into()),
            )),
        ] {
            tiling.pin(&Tile::Home, Axis::Across, pinned);
        }
        let mut other_tiling = Tiling::default();
        other_tiling.pin(
            &Tile::Home,
            Axis::Across,
            RowKey::Row(Selection::Project("other".into())),
        );
        let tilings = std::collections::HashMap::from([
            (RowKey::Row(Selection::Project("project".into())), tiling),
            (RowKey::Row(other), other_tiling),
        ]);
        let wanted = super::status_checkouts(Some(&selected), &tilings);
        assert_eq!(
            wanted,
            std::collections::HashMap::from([
                (
                    "project".into(),
                    vec![Checkout::Main, Checkout::Linked("agent".into())]
                ),
                ("other".into(), vec![Checkout::Main]),
            ]),
            "each checkout in a split retains one handle, including the home tile of an unselected split"
        );
    }

    #[test]
    fn leaving_uncommitted_stops_its_status_demand() {
        use crate::state::{Axis, RowKey, Tile, Tiling};

        let uncommitted = Selection::Uncommitted("project".into(), crate::backend::Checkout::Main);
        let project = Selection::Project("project".into());
        let mut tilings = std::collections::HashMap::new();
        assert!(
            !super::status_checkouts(Some(&uncommitted), &tilings).is_empty(),
            "entering Uncommitted retains the checkout baseline"
        );
        assert!(
            super::status_checkouts(Some(&project), &tilings).is_empty(),
            "other project pages keep their cached file counts without live status work"
        );
        let mut tiling = Tiling::default();
        tiling.pin(&Tile::Home, Axis::Across, RowKey::Row(uncommitted));
        tilings.insert(RowKey::Row(project), tiling);
        assert_eq!(
            super::status_checkouts(Some(&Selection::Project("elsewhere".into())), &tilings),
            std::collections::HashMap::from([(
                "project".into(),
                vec![crate::backend::Checkout::Main]
            ),]),
            "an Uncommitted pane stays open in its split when the navigator switches layouts"
        );
    }

    #[test]
    fn a_mutation_settles_before_unrelated_background_reads() {
        use crate::backend::Checkout;
        let mut reload = super::Reload::files(Checkout::Linked("active".into()));
        let mut pending = Reload::default();
        pending
            .background
            .names
            .extend([bstr::BString::from("active"), "later".into()]);
        reload.merge(pending);
        let mut next = reload.schedule_background(true).unwrap();
        assert_eq!(
            reload.linked,
            ["active".into()].into(),
            "only the edited checkout holds the overlay open"
        );
        assert!(
            next.schedule_background(false).is_none(),
            "the next pass resumes background work"
        );
        assert_eq!(
            next.linked,
            ["later".into()].into(),
            "the operation already refreshed the active checkout"
        );
    }

    #[test]
    fn frequent_saves_share_one_lock_read_after_the_previous_one_finishes() {
        use super::{Duration, Instant, LockRead};

        let start = Instant::now();
        let mut read = LockRead::default();
        assert_eq!(read.request(start), Some(Duration::ZERO));
        read = LockRead::Reading { again: false };
        for tick in 1..20 {
            assert_eq!(read.request(start + Duration::from_millis(60 * tick)), None);
        }
        let done = start + Duration::from_millis(1200);
        assert!(
            read.finish(done),
            "saves during a long read need a follow-up"
        );
        assert_eq!(read.request(done), Some(Duration::from_secs(1)));
        for tick in 1..17 {
            assert_eq!(read.request(done + Duration::from_millis(60 * tick)), None);
        }
        read = LockRead::Reading { again: false };
        let done = done + Duration::from_millis(1100);
        assert!(
            !read.finish(done),
            "the timer took in all the intervening saves"
        );
        assert_eq!(
            read.request(done + Duration::from_millis(60)),
            Some(Duration::from_millis(940)),
            "even a fast read leaves time for writes"
        );
    }

    #[test]
    fn watcher_reload_scopes_survive_coalescing() {
        let mut burst = super::Reload {
            locks: true,
            ..Default::default()
        };
        burst.add(Change::Forge, crate::backend::Checkout::Main);
        burst.add(Change::Files, crate::backend::Checkout::Main);
        burst.add(
            Change::Files,
            crate::backend::Checkout::Linked("agent".into()),
        );
        let mut unseen = super::Reload::default();
        unseen.merge(burst);
        assert!(
            !unseen.full
                && unseen.commits
                && unseen.forge
                && unseen.locks
                && unseen.main
                && unseen.linked.contains(b"agent".as_slice()),
            "hidden reloads keep the graph, forge, hunk locks and both checkout invalidations"
        );
        unseen.add(Change::Full, crate::backend::Checkout::Main);
        assert!(
            unseen.full && !unseen.refresh_status,
            "a full watcher invalidation reloads the workspace using Gix's cached status"
        );
        unseen.merge(super::Reload::full());
        assert!(unseen.refresh_status, "an explicit refresh forces status");
    }

    #[test]
    fn worktrees_keep_their_order_with_new_ones_last() {
        let names =
            |names: &[&str]| -> Vec<String> { names.iter().map(|n| n.to_string()).collect() };
        assert_eq!(
            super::ordered(&names(&["a", "b", "c"]), &names(&["d", "c", "a"]), &[]),
            names(&["a", "c", "d"]),
            "listed newest first, the kept ones stay put, the gone one goes and the new one is last"
        );
    }

    #[test]
    fn worktrees_just_shown_go_first() {
        let names =
            |names: &[&str]| -> Vec<String> { names.iter().map(|n| n.to_string()).collect() };
        assert_eq!(
            super::ordered(
                &names(&["a", "b", "c"]),
                &names(&["a", "b", "c", "d", "e"]),
                &names(&["c", "d"]),
            ),
            names(&["c", "d", "a", "b", "e"]),
            "one recycled leaves its old place and one created skips the end, while one new \
             but not shown, as an archived one, still goes last"
        );
    }

    #[test]
    fn worktrees_are_just_shown_only_when_others_were_listed_before() {
        let ws = |names: &[&str]| {
            let linked = names
                .iter()
                .map(|name| worktree(name, None, vec![]))
                .collect();
            workspace(vec![], linked)
        };
        assert_eq!(
            super::just_shown(&ws(&["a"]), &ws(&["a", "b"])),
            vec!["b".to_string()],
            "one recycled or created since the last load"
        );
        assert_eq!(
            super::just_shown(&ws(&[]), &ws(&["a", "b"])),
            Vec::<String>::new(),
            "none listed before, as in edit mode or with worktree support off, so all are back"
        );
    }

    #[test]
    fn picks_show_together_only_as_one_run_in_one_lane() {
        let ws = workspace(
            vec![
                vec![branch("top", &[1, 2]), branch("bottom", &[3, 4])],
                vec![branch("other", &[5])],
            ],
            vec![worktree("agent", None, vec![branch("linked", &[6, 7])])],
        );
        let id = |n: u8| CommitId(gix::ObjectId::from_bytes_or_panic(&[n; 20]));
        let ids = |ns: &[u8]| ns.iter().map(|&n| id(n)).collect::<Vec<_>>();
        assert_eq!(
            ws.run_of(&ids(&[3, 2])),
            Some((id(2), id(3))),
            "across stacked branches, newest first whatever the order picked"
        );
        assert_eq!(
            ws.run_of(&ids(&[6, 7])),
            Some((id(6), id(7))),
            "in a linked worktree"
        );
        assert_eq!(ws.run_of(&ids(&[1, 3])), None, "a gap leaves 2 out");
        assert_eq!(ws.run_of(&ids(&[4, 5])), None, "two stacks");
        assert_eq!(ws.run_of(&ids(&[2])), None, "one is just itself");
    }

    #[test]
    fn a_commits_lane_is_its_stack_or_linked_worktree() {
        let ws = workspace(
            vec![
                vec![branch("top", &[1, 2]), branch("bottom", &[3])],
                vec![branch("other", &[4])],
            ],
            vec![worktree("agent", None, vec![branch("linked", &[5, 6])])],
        );
        let id = |n: u8| CommitId(gix::ObjectId::from_bytes_or_panic(&[n; 20]));
        let ids = |ns: &[u8]| ns.iter().map(|&n| id(n)).collect::<Vec<_>>();
        assert_eq!(
            ws.lane_commits(id(3)),
            Some(ids(&[1, 2, 3])),
            "a stack's commits across its branches, newest first"
        );
        assert_eq!(
            ws.lane_commits(id(5)),
            Some(ids(&[5, 6])),
            "a linked worktree's"
        );
        assert_eq!(ws.lane_commits(id(9)), None, "a commit not shown has none");
    }

    #[test]
    fn renames_are_new_named_branches_holding_a_gone_branchs_commits() {
        let old = workspace(
            vec![vec![branch("a", &[1]), branch("c", &[2])]],
            vec![worktree("agent", None, vec![branch("y", &[3])])],
        );
        let new = workspace(
            vec![vec![branch("b", &[1]), branch("c", &[2])]],
            vec![worktree("agent", None, vec![branch("yy", &[3])])],
        );
        let renamed = |from: &str, to: &str| {
            (
                Some(full(&format!("refs/heads/{from}"))),
                full(&format!("refs/heads/{to}")),
            )
        };
        assert_eq!(
            super::renamed(Some(&old), &new),
            [renamed("a", "b"), renamed("y", "yy")],
            "in the workspace and in a linked worktree alike"
        );
        let deleted = workspace(
            vec![vec![branch("c", &[1, 2])]],
            vec![worktree("agent", None, vec![branch("", &[3])])],
        );
        assert!(
            super::renamed(Some(&old), &deleted).is_empty(),
            "a branch whose commits went to one already there, or to no name, was deleted"
        );
    }

    #[test]
    fn a_links_commit_goes_by_its_hash_and_once_rewritten_by_its_change_id() {
        let n = |n: u8| crate::backend::model::build::id(n);
        // 1 amended into 9: a new id, the same change id.
        let mut amended = branch("feat", &[9, 2]);
        amended.commits.first_mut().expect("it has commits").key = "key1".into();
        let ws = workspace(vec![vec![amended]], vec![]);
        assert_eq!(
            super::linked_commit(Some(&ws), n(1), "key1"),
            n(9),
            "its hash is gone, so the commit that kept its change id"
        );
        assert_eq!(
            super::linked_commit(Some(&ws), n(2), "key1"),
            n(2),
            "its hash is there, so that, though another commit has the change id"
        );
        assert_eq!(
            super::linked_commit(Some(&ws), n(3), "key3"),
            n(3),
            "both gone, it stays as named for the link to say so"
        );
        assert_eq!(
            super::linked_commit(None, n(1), "key1"),
            n(1),
            "the project's not read yet, so its first read follows it"
        );
    }

    #[test]
    fn a_commit_gone_leaves_the_one_in_its_place_selected() {
        let n = |n: u8| crate::backend::model::build::id(n);
        // Rebased above what's gone: new ids, the same change ids.
        let rebased = |name: &str, commits: &[(u8, u8)]| {
            let mut rebased = branch(
                name,
                &commits.iter().map(|(new, _)| *new).collect::<Vec<_>>(),
            );
            for (commit, (_, was)) in rebased.commits.iter_mut().zip(commits) {
                commit.key = format!("key{was}");
            }
            rebased
        };
        let in_place = |old: Workspace, gone: u8, new: Workspace| match super::commit_in_place(
            Some(&old),
            &new,
            &"p".into(),
            n(gone),
        ) {
            Some(Selection::Commit(_, id)) => {
                let (_, commit) = new.find_commit(id).expect("it's selected in the new one");
                format!("commit {}", commit.key)
            }
            Some(Selection::Branch(_, ref_name)) => {
                format!("branch {}", ref_name.as_ref().map_or("".into(), short_ref))
            }
            Some(other) => format!("{other:?}"),
            None => "nothing".to_owned(),
        };
        let feat = |commits: &[u8]| workspace(vec![vec![branch("feat", commits)]], vec![]);
        let stack = |top: &[u8], below: &[u8]| {
            workspace(
                vec![vec![branch("top", top), branch("feat", below)]],
                vec![],
            )
        };
        let places = [
            (
                "the middle one",
                in_place(feat(&[1, 2, 3]), 2, feat(&[1, 3])),
            ),
            (
                "the bottom one",
                in_place(feat(&[1, 2, 3]), 3, feat(&[1, 2])),
            ),
            (
                "the bottom one, those above rebased",
                in_place(
                    feat(&[1, 2, 3]),
                    3,
                    workspace(vec![vec![rebased("feat", &[(11, 1), (12, 2)])]], vec![]),
                ),
            ),
            (
                "two of them",
                in_place(feat(&[1, 2, 3, 4]), 2, feat(&[1, 4])),
            ),
            (
                "its branch's only one",
                in_place(stack(&[1], &[2]), 2, stack(&[1], &[])),
            ),
            (
                "with its branch",
                in_place(feat(&[1]), 1, workspace(vec![], vec![])),
            ),
        ]
        .map(|(what, place)| format!("{what}: {place}\n"))
        .concat();
        assert_eq!(
            places,
            "the middle one: commit key3\n\
             the bottom one: commit key2\n\
             the bottom one, those above rebased: commit key2\n\
             two of them: commit key4\n\
             its branch's only one: branch feat\n\
             with its branch: nothing\n",
            "the next one down in its branch, else the nearest one up, never another branch's, \
             else the branch"
        );
    }
}

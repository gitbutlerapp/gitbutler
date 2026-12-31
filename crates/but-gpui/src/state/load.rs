//! Listing projects, and opening, watching and loading their workspaces.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures::{StreamExt as _, channel::mpsc};
use gpui::{Context, SharedString, Task, WindowId};

use super::saved::{self, SavedPlace};
use super::{
    CodePlace, LinkFrom, NavigatorPlace, ProjectEntry, ProjectId, RowKey, Selection, Store,
    StoreEvent, Tiling,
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

#[derive(Debug, PartialEq, Eq)]
enum Recovery {
    RetryLoad,
    Reopen,
    CheckFolder,
}

impl ProjectEntry {
    fn watched(&self) -> bool {
        self.watcher
            .as_ref()
            .is_some_and(|watcher| !watcher.is_closed())
    }

    /// What the window coming in front does for it, as nothing else would.
    fn recovery(&self) -> Option<Recovery> {
        if self.loading {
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
        // A workspace error can be fixed without a Git event.
        self.error.is_some().then_some(Recovery::RetryLoad)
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
    pub(super) fn update_status_checkouts(&mut self) {
        let mut wanted = status_checkouts(self.selection.as_ref(), &self.tilings);
        for entry in &mut self.projects {
            if let Some(watcher) = &mut entry.watcher {
                let checkouts = wanted.remove(&entry.id).unwrap_or_default();
                if !watcher.set_checkouts(checkouts) {
                    tracing::warn!(project = %entry.id, "couldn't update status consumers");
                }
            }
        }
    }

    /// The projects the user has open: the selected one, those in panes beside its page, and
    /// those unfolded in the drawer while it's open itself.
    fn open_projects(&self) -> HashSet<ProjectId> {
        let drawer_open = match self.prefs.navigator_place {
            NavigatorPlace::Top => self.more_open,
            // With no project watched, it's always open.
            NavigatorPlace::Side => {
                !self.prefs.projects_folded || !self.projects.iter().any(|entry| entry.expanded)
            }
        };
        (self
            .selection
            .iter()
            .filter_map(Selection::project)
            .cloned())
        .chain(self.pinned().iter().filter_map(RowKey::project).cloned())
        .chain(self.unfolded.iter().filter(|_| drawer_open).cloned())
        .collect()
    }

    /// Keep the projects not watched current while they're open, and only then. Those just opened
    /// are read a moment later, so arrowing past them doesn't read each one.
    pub(super) fn watch_open(&mut self, cx: &mut Context<Self>) {
        let open = self.open_projects();
        for entry in (self.projects.iter_mut()).filter(|entry| !open.contains(&entry.id)) {
            entry.open = false;
            if !entry.expanded {
                entry.watcher = None;
            }
        }
        self.watch_soon = cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(150))
                .await;
            this.update(cx, |store, cx| store.watch_opened(cx)).ok();
        });
    }

    /// Read and watch the projects opened since the last time.
    fn watch_opened(&mut self, cx: &mut Context<Self>) {
        for id in self.open_projects() {
            if let Some(entry) = self.project_mut(&id)
                && !std::mem::replace(&mut entry.open, true)
                && !entry.expanded
            {
                self.open_project(&id, cx);
            }
        }
    }

    /// Unfold project `id` in the drawer, or fold it back.
    pub fn toggle_unfolded(&mut self, id: &ProjectId, cx: &mut Context<Self>) {
        match self.unfolded.remove(id) {
            true => self.watch_open(cx),
            false => {
                self.unfolded.insert(id.clone());
                self.watch_opened(cx);
            }
        }
        cx.notify();
    }

    /// Across the top, the card with the drawer's projects came down or went back up.
    pub fn set_more_open(&mut self, open: bool, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.more_open, open) != open {
            self.watch_open(cx);
        }
    }

    /// Load the projects whose watchers saw changes, those waiting together at once.
    pub(super) fn reload_on_change(
        mut changed: mpsc::UnboundedReceiver<Change>,
        cx: &mut Context<Self>,
    ) -> Task<()> {
        cx.spawn(async move |this, cx| {
            // While an agent keeps committing, read again at most this often: the commits and
            // branches are read whole each time. The first change after a quiet spell shows at
            // once, and files changing on their own don't wait.
            const MIN_INTERVAL: Duration = Duration::from_millis(1000);
            let mut read_commits: Option<Instant> = None;
            while let Some(first) = changed.next().await {
                let mut events = vec![first];
                events.extend(std::iter::from_fn(|| changed.try_recv().ok()));
                if (events.iter()).any(|(_, change, ..)| *change != WatchChange::Files) {
                    if let Some(at) = read_commits {
                        let wait = MIN_INTERVAL.saturating_sub(at.elapsed());
                        cx.background_executor().timer(wait).await;
                        events.extend(std::iter::from_fn(|| changed.try_recv().ok()));
                    }
                    read_commits = Some(Instant::now());
                }
                let Ok(()) = this.update(cx, |store, cx| {
                    let mut reloads: HashMap<ProjectId, Reload> = HashMap::new();
                    let now = crate::ui::now();
                    for (id, change, checkout, paths) in events {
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
                        // Its watcher's last changes can arrive after it's no longer kept current.
                        if !store.project(&id).is_some_and(ProjectEntry::wants_watcher) {
                            continue;
                        }
                        // An operation under way reads these with its own reload, hidden or not.
                        let busy = store.loads_wait_on(&id).is_some();
                        match store.hidden && !busy {
                            true => store.unseen.entry(id).or_default().merge(reload),
                            false => store.load(&id, reload, cx),
                        }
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
            self.load(&id, reload, cx);
        }
        if self.forge_skipped > 0 {
            self.ask_forges(cx);
        }
        // The mesh isn't read while hidden.
        if shown {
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
        // Projects to open if they're watched or open: the new ones, and the ones whose folder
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
                    open: false,
                    id,
                    project,
                    workspace: None,
                    error: None,
                    gone: false,
                    target_choice: None,
                    commits_above: None,
                    loading: false,
                    queued: None,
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
            self.unseen.remove(&removed.id);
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
        let project = self.selection.as_ref().and_then(Selection::project);
        if project.is_some_and(|project| self.project(project).is_none()) {
            self.select(self.first_project(), cx);
        }

        // Only the watched and the open are read. GitButler leaves the others alone until they're
        // opened, as nobody asked for them, and one last used long ago may not even work any more.
        for id in open {
            if self.project(&id).is_some_and(ProjectEntry::wants_watcher) {
                self.open_project(&id, cx);
            }
        }
        // A terminal in a folder can be open before there's a project, and keeps the selection.
        if first_load && self.selection.is_none() {
            let place = saved::place_to_restore(&restored, |id| {
                self.project(id).is_some_and(|entry| entry.expanded)
            });
            let handed = (restored.handed).filter(|selection| match selection.project() {
                Some(project) => self.project(project).is_some_and(|entry| entry.expanded),
                None => self.still_there(selection),
            });
            let open = restored
                .selection
                .and_then(|id| self.project(&id).filter(|entry| entry.expanded))
                .map(|entry| Selection::Project(entry.id.clone()))
                .or_else(|| self.first_project());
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

    /// The first watched project, to select with nothing else to.
    pub(super) fn first_project(&self) -> Option<Selection> {
        let first = self.projects.iter().find(|entry| entry.expanded)?;
        Some(Selection::Project(first.id.clone()))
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
        let Some(project) = selection.project().cloned() else {
            return;
        };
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
        if (self.selection.as_ref()).is_none_or(|s| s.project() != Some(id)) {
            self.select_by_hand(Selection::Project(id.clone()), cx);
        }
    }

    /// Once `id` is read, say so if what a link selected in it isn't there, before it falls
    /// back.
    fn land_link(&mut self, id: &ProjectId, cx: &mut Context<Self>) {
        if self.workspace(id).is_none() {
            return;
        }
        let Some((linked, missing)) = self
            .linked
            .take_if(|(linked, _)| linked.project() == Some(id))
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
            .is_some_and(|selection| selection.project() == Some(id))
        {
            self.select(Some(Selection::Project(id.clone())), cx);
        }
        self.watch_open(cx);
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

    /// Prepare `id` for display and start watching it, then load it. One that's only open is
    /// loaded and watched and no more: GitButler doesn't set it up, or ask its forge.
    fn open_project(&mut self, id: &ProjectId, cx: &mut Context<Self>) {
        let Some(entry) = self.project(id) else {
            return;
        };
        let (project, expanded) = (entry.project.clone(), entry.expanded);
        match expanded {
            true => self.mesh_seed(id, cx),
            // Read at once, as a watcher can take seconds to start on a busy system.
            false => self.load(id, Reload::full(), cx),
        }
        // Hold off reloads until the project is ready, unless a load runs already, as one an
        // unwatched project's page started: that one holds them off, and lands as usual.
        let held = (self.project_mut(id))
            .is_some_and(|entry| !std::mem::replace(&mut entry.loading, true));
        let changes = self.changes.clone();
        let id = id.clone();
        cx.spawn(async move |this, cx| {
            let watch_id = id.clone();
            let path = project.path.clone();
            let watcher = backend::run(move || {
                if expanded {
                    backend::activate(&project.path)?;
                }
                // Asked before the first commit fails for it, as the desktop app does.
                let author_missing = expanded
                    && backend::settings::author_missing(&project.path)
                        .is_ok_and(|missing| missing.is_some());
                // With no watcher, as past the OS limit on watched folders, it still opens and
                // reads.
                let watcher = backend::watch::watch(&project, move |change, checkout, paths| {
                    changes
                        .unbounded_send((watch_id.clone(), change, checkout, paths))
                        .ok();
                })
                .inspect_err(|err| {
                    tracing::warn!("Couldn't watch {}: {err:#}", project.path.display())
                })
                .ok();
                Ok((watcher, author_missing))
            })
            .await;
            let failure = backend::load_failure(path.clone(), watcher.as_ref().err()).await;
            this.update(cx, |store, cx| {
                let Some(entry) = store.project_mut(&id).filter(|e| e.project.path == path) else {
                    return;
                };
                // The full reload below reads whatever was asked for meanwhile.
                if held {
                    entry.loading = false;
                    entry.queued = None;
                }
                match watcher {
                    Ok((watcher, author_missing)) => {
                        if entry.wants_watcher() {
                            entry.watcher = watcher;
                            store.update_status_checkouts();
                        }
                        store.refresh_forge(&id);
                        if author_missing && !std::mem::replace(&mut store.asked_author, true) {
                            cx.emit(StoreEvent::AuthorMissing(id.clone()));
                        }
                    }
                    Err(err) => {
                        tracing::warn!("Couldn't open {}: {err:#}", entry.project.name);
                        // Without the one from while it was only open, so it's tried again.
                        entry.watcher = None;
                        entry.failed(&err, failure);
                    }
                }
                // Behind a load still running, if one is. The files of worktrees not on screen
                // can follow the rest.
                let reload = Reload {
                    full: true,
                    ..Reload::default()
                };
                store.load(&id, reload, cx);
            })
            .ok();
        })
        .detach();
    }

    /// Reload `id`'s workspace, coalescing outstanding loads.
    pub fn reload(&mut self, id: &ProjectId, cx: &mut Context<Self>) {
        self.load(id, Reload::full(), cx);
    }

    /// Load `id` again, as after changing its target, opening it first when it's watched or
    /// open but its watcher didn't start or stopped: nothing would see what happens in it from
    /// then on.
    pub fn reload_or_open(&mut self, id: &ProjectId, cx: &mut Context<Self>) {
        match (self.project(id)).is_some_and(|entry| entry.wants_watcher() && !entry.watched()) {
            true => self.open_project(id, cx),
            false => self.reload(id, cx),
        }
    }

    /// On activation, recover only what the project monitors can't.
    pub fn recover_projects(&mut self, cx: &mut Context<Self>) {
        let recoveries: Vec<_> = (self.projects.iter())
            .filter(|entry| entry.wants_watcher())
            .filter_map(|entry| Some((entry.id.clone(), entry.recovery()?)))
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

    /// Load `id` again if its folder went or came back.
    fn check_folder(&self, id: ProjectId, cx: &mut Context<Self>) {
        let Some(path) = self.path(&id) else { return };
        cx.spawn(async move |this, cx| {
            let gone = backend::folder_gone(path.clone()).await;
            this.update(cx, |store, cx| {
                if let Some(entry) = store.project(&id)
                    && entry.project.path == path
                    && entry.recovery() == Some(Recovery::CheckFolder)
                    && gone != entry.gone
                {
                    store.reload_or_open(&id, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// Load `id` again: all of it; or its commits and branches, keeping the files shown but
    /// for those `reload` names; or just those files, on top of the commits shown.
    pub(super) fn load(&mut self, id: &ProjectId, mut reload: Reload, cx: &mut Context<Self>) {
        if let Some(pending) = self.unseen.remove(id) {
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
            .filter(|s| s.project() == Some(id))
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
                let Some(entry) = store
                    .project_mut(&id)
                    .filter(|entry| entry.project.path == folder)
                else {
                    store.settled(&id, cx);
                    return;
                };
                entry.loading = false;
                let mut queued = entry.queued.take();
                let first_read = entry.workspace.is_none();
                match result {
                    Ok((workspace, pending)) => {
                        if entry.watcher.is_some() && !pending.names.is_empty() {
                            let next = if store.hidden {
                                store.unseen.entry(id.clone()).or_default()
                            } else {
                                queued.get_or_insert_default()
                            };
                            next.background.merge(pending);
                        }
                        store.workspace_loaded(&id, workspace, fresh, cx);
                        if read_locks {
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
                    && (store.selection.as_ref()).is_some_and(|s| s.project() == Some(&id))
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
                s.project() == Some(id)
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
            .filter(|s| s.project() == Some(id) && rewritten.is_none() && instead.is_none())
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
        if !self.picked.is_empty()
            && self
                .selection
                .as_ref()
                .is_some_and(|s| s.project() == Some(id))
        {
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
            self.retile_branch(id, from.as_ref(), &to, cx);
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

    use super::{Project, ProjectEntry, Recovery, Reload};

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
            open: false,
            workspace: None,
            error: None,
            gone: false,
            target_choice: None,
            commits_above: None,
            loading: false,
            queued: None,
            watcher: None,
        }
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
        assert_eq!(entry.recovery(), None, "a live monitor needs no help");
        entry.error = Some("load failed".into());
        assert_eq!(
            entry.recovery(),
            Some(Recovery::RetryLoad),
            "a workspace error need not produce a Git event"
        );
        entry.gone = true;
        assert_eq!(
            entry.recovery(),
            None,
            "gix reports restoration even after a failed load"
        );
        drop(receiver);
        assert_eq!(
            entry.recovery(),
            Some(Recovery::CheckFolder),
            "don't reopen a missing project until its folder returns"
        );
        entry.read();
        assert_eq!(
            entry.recovery(),
            Some(Recovery::Reopen),
            "a stopped watcher needs replacing even after a successful read"
        );
        entry.watcher = None;
        assert_eq!(
            entry.recovery(),
            Some(Recovery::Reopen),
            "retry a watcher that failed to start"
        );
        entry.loading = true;
        assert_eq!(
            entry.recovery(),
            None,
            "don't race an open already underway"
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

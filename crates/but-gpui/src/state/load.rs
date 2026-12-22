//! Listing projects, and opening, watching and loading their workspaces.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures::{StreamExt as _, channel::mpsc};
use gpui::{Context, SharedString, Task, WindowId};

use super::saved::{self, SavedPlace};
use super::{CodePlace, LinkFrom, Prefs, ProjectEntry, ProjectId, Selection, Store, StoreEvent};
use crate::backend::watch::Watcher;
use crate::backend::{
    self, Checkout, CommitId, Destination, FileChange, FullName, Project, Selected, Workspace,
    Worktree,
};
use crate::transfer::{Changes, Move, Moving, Stop, Target};

/// A watcher's event: the project, whether its git directory changed, the checkout whose
/// files changed, and which of its files.
pub(super) type Change = (ProjectId, bool, Checkout, Vec<Arc<str>>);

/// A drawer read can become a foreground read while in flight. Only the latter needs locks.
pub(super) enum Loading {
    Drawer,
    Foreground,
}

/// A check is good until focus returns. Resetting an in-flight check discards its result.
#[derive(PartialEq)]
pub(super) enum ActivityCheck {
    Needed,
    Checking,
    Done,
}

#[derive(Default, PartialEq)]
pub struct DrawerViewport {
    /// The ordinary listing is in view, even if the active-only filter left no headings.
    pub listing: bool,
    pub projects: Vec<ProjectId>,
}

#[derive(Default)]
pub(super) struct DrawerReads {
    window: Option<WindowId>,
    viewport: DrawerViewport,
    activity_read: Option<Task<()>>,
    delay: Option<Task<()>>,
    reading: bool,
}

impl DrawerReads {
    fn next(
        &self,
        shown: &HashSet<WindowId>,
        unread: impl Fn(&ProjectId) -> bool,
    ) -> Option<ProjectId> {
        if self.reading || self.delay.is_some() || !shown.contains(&self.window?) {
            return None;
        }
        self.viewport.projects.iter().find(|id| unread(id)).cloned()
    }

    fn invalidate_activity(projects: &mut [ProjectEntry]) {
        for entry in projects {
            entry.activity_check = ActivityCheck::Needed;
        }
    }

    /// Sorting needs every drawer project's timestamp, filtering only the ones that
    /// Git's own timestamps don't already include. Neither depends on which headings show.
    fn next_activity<'a>(
        &self,
        shown: &HashSet<WindowId>,
        prefs: &Prefs,
        projects: &'a mut [ProjectEntry],
    ) -> Option<&'a mut ProjectEntry> {
        if self.activity_read.is_some()
            || self.delay.is_some()
            || !self.viewport.listing
            || !shown.contains(&self.window?)
            || !(prefs.projects_by_activity || prefs.active_projects_only)
        {
            return None;
        }
        projects.iter_mut().find(|entry| {
            !entry.expanded
                && entry.loading.is_none()
                && entry.activity_check == ActivityCheck::Needed
                && (prefs.projects_by_activity
                    || !entry
                        .project
                        .last_active
                        .is_some_and(backend::active_lately))
        })
    }
}

impl ProjectEntry {
    fn new(id: ProjectId, project: Project, expanded: bool) -> Self {
        Self {
            id,
            project,
            expanded,
            workspace: None,
            last_file_activity: None,
            activity_check: ActivityCheck::Needed,
            error: None,
            gone: false,
            target_choice: None,
            commits_above: None,
            loading: None,
            queued: None,
            watcher: None,
        }
    }
}

/// What a reload reads again: everything, the commits and branches, or just the uncommitted
/// files of the checkouts that changed.
#[derive(Debug, Default)]
pub(super) struct Reload {
    /// The commits and branches too, as after a change in a git directory.
    full: bool,
    /// The commits and branches, keeping the files shown but for the ones asked for below.
    commits: bool,
    /// The main checkout's files.
    main: bool,
    /// These linked worktrees' files.
    linked: HashSet<bstr::BString>,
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
        reload.add(false, checkout);
        reload
    }

    /// Add what a watcher saw: a change in a git directory, or files of a checkout.
    fn add(&mut self, git: bool, checkout: Checkout) {
        match checkout {
            _ if git => self.full = true,
            Checkout::Linked(name) => {
                self.linked.insert(name);
            }
            Checkout::Main => self.main = true,
        }
    }

    pub(super) fn merge(&mut self, other: Reload) {
        self.full |= other.full;
        self.commits |= other.commits;
        self.main |= other.main;
        self.linked.extend(other.linked);
    }
}

impl Store {
    /// Load the projects whose watchers saw changes, a burst at a time.
    pub(super) fn reload_on_change(
        mut changed: mpsc::UnboundedReceiver<Change>,
        cx: &mut Context<Self>,
    ) -> Task<()> {
        cx.spawn(async move |this, cx| {
            // While an agent keeps writing, reload at most this often: each reload runs a
            // full status, which gix spreads over every core. Twice a second kept one busy in
            // a repository of mise's size; a change after a quiet spell still shows at once.
            const MIN_INTERVAL: Duration = Duration::from_millis(1000);
            let mut last: Option<Instant> = None;
            while let Some(first) = changed.next().await {
                // Watchers fire in bursts; let a burst settle before reloading.
                let throttle = last.map_or(Duration::ZERO, |at| {
                    MIN_INTERVAL.saturating_sub(at.elapsed())
                });
                cx.background_executor()
                    .timer(throttle.max(Duration::from_millis(60)))
                    .await;
                last = Some(Instant::now());
                let mut events = vec![first];
                while let Ok(event) = changed.try_recv() {
                    events.push(event);
                }
                let Ok(()) = this.update(cx, |store, cx| {
                    let mut reloads: HashMap<ProjectId, Reload> = HashMap::new();
                    let now = crate::ui::now();
                    for (id, git, checkout, paths) in events {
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
                        reloads.entry(id).or_default().add(git, checkout);
                    }
                    for (id, reload) in reloads {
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
        tracing::debug!(hidden, unseen = self.unseen.len(), "window visibility");
        let shown = self.hidden && !hidden;
        self.hidden = hidden;
        self.show_terminals(cx);
        if visible && self.drawer.window == Some(window) {
            self.read_next_row(cx);
            self.read_drawer_activity(cx);
        }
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

    pub fn refresh_projects_on_activation(&mut self, cx: &mut Context<Self>) {
        // Edits made in another app needn't touch the index or reflog. The next drawer
        // scan must see them, even if the last one is still running when focus returns.
        DrawerReads::invalidate_activity(&mut self.projects);
        self.load_projects(cx);
        self.recheck_folders(cx);
    }

    pub fn load_projects(&mut self, cx: &mut Context<Self>) {
        let edits = self.project_edits;
        // Started now rather than once the task first runs, which at launch is after the
        // window's first frame.
        let projects = backend::run(backend::list_projects);
        cx.spawn(async move |this, cx| {
            let projects = projects.await;
            this.update(cx, |store, cx| match projects {
                Ok(_) if store.project_edits != edits => {}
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
                        entry.watcher = None;
                        entry.workspace = None;
                        entry.last_file_activity = None;
                        entry.activity_check = ActivityCheck::Needed;
                        self.locks.remove(&id);
                        open.push((id, true));
                    }
                    entry.project = project;
                    return entry;
                }
                open.push((id.clone(), false));
                let expanded = restored.expanded.iter().any(|saved| saved == id.as_ref());
                ProjectEntry::new(id, project, expanded)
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
        if let [only] = self.projects.as_mut_slice()
            && changed
            && !only.expanded
        {
            only.expanded = true;
            if !open.iter().any(|(id, _)| *id == only.id) {
                open.push((only.id.clone(), false));
            }
        }
        self.projects_loaded = true;
        if changed {
            // A moved folder can need a fresh read under the same visible id.
            self.drawer.viewport = DrawerViewport::default();
            self.save_soon(cx);
        }
        // A selected project that went, as when removed, leaves the first open one selected.
        self.close_terminals_gone(cx);
        if (self.selection.as_ref()).is_some_and(|s| self.project(s.project()).is_none()) {
            let first = (self.projects.iter()).find(|entry| entry.expanded);
            self.select(first.map(|entry| Selection::Project(entry.id.clone())), cx);
        }

        let pinned = self.pinned();
        // A page already showing a moved project needs its new workspace even with no drawer.
        for (id, moved) in open {
            if self.project(&id).is_some_and(|entry| entry.expanded) {
                self.open_project(&id, cx);
            } else if moved {
                let selected = self.selection.as_ref().is_some_and(|s| *s.project() == id);
                if selected {
                    self.selection_read = None;
                }
                if selected || pinned.iter().any(|row| *row.project() == id) {
                    self.reload(&id, cx);
                }
            }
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
        self.read_drawer_activity(cx);
        cx.notify();
    }

    pub(super) fn read_drawer_activity(&mut self, cx: &mut Context<Self>) {
        let Some(entry) =
            self.drawer
                .next_activity(&self.shown_windows, &self.prefs, &mut self.projects)
        else {
            return;
        };
        entry.activity_check = ActivityCheck::Checking;
        let id = entry.id.clone();
        let path = entry.project.path.clone();
        self.drawer.activity_read = Some(cx.spawn(async move |this, cx| {
            let result = backend::run(move || backend::last_file_activity(&path)).await;
            this.update(cx, |store, cx| {
                store.drawer.activity_read = None;
                if let Some(entry) = store.project_mut(&id)
                    && entry.activity_check == ActivityCheck::Checking
                {
                    entry.activity_check = ActivityCheck::Done;
                    if let Ok(at) = result
                        && entry.last_file_activity != at
                    {
                        entry.last_file_activity = at;
                        cx.notify();
                    }
                }
                store.read_drawer_activity(cx);
            })
            .ok();
        }));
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
        if !expanded {
            entry.watcher = None;
        }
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

    /// Start watching `id` over, as when the worktrees it should watch changed.
    fn rewatch(&mut self, id: &ProjectId, cx: &mut Context<Self>) {
        let Some(entry) = self.project(id) else {
            return;
        };
        let project = entry.project.clone();
        let changes = self.changes.clone();
        let id = id.clone();
        cx.spawn(async move |this, cx| {
            let watch_id = id.clone();
            let watcher = backend::run(move || watch(&project, watch_id, changes)).await;
            this.update(cx, |store, cx| match (store.project_mut(&id), watcher) {
                (Some(entry), Ok(watcher)) if entry.expanded => {
                    entry.watcher = Some(watcher);
                    // What the old watcher saw last it hadn't passed on yet, and dropped.
                    store.load(&id, Reload::full(), cx);
                }
                (_, Err(err)) => tracing::warn!("couldn't watch {id} again: {err:#}"),
                _ => {}
            })
            .ok();
        })
        .detach();
    }

    /// Prepare `id` for display and start watching it, then load it.
    fn open_project(&mut self, id: &ProjectId, cx: &mut Context<Self>) {
        self.mesh_seed(id, cx);
        let Some(entry) = self.project_mut(id) else {
            return;
        };
        let project = entry.project.clone();
        // Hold off reloads until the project is ready, unless a load runs already, as one an
        // unwatched project's page started: that one holds them off, and lands as usual.
        let held = entry.loading.replace(Loading::Foreground).is_none();
        let changes = self.changes.clone();
        let id = id.clone();
        cx.spawn(async move |this, cx| {
            let watch_id = id.clone();
            let path = project.path.clone();
            let watcher = backend::run(move || {
                backend::activate(&project.path)?;
                // Asked before the first commit fails for it, as the desktop app does.
                let author_missing = backend::settings::author_missing(&project.path)
                    .is_ok_and(|missing| missing.is_some());
                // Unwatched, as past the OS limit on watched folders, it still opens and reads.
                let watcher = watch(&project, watch_id, changes)
                    .inspect_err(|err| {
                        tracing::warn!("Couldn't watch {}: {err:#}", project.path.display())
                    })
                    .ok();
                Ok((watcher, author_missing))
            })
            .await;
            let failure = backend::load_failure(path, watcher.as_ref().err()).await;
            this.update(cx, |store, cx| {
                let Some(entry) = store.project_mut(&id) else {
                    return;
                };
                // The full reload below reads whatever was asked for meanwhile.
                if held {
                    entry.loading = None;
                    entry.queued = None;
                }
                match watcher {
                    Ok((watcher, author_missing)) => {
                        if entry.expanded {
                            entry.watcher = watcher;
                        }
                        store.refresh_forge(&id);
                        if author_missing && !std::mem::replace(&mut store.asked_author, true) {
                            cx.emit(StoreEvent::AuthorMissing(id.clone()));
                        }
                    }
                    Err(err) => {
                        tracing::warn!("Couldn't open {}: {err:#}", entry.project.name);
                        entry.failed(&err, failure);
                    }
                }
                // Behind a load still running, if one is.
                store.reload(&id, cx);
            })
            .ok();
        })
        .detach();
    }

    /// Reload `id`'s workspace, coalescing requests that arrive while a load or an operation
    /// is running.
    pub fn reload(&mut self, id: &ProjectId, cx: &mut Context<Self>) {
        self.load(id, Reload::full(), cx);
    }

    /// Load `id` again, as after changing its target, opening it first when it's watched but
    /// couldn't be opened before, as with a target several local branches track: no watcher
    /// would see what happens in it from then on.
    pub fn reload_or_open(&mut self, id: &ProjectId, cx: &mut Context<Self>) {
        match (self.project(id)).is_some_and(|entry| entry.expanded && entry.watcher.is_none()) {
            true => self.open_project(id, cx),
            false => self.reload(id, cx),
        }
    }

    /// Load again the expanded projects and the selected one whose folder went since they last
    /// loaded, and those that failed to load: a watcher doesn't see its own folder move, and
    /// what failed may have been fixed in a terminal. One that couldn't be opened, so isn't
    /// watched, opens.
    fn recheck_folders(&mut self, cx: &mut Context<Self>) {
        let selected = self.selection.as_ref().map(Selection::project);
        let checked: Vec<(ProjectId, PathBuf)> = (self.projects.iter())
            .filter(|entry| entry.expanded || selected == Some(&entry.id))
            .map(|entry| (entry.id.clone(), entry.project.path.clone()))
            .collect();
        cx.spawn(async move |this, cx| {
            for (id, path) in checked {
                let gone = backend::folder_gone(path).await;
                this.update(cx, |store, cx| {
                    if store
                        .project(&id)
                        .is_some_and(|entry| gone == entry.error.is_none())
                    {
                        store.reload_or_open(&id, cx);
                    }
                })
                .ok();
            }
        })
        .detach();
    }

    /// Replace the drawer's demand, even while a read runs. Only the delay can be cancelled.
    pub fn set_drawer_rows(
        &mut self,
        window: WindowId,
        viewport: DrawerViewport,
        cx: &mut Context<Self>,
    ) {
        if self.drawer.window == Some(window) && self.drawer.viewport == viewport {
            return;
        }
        self.drawer.window = Some(window);
        self.drawer.viewport = viewport;
        self.drawer.delay = None;
        if self.drawer.viewport.listing || !self.drawer.viewport.projects.is_empty() {
            self.drawer.delay = Some(cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(150))
                    .await;
                this.update(cx, |store, cx| {
                    store.drawer.delay = None;
                    store.read_next_row(cx);
                    store.read_drawer_activity(cx);
                })
                .ok();
            }));
        }
    }

    fn read_next_row(&mut self, cx: &mut Context<Self>) {
        let unread = |id: &ProjectId| {
            self.project(id).is_some_and(|entry| {
                !entry.expanded
                    && entry.workspace.is_none()
                    && entry.error.is_none()
                    && entry.loading.is_none()
                    && !self.busy_in(id)
            })
        };
        let Some(id) = self.drawer.next(&self.shown_windows, unread) else {
            return;
        };
        self.drawer.reading = true;
        let read = self.load_task(&id, Reload::full(), Loading::Drawer, cx);
        cx.spawn(async move |this, cx| {
            read.await;
            this.update(cx, |store, cx| {
                store.drawer.reading = false;
                store.read_next_row(cx);
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn read_selected_unwatched(&mut self, cx: &mut Context<Self>) {
        self.selection_read = None;
        let Some(item) = &self.selection else {
            return;
        };
        let id = item.project().clone();
        // The project page refreshes even a cached workspace to see if the target moved.
        let refresh = matches!(item, Selection::Project(_));
        let Some(entry) = self.project_mut(&id).filter(|entry| !entry.expanded) else {
            return;
        };
        if entry.loading.is_some() {
            entry.loading = Some(Loading::Foreground);
            return;
        }
        // Holding an arrow key should not start a blocking read for each row it passes.
        self.selection_read = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(150))
                .await;
            this.update(cx, |store, cx| store.read_unwatched(&id, refresh, cx))
                .ok();
        }));
    }

    /// Selecting or unfolding a project needs its locks too, even if the drawer started the read.
    pub fn read_unwatched(&mut self, id: &ProjectId, refresh: bool, cx: &mut Context<Self>) {
        let Some(entry) = self.project_mut(id).filter(|entry| !entry.expanded) else {
            return;
        };
        if entry.loading.is_some() {
            entry.loading = Some(Loading::Foreground);
        } else if refresh || entry.workspace.is_none() {
            self.reload(id, cx);
        } else if !self.locks.contains_key(id) && !self.locks_reading.contains_key(id) {
            self.read_locks(id, cx);
        }
    }

    /// Load `id` again: all of it; or its commits and branches, keeping the files shown but
    /// for those `reload` names; or just those files, on top of the commits shown.
    pub(super) fn load(&mut self, id: &ProjectId, reload: Reload, cx: &mut Context<Self>) {
        self.load_task(id, reload, Loading::Foreground, cx).detach();
    }

    /// [`Store::load`], as a task that ends once what it read has landed, or at once when that's
    /// left to a load or an operation under way.
    fn load_task(
        &mut self,
        id: &ProjectId,
        reload: Reload,
        loading: Loading,
        cx: &mut Context<Self>,
    ) -> Task<()> {
        // While an operation changes `id`, the reload after it reads this too, and loading
        // now would only queue in front of that one.
        if let Some(running) = self.loads_wait_on(id) {
            running.deferred.merge(reload);
            return Task::ready(());
        }
        let Some(entry) = self.project_mut(id) else {
            self.reloads_finished(id);
            self.settled(id, cx);
            return Task::ready(());
        };
        if entry.loading.is_some() {
            entry.queued.get_or_insert_default().merge(reload);
            return Task::ready(());
        }
        entry.loading = Some(loading);
        // A full load reads file stamps too. Claim the check now, so focus returning
        // during the load can invalidate it just like a standalone check.
        if reload.full {
            entry.activity_check = ActivityCheck::Done;
        }
        // Only a project with nothing loaded yet shows that it's loading, so other loads start
        // without a redraw.
        if entry.workspace.is_none() {
            cx.notify();
        }
        // Loads of one project don't overlap, so what's shown is still current.
        let (shown, kept) = match entry.workspace.as_deref().filter(|_| !reload.full) {
            Some(shown) if reload.commits => (
                None,
                backend::Kept::from(shown, reload.main, &reload.linked),
            ),
            shown => (shown.cloned(), backend::Kept::default()),
        };
        let path = entry.project.path.clone();
        let id = id.clone();
        // Started after the mutation finished, so it sees what the mutation did.
        let settles = self.reloads_finished(&id);
        cx.spawn(async move |this, cx| {
            let folder = path.clone();
            let result = backend::run(move || match shown {
                Some(shown) => {
                    backend::reload_uncommitted(&path, shown, reload.main, &reload.linked)
                }
                None => backend::load_workspace(&path, kept),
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
                let Some(entry) = store.project_mut(&id) else {
                    store.settled(&id, cx);
                    return;
                };
                let loading = entry.loading.take();
                let queued = entry.queued.take();
                if entry.project.path != folder {
                    if settles {
                        store.settled(&id, cx);
                    }
                    if let Some(queued) = queued {
                        store.load(&id, queued, cx);
                    }
                    cx.notify();
                    return;
                }
                let first_read = entry.workspace.is_none();
                if reload.full && result.is_err() {
                    entry.activity_check = ActivityCheck::Needed;
                }
                let recheck_activity =
                    !entry.expanded && entry.activity_check == ActivityCheck::Needed;
                match result {
                    Ok(workspace) => {
                        if reload.full {
                            entry.last_file_activity = None;
                        }
                        store.workspace_loaded(&id, workspace, fresh, cx);
                        if matches!(loading, Some(Loading::Foreground)) {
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
                if recheck_activity {
                    // The scan on activation skips projects still loading.
                    store.read_drawer_activity(cx);
                }
            })
            .ok();
        })
    }

    /// Read what `id`'s uncommitted hunks build on as it's loaded now, once a read running
    /// already ends.
    fn read_locks(&mut self, id: &ProjectId, cx: &mut Context<Self>) {
        if let Some(again) = self.locks_reading.get_mut(id) {
            *again = true;
            return;
        }
        let input = self.workspace(id).map(Workspace::lock_input);
        let (Some(path), Some(input)) = (self.path(id), input) else {
            return;
        };
        self.locks_reading.insert(id.clone(), false);
        let id = id.clone();
        cx.spawn(async move |this, cx| {
            let folder = path.clone();
            let read = backend::run(move || backend::locks::read_locks(&path, input)).await;
            this.update(cx, |store, cx| {
                let again = store.locks_reading.remove(&id).unwrap_or(false);
                if store
                    .project(&id)
                    .is_some_and(|entry| entry.project.path == folder)
                {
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
        // The file watcher learns which worktrees to watch when it starts, so one added,
        // shown again or archived starts it over. Edit mode lists none, so going in and out
        // of it doesn't count.
        let unwatched = self.workspace(id).is_some_and(|old| {
            let names = |ws: &Workspace| -> HashSet<bstr::BString> {
                ws.worktrees.iter().map(|w| w.name.clone()).collect()
            };
            old.editing.is_none() && names(old) != names(&workspace)
        });
        self.remember_commits(id, &workspace, cx);
        self.order_worktrees(id, &workspace, cx);
        if let Some(entry) = self.project_mut(id) {
            entry.workspace = Some(Rc::new(workspace));
            entry.read();
        }
        if unwatched {
            self.rewatch(id, cx);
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

/// Watch `project` for changes, sending them as `id`'s to `changes`.
fn watch(
    project: &Project,
    id: ProjectId,
    changes: mpsc::UnboundedSender<Change>,
) -> anyhow::Result<Watcher> {
    backend::watch::watch(project, move |git, checkout, paths| {
        changes
            .unbounded_send((id.clone(), git, checkout, paths))
            .ok();
    })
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
    use crate::backend::{CommitId, Workspace, short_ref};
    use crate::state::Selection;

    #[test]
    fn drawer_reads_follow_the_current_viewport_one_at_a_time() {
        let window = gpui::WindowId::from(1);
        let shown = std::collections::HashSet::from([window]);
        let mut drawer = super::DrawerReads {
            window: Some(window),
            viewport: super::DrawerViewport {
                listing: true,
                projects: vec!["slow".into(), "passed".into()],
            },
            delay: Some(gpui::Task::ready(())),
            ..Default::default()
        };
        let next = |drawer: &super::DrawerReads| drawer.next(&shown, |id| id != "loaded");
        assert_eq!(next(&drawer), None, "scrolling hasn't settled");
        drawer.delay = None;
        assert_eq!(next(&drawer).as_deref(), Some("slow"), "top row first");
        drawer.reading = true;
        drawer.viewport.projects = vec!["loaded".into(), "new".into()];
        assert_eq!(next(&drawer), None, "the old read can finish");
        drawer.reading = false;
        assert_eq!(
            drawer.next(&Default::default(), |_| true),
            None,
            "the navigator window is hidden"
        );
        assert_eq!(
            next(&drawer).as_deref(),
            Some("new"),
            "skip cached and scrolled-away rows"
        );
        drawer.viewport.projects.clear();
        assert_eq!(next(&drawer), None, "closing the drawer leaves no backlog");
    }

    #[test]
    fn activity_sort_checks_offscreen_projects_again_when_focus_returns() {
        use super::{ActivityCheck, DrawerReads, DrawerViewport, Prefs, Project, ProjectEntry};

        let window = gpui::WindowId::from(1);
        let shown = std::collections::HashSet::from([window]);
        let mut drawer = DrawerReads {
            window: Some(window),
            viewport: DrawerViewport {
                listing: true,
                projects: vec!["visible".into()],
            },
            ..Default::default()
        };
        let project = |name: &str, expanded| {
            let project = Project {
                name: name.into(),
                id: name.into(),
                path: name.into(),
                last_active: Some(crate::ui::now()),
                last_fetch: None,
            };
            ProjectEntry::new(project.id.clone().into(), project, expanded)
        };
        let mut projects = [
            project("watched", true),
            project("offscreen", false),
            project("visible", false),
        ];
        let mut prefs = Prefs::default();
        let next = |drawer: &DrawerReads, prefs: &Prefs, projects: &mut [ProjectEntry]| {
            drawer
                .next_activity(&shown, prefs, projects)
                .map(|entry| entry.id.clone())
        };
        assert_eq!(
            next(&drawer, &prefs, &mut projects),
            None,
            "by name needs no scan"
        );
        prefs.active_projects_only = true;
        assert_eq!(
            next(&drawer, &prefs, &mut projects),
            None,
            "Git already says both are active"
        );
        prefs.projects_by_activity = true;
        for active_only in [false, true] {
            prefs.active_projects_only = active_only;
            assert_eq!(
                next(&drawer, &prefs, &mut projects).as_deref(),
                Some("offscreen"),
                "sorting needs edits even for projects Git already calls active"
            );
        }
        projects[1].activity_check = ActivityCheck::Done;
        projects[2].activity_check = ActivityCheck::Checking;
        assert_eq!(
            next(&drawer, &prefs, &mut projects),
            None,
            "reopening the drawer doesn't repeat completed or pending checks"
        );
        DrawerReads::invalidate_activity(&mut projects);
        assert_eq!(
            next(&drawer, &prefs, &mut projects).as_deref(),
            Some("offscreen"),
            "focus invalidates completed checks"
        );
        projects[1].activity_check = ActivityCheck::Done;
        assert_eq!(
            next(&drawer, &prefs, &mut projects).as_deref(),
            Some("visible"),
            "a check pending when focus returned must run again too"
        );
        assert!(
            drawer
                .next_activity(&Default::default(), &prefs, &mut projects)
                .is_none(),
            "the navigator window is hidden"
        );
        drawer.viewport = DrawerViewport::default();
        assert_eq!(
            next(&drawer, &prefs, &mut projects),
            None,
            "a closed drawer doesn't scan"
        );
        drawer.viewport.listing = true;
        prefs.projects_by_activity = false;
        projects[2].project.last_active = None;
        assert_eq!(
            next(&drawer, &prefs, &mut projects).as_deref(),
            Some("visible"),
            "even an empty active-only listing can discover edits"
        );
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

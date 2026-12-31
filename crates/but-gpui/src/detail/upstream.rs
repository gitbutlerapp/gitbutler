//! A project's page: where it is, when it last fetched, how busy the target has been and
//! who's been committing to it, and its history, the commits the workspace doesn't have yet
//! first, each with the pull request that merged it. Selecting a commit shows its diff.

use std::cell::Cell;
use std::collections::{BTreeSet, HashSet};
use std::time::{Duration, Instant};

use gpui::{
    AnyElement, App, Bounds, Context, MouseButton, MouseDownEvent, Pixels, Point, SharedString,
    Window, div, prelude::*,
};

mod changed_path;
mod reload;
mod shipped;

use super::panes::{
    Crumb, CrumbTo, GROUP_GAP, SIDE_INSET, measured, message_body, meta_item, meta_row, not_found,
    page_title, pinned_label, reveal_side_row, rows_under, side_filters, side_header, side_list,
    step_from, title_text, unfinished_banner, with_pinned_label,
};
use super::pull_request::{TABS_HEIGHT, tabs_id};
use super::slots::{SlotGesture, SlotPick, ends_drag, slot_gestures};
use super::{Detail, PageFold};
use crate::app::{CopyCommitId, CopyPullRequestLink, OpenPullRequest};
use crate::backend::upstream::{self, ACTIVITY_DAYS, Overview, PathQuery, Person, TargetCommit};
use crate::backend::{self, Checkout, CommitId, DiffSource, Forge};
use crate::clipboard;
use crate::edits::{CherryPick, Revert};
use crate::overlays::{MenuItem, has_keys};
use crate::state::{Pane, Part, ProjectId, ProjectTab, Selection};
use crate::theme::{Hue, Theme};
use crate::transfer::Moving;
use crate::ui::Text;
use crate::ui::emoji::ProjectIcon;
use crate::ui::fold::inert;
use crate::ui::markdown;
use crate::ui::meta_path;
use crate::ui::person::{author_avatar, byline, byline_avatar};
use crate::ui::{
    ButtonStyle, CommitPlace, Fold, Guide, Icon, SidebarRow, Tab, Tooltip, activity_chart, button,
    commit_item, dp, error_summary, field_leading, filter_input, fixed, group_label, h_flex, icon,
    icon_button, list_row, list_sticky_header, loading_item, more_item, muted, pane_edge, plural,
    resize_handle, resize_pane, shortcut, shown_row, sidebar_row, small_icon, tab, tabs, tag,
    v_flex,
};

/// What the page opens on: what merged lately, even when nothing did, once the target's
/// summed up, else the newest commit.
fn opening(summary: Option<&Overview>, commits: &[TargetCommit]) -> Option<Picked> {
    (summary.is_some().then_some(Picked::Shipped))
        .or_else(|| commits.first().map(|c| Picked::Commit(c.id)))
}

/// What a target commit's message says after its title: its body without the line naming the
/// pull request it merged, or that pull request's description when that's all it says.
fn target_text(commit: &TargetCommit) -> String {
    // A merge names the pull request by its title, which the body often repeats.
    let names_review =
        |line: &&str| (commit.review.as_ref()).is_some_and(|r| line.trim() == r.title);
    let own = (commit.body.lines())
        .filter(|line| !names_review(line))
        .any(|line| !line.trim().is_empty());
    // A merge with no more to say than the pull request it merged says what that does, in
    // its description's words.
    let described;
    let text = match (own, &commit.review) {
        (false, Some(review)) if !review.body.trim().is_empty() => {
            let end = review.body.floor_char_boundary(4096);
            let body = review.body.get(..end).unwrap_or(&review.body);
            let blocks = markdown::parse(body);
            described = markdown::selected_text(&blocks, ((0, 0), (blocks.len(), 0)));
            &described
        }
        _ => &commit.body,
    };
    let shown = (text.lines())
        .filter(|line| !names_review(line))
        .collect::<Vec<_>>()
        .join("\n");
    shown.trim().to_owned()
}

/// The branch a merge brought in: its pull request's, else as its message names it, as
/// "Merge pull request #1 from owner/branch" or "Merge branch 'branch'".
fn merged_branch(commit: &TargetCommit) -> Option<String> {
    if !commit.merge {
        return None;
    }
    if let Some(review) = &commit.review
        && !review.source_branch.is_empty()
    {
        return Some(review.source_branch.clone());
    }
    named_in(&commit.title).map(str::to_owned)
}

/// The branch a merge's `title` names, as Git and GitHub write it.
fn named_in(title: &str) -> Option<&str> {
    let title = title.trim();
    if let Some(rest) = title.strip_prefix("Merge pull request #") {
        let from = rest.split_once(" from ")?.1.split_whitespace().next()?;
        // The owner, then the branch, whose own name can hold slashes.
        return Some(from.split_once('/').map_or(from, |(_, branch)| branch));
    }
    let rest = title.strip_prefix("Merge branch '")?;
    Some(rest.split_once('\'')?.0)
}

/// What a target commit is called: the pull request it merged, by its title,
/// or else the commit's own title.
pub(super) fn label(commit: &TargetCommit) -> SharedString {
    match (commit.review.as_ref()).filter(|review| !review.title.is_empty()) {
        Some(review) => review.title.clone().into(),
        None => crate::ui::commit_title(&commit.title),
    }
}

/// How many target commits a page holds.
const PAGE: u32 = 50;

/// A reload that changes nothing the list shows still refreshes it this often, for the
/// fetch time.
const STALE_AFTER: Duration = Duration::from_secs(60);

/// How wide the files beside a list page's list leave the diff, until they're at their
/// narrowest.
const MIN_DIFF: f32 = 560.;

/// What's picked on the page: what merged lately, or a commit of the target.
#[derive(Clone, Copy, PartialEq)]
enum Picked {
    Shipped,
    Commit(CommitId),
}

pub(super) struct Upstream {
    commits: Vec<TargetCommit>,
    more: bool,
    selected: Option<Picked>,
    /// The commit of the selected merge shown in place of everything it brought in.
    merged_pick: Option<CommitId>,
    /// What merged lately and the activity, read with the newest page; `None` until read, or
    /// when there's no target to read them from.
    summary: Option<Overview>,
    /// When the project last fetched successfully, and why the last fetch failed; `None`
    /// when it has no remote to fetch from.
    fetch: Option<(Option<i64>, Option<String>)>,
    /// The forge the project is on, when no account for it is connected.
    unconnected_forge: Option<Forge>,
    /// What the list was loaded for, and when.
    seen: (u64, Instant),
    /// Why reading the history failed, shown in place of the list.
    failed: Option<String>,
    /// Reading the next page, which starts once its row scrolls into view, or on Show older.
    paging: Cell<Paging>,
    /// A commit picked off what merged lately, not listed yet: the pages are read until it is.
    pending: Option<CommitId>,
    view: View,
}

impl Upstream {
    /// A page with nothing read yet, filtered to `view`.
    fn unread(view: View) -> Self {
        Self {
            commits: Vec::new(),
            more: false,
            selected: None,
            merged_pick: None,
            summary: None,
            // Whether it has a remote isn't known yet, which `None` would say it hasn't.
            fetch: Some((None, None)),
            unconnected_forge: None,
            seen: (0, Instant::now()),
            failed: None,
            paging: Cell::new(Paging::Idle),
            pending: None,
            view,
        }
    }

    /// The activity's days picked, while any are.
    fn picked_days(&self) -> Option<&BTreeSet<i64>> {
        Some(&self.view.days.slots).filter(|days| !days.is_empty())
    }

    fn picked_person(&self) -> Option<&Person> {
        let email = self.view.person.as_ref()?;
        let summary = self.summary.as_ref()?;
        summary.people.iter().find(|person| person.email == *email)
    }
}

/// What the history is filtered to, by the activity's days, whose commits by email and the
/// part of the repository by what merged there, and the merges whose commits show under them.
/// A reload keeps it.
#[derive(Default)]
struct View {
    days: SlotPick,
    person: Option<String>,
    area: Option<String>,
    /// Only the commits that changed these paths are read.
    path: Option<PathQuery>,
    open_merges: HashSet<CommitId>,
    /// The Shipped lists Show all has listed in full.
    open_lists: HashSet<shipped::ShippedList>,
    /// The rows to draw while [`PageFold::Came`] and [`PageFold::Went`] move.
    moving: reload::Moving,
}

#[derive(Clone, Copy, PartialEq)]
enum Paging {
    Idle,
    Loading,
    /// Reading it failed, so it waits for a click rather than trying again every frame.
    Failed,
}

#[derive(Clone, PartialEq)]
enum Row {
    /// A day's label, and whether a group goes before it, so a gap goes over it.
    Heading(String, bool),
    /// Over the commits not in the workspace yet, with Update.
    Incoming,
    /// Under those, the button that brings them in. It says no count: a filter or a page
    /// lists only some of them, and Update brings in all.
    Update,
    Commit(usize),
    /// A merge's commit, by the merge's index and its own among those it merged.
    Merged(usize, usize),
    /// What there is to say under a merge instead of its commits.
    Note(&'static str),
    More,
    /// Past the activity's days, while filtering: older ones, read on a click.
    Older,
    /// Looking through what the commits changed for the words in the filter.
    ChangedPath,
}

impl Detail {
    /// Load the newest target commits, or with `more` the next page; unless `force`, only
    /// when the target moved or the list is a minute old, and not while they're being read.
    pub(super) fn load_upstream(
        &mut self,
        project: &ProjectId,
        more: bool,
        force: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(path) = self.store.read(cx).path(project) else {
            return;
        };
        if self.editing(project, cx).is_some() {
            return;
        }
        let seen = self.upstream_fingerprint(project, cx);
        let current = self.upstream_for(project);
        if !force
            && !more
            && (self.upstream_loading.as_ref() == Some(project)
                || current.is_some_and(|u| {
                    u.failed.is_none() && u.seen.0 == seen && u.seen.1.elapsed() < STALE_AFTER
                }))
        {
            return;
        }
        // Older ones say they're reading, wherever the read started.
        if let Some(upstream) = current.filter(|_| more) {
            upstream.paging.set(Paging::Loading);
        }
        let after = current
            .filter(|_| more)
            .and_then(|u| u.commits.last())
            .map(|commit| commit.id);
        // Reading back for a commit picked off Shipped or for a filter, a few pages at once
        // rather than a frame's wait between each, and for words, which can be years back on
        // a click, many more.
        let words = !self.target_filter.read(cx).text().trim().is_empty();
        let reading_back = words
            || current.is_some_and(|u| {
                u.pending.is_some() || u.view.area.is_some() || u.view.person.is_some()
            });
        let changing = current.and_then(|u| u.view.path.clone());
        let limit = match more {
            // The commits found, however far back they are.
            true if changing.is_some() => PAGE,
            true if words => PAGE * 100,
            true if reading_back => PAGE * 8,
            true => PAGE,
            false => current.map_or(PAGE, |u| (u.commits.len() as u32).max(PAGE)),
        };
        let project = project.clone();
        let workspace = self.store.read(cx).workspace(&project);
        let forge = workspace.and_then(|ws| ws.forge);
        // What merged lately, only with the newest page: paging further back keeps what was
        // read.
        let newest = !more;
        let now = crate::ui::now();
        // The branches the header counts are the Branches page's, read on their own rather
        // than waited for; that page then opens with them.
        if newest && workspace.is_some_and(|ws| ws.target.is_some()) {
            self.load_branches(&project, false, cx);
        }
        let refs = self.refs(&project, cx);
        self.upstream_loading = newest.then(|| project.clone());
        self._upstream_load = cx.spawn(async move |this, cx| {
            let result = backend::run(move || {
                // What merged lately takes longest, so it's read beside the page rather than
                // after it.
                std::thread::scope(|scope| {
                    let summary = newest
                        .then(|| scope.spawn(|| upstream::overview(&path, now, ACTIVITY_DAYS)));
                    let (mut commits, mut more) = match &changing {
                        Some(query) => {
                            upstream::target_commits_changing(&path, query, after, limit)?
                        }
                        None => upstream::target_commits(&path, after, limit)?,
                    };
                    // The newest page stops where the workspace forked off, often a commit or
                    // two in, so the rest of a page is read with it rather than a wait after.
                    let short = PAGE.saturating_sub(commits.len() as u32);
                    if let Some(last) = commits.last().map(|c| c.id).filter(|_| more && short > 0) {
                        let (older, older_more) =
                            upstream::target_commits(&path, Some(last), short)?;
                        commits.extend(older);
                        more = older_more;
                    }
                    let page = (commits, more);
                    let connected = forge.is_none_or(|forge| {
                        (backend::accounts::accounts().iter()).any(|account| account.forge == forge)
                    });
                    let fetch = upstream::fetch_status(&path)?;
                    let summary = summary
                        .and_then(|s| joined(s.join(), "what merged"))
                        .flatten();
                    Ok((page, fetch, forge.filter(|_| !connected), summary))
                })
            })
            .await;
            this.update(cx, |this, cx| {
                this.upstream_loading = None;
                let shown = this.on_tab(ProjectTab::Overview).as_ref() == Some(&project);
                // Whether branches or pull requests changed while this was read.
                let refs_moved = newest && refs != this.refs(&project, cx);
                let ((commits, mut has_more), fetch, unconnected_forge, summary) = match result {
                    Ok(loaded) => loaded,
                    // Paging further back keeps what's listed.
                    Err(err) if more => {
                        if let Some(upstream) = this.upstream.get_mut(&project) {
                            upstream.paging.set(Paging::Failed);
                            // A commit waited for isn't, rather than with every reload.
                            upstream.pending = None;
                            cx.notify();
                        }
                        this.store.update(cx, |store, cx| {
                            store.failed("Couldn't read more of the history", &err, cx)
                        });
                        return;
                    }
                    Err(err) => {
                        // When it last fetched is still known, though the history can't be read,
                        // and what it's filtered to stays. On a first read, only whether it has a
                        // remote may be known.
                        let remote = (this.store.read(cx).workspace(&project))
                            .is_none_or(|ws| !ws.remoteless);
                        let (fetch, view) = (this.upstream.remove(&project))
                            .map_or((remote.then_some((None, None)), View::default()), |u| {
                                (u.fetch, u.view)
                            });
                        this.upstream.insert(
                            project.clone(),
                            Upstream {
                                fetch,
                                seen: (seen, Instant::now()),
                                failed: Some(backend::read_failure(&err)),
                                ..Upstream::unread(view)
                            },
                        );
                        this.refresh_diff(false, cx);
                        if shown && (refs_moved || seen != this.upstream_fingerprint(&project, cx))
                        {
                            this.load_upstream(&project, false, true, cx);
                        }
                        return cx.notify();
                    }
                };
                let listed = this.listed(&project, cx);
                let mut previous = this.upstream.remove(&project);
                let view =
                    (previous.as_mut().map(|u| std::mem::take(&mut u.view))).unwrap_or_default();
                let pending = previous.as_ref().and_then(|u| u.pending);
                // Read before its project's target was known, as an unwatched one's first page
                // is, the page fell back to its newest commit: it opens properly now.
                let first_summed = previous.as_ref().is_some_and(|u| u.summary.is_none());
                // A page further back says nothing of whether the newest are current, as when
                // it cut short the reload after a fetch.
                let now = (seen, Instant::now());
                let (mut list, was, pick, seen, summary, older) = match previous {
                    Some(previous) if more => (
                        previous.commits,
                        previous.selected,
                        previous.merged_pick,
                        previous.seen,
                        previous.summary,
                        Vec::new(),
                    ),
                    // The newest page stops where the workspace forked off, so the older pages
                    // read before stay, from where it stops, and one picked from them with it.
                    Some(previous) => {
                        let mut read = previous.commits;
                        let at = (commits.last())
                            .and_then(|last| read.iter().position(|c| c.id == last.id));
                        let older = match at {
                            Some(at) => {
                                has_more = previous.more;
                                read.split_off(at + 1)
                            }
                            None => Vec::new(),
                        };
                        let (selected, pick) = (previous.selected, previous.merged_pick);
                        (Vec::new(), selected, pick, now, summary, older)
                    }
                    None => (Vec::new(), None, None, now, summary, Vec::new()),
                };
                list.extend(commits);
                list.extend(older);
                let selected = was
                    .filter(|_| !(first_summed && summary.is_some()))
                    .filter(|picked| match picked {
                        Picked::Shipped => summary.is_some(),
                        Picked::Commit(id) => list.iter().any(|c| c.id == *id),
                    })
                    // The newest that changed the path, rather than what merged lately.
                    .or_else(|| {
                        (view.path.as_ref())
                            .and(list.first())
                            .map(|c| Picked::Commit(c.id))
                    })
                    .or_else(|| opening(summary.as_ref(), &list));
                // A commit picked before it was listed, once it is, while it can be: what merged
                // lately goes back no further than the summary's first day.
                let found = pending.filter(|id| list.iter().any(|c| c.id == *id));
                let within = (summary.as_ref().zip(list.last()))
                    .is_some_and(|(s, oldest)| oldest.time >= upstream::day_start(s.first_day));
                let pending = pending.filter(|_| found.is_none() && has_more && within);
                this.upstream.insert(
                    project.clone(),
                    Upstream {
                        commits: list,
                        more: has_more,
                        selected,
                        // A merge's commit stays picked while the merge stays selected.
                        merged_pick: pick.filter(|_| selected == was),
                        summary,
                        fetch,
                        unconnected_forge,
                        seen,
                        failed: None,
                        paging: Cell::new(Paging::Idle),
                        pending,
                        view,
                    },
                );
                this.follow_reload(&project, &listed, cx);
                if selected != was {
                    this.open_at_path_filtered(&project);
                }
                this.refresh_diff(false, cx);
                this.load_selected_merge(&project, cx);
                // Left since, the page keeps the pick for later rather than taking over what's
                // shown now, as a composer opened meanwhile.
                match found {
                    Some(id) if shown => {
                        this.pick_on_page(&project, Picked::Commit(id), None, cx);
                        this.scroll_to_picked(&project, cx);
                    }
                    Some(id) => {
                        if let Some(upstream) = this.upstream.get_mut(&project) {
                            upstream.selected = Some(Picked::Commit(id));
                        }
                    }
                    None => {}
                }
                if shown {
                    this.open_waiting(true, cx);
                }
                // The newest are read again if they changed meanwhile: a reload left this read to
                // land, or a page further back cut one short.
                if pending.is_some() {
                    this.load_upstream(&project, true, false, cx);
                } else if shown && (refs_moved || seen.0 != this.upstream_fingerprint(&project, cx))
                {
                    this.load_upstream(&project, false, true, cx);
                }
                cx.notify();
            })
            .ok();
        });
    }

    fn upstream_fingerprint(&self, project: &ProjectId, cx: &Context<Self>) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        let store = self.store.read(cx);
        // A fetch that brought nothing in still changes when the page says it fetched, and
        // one that failed, what it says about that.
        (store.fetched_at(project), store.fetch_failed_at(project)).hash(&mut hasher);
        if let Some(workspace) = store.workspace(project) {
            workspace
                .target
                .as_ref()
                .map(|t| (&t.name, t.behind))
                .hash(&mut hasher);
            for branch in workspace.branches_in(&Checkout::Main) {
                branch.commits.last().map(|c| c.id.0).hash(&mut hasher);
            }
        }
        hasher.finish()
    }

    fn upstream_for(&self, project: &ProjectId) -> Option<&Upstream> {
        self.upstream.get(project)
    }

    pub(super) fn selected_target_commit(&self, project: &ProjectId) -> Option<&TargetCommit> {
        let upstream = self.upstream_for(project)?;
        let Picked::Commit(id) = upstream.selected? else {
            return None;
        };
        upstream.commits.iter().find(|c| c.id == id)
    }

    pub(super) fn upstream_source(
        &self,
        project: &ProjectId,
        cx: &gpui::App,
    ) -> Option<DiffSource> {
        match self.upstream_for(project)?.selected? {
            // Or the commit of a merge picked to show in its place.
            Picked::Commit(id) => Some(DiffSource::Commit(
                self.merged_commit(project, cx).map_or(id, |c| c.id),
            )),
            Picked::Shipped => None,
        }
    }

    /// Whether the project's page shows a commit of its target, with its message over its
    /// diff, as it does unless it's editing a commit.
    pub(super) fn showing_target_commit(&self, project: &ProjectId, cx: &gpui::App) -> bool {
        self.editing(project, cx).is_none() && self.selected_target_commit(project).is_some()
    }

    /// The merge selected on the project's page, and the commits it brought in, once read.
    fn selected_merge<'a>(
        &'a self,
        project: &ProjectId,
        cx: &'a gpui::App,
    ) -> Option<(&'a TargetCommit, Option<&'a [TargetCommit]>)> {
        let commit = self.selected_target_commit(project).filter(|c| c.merge)?;
        let merged = (self.store.read(cx).merged.get(&commit.id))
            .and_then(|m| m.as_ref())
            .map(|(commits, _)| commits.as_slice());
        Some((commit, merged))
    }

    /// The commit of a merge picked to show in its place.
    fn merged_commit<'a>(
        &'a self,
        project: &ProjectId,
        cx: &'a gpui::App,
    ) -> Option<&'a TargetCommit> {
        let (_, merged) = self.selected_merge(project, cx)?;
        let pick = self.upstream_for(project)?.merged_pick?;
        merged?.iter().find(|c| c.id == pick)
    }

    /// The target commit whose message shows over the diff: the commit of a merge picked, or
    /// else the one selected.
    pub(super) fn shown_target_commit<'a>(
        &'a self,
        project: &ProjectId,
        cx: &'a gpui::App,
    ) -> Option<&'a TargetCommit> {
        (self.merged_commit(project, cx)).or_else(|| self.selected_target_commit(project))
    }

    /// Whether the window leaves the diff out, as a pull request and what merged take its
    /// place.
    pub fn diff_hidden(&self, cx: &gpui::App) -> bool {
        self.over_changes(cx)
            || self.showing_shipped(cx)
            || self.showing_branches_overview()
            || self.choosing_target(cx)
            || self.overview_only()
    }

    /// Whether the project's page asks which of the local branches tracking its target is it.
    pub fn choosing_target(&self, cx: &gpui::App) -> bool {
        let store = self.store.read(cx);
        (self.on_tab(ProjectTab::Overview)).is_some_and(|project| {
            (store.project(&project)).is_some_and(|entry| entry.target_choice.is_some())
        })
    }

    /// Whether a list page shows a commit's or a branch's files between its list and the diff.
    pub(super) fn has_files_beside(&self, cx: &gpui::App) -> bool {
        let project_on = |tab| self.on_tab(tab);
        let shows = (project_on(ProjectTab::Overview))
            .is_some_and(|project| self.showing_target_commit(&project, cx))
            || (project_on(ProjectTab::Branches))
                .is_some_and(|project| self.selected_other_branch(&project).is_some())
            || self.graph_beside();
        shows && !self.over_changes(cx)
    }

    /// Whether a list page shows the files beside its list: it has some, and they aren't
    /// hidden, as they are at first.
    pub(crate) fn beside_files_shown(&self, cx: &gpui::App) -> bool {
        self.has_files_beside(cx) && !self.hides_beside_files(cx)
    }

    /// How wide the files beside a list page's list are while they show: as wide as dragged,
    /// narrowed to leave the diff its room down to their narrowest.
    pub(super) fn beside_files_width(&self, cx: &gpui::App) -> f32 {
        let room = self.beside_width.get() - MIN_DIFF;
        let width = self.store.read(cx).width(Pane::BesideFiles).min(room);
        width.max(Pane::BesideFiles.limits().0)
    }

    /// Read the selected commit's merged commits, if it's a merge.
    fn load_selected_merge(&mut self, project: &ProjectId, cx: &mut Context<Self>) {
        let merge = (self.selected_target_commit(project))
            .filter(|c| c.merge)
            .map(|c| c.id);
        if let Some(id) = merge {
            self.store
                .update(cx, |store, cx| store.load_merged(project, id, cx));
        }
    }

    /// Show merge `id`'s commits under it, or fold them away, by hand: it stays as it's left.
    /// Folding them over the one picked shows the merge.
    fn toggle_merge(&mut self, project: &ProjectId, id: CommitId, cx: &mut Context<Self>) {
        let Some(upstream) = self.upstream.get_mut(project) else {
            return;
        };
        let open = upstream.view.open_merges.insert(id);
        if open {
            self.store
                .update(cx, |store, cx| store.load_merged(project, id, cx));
        } else {
            upstream.view.open_merges.remove(&id);
            if upstream.selected == Some(Picked::Commit(id)) && upstream.merged_pick.is_some() {
                self.pick_on_page(project, Picked::Commit(id), None, cx);
            }
        }
        self.page_folds.start(PageFold::Merge(id), open, cx);
        cx.notify();
    }

    /// Beside a list page's list, what's selected in it: its `header`, a commit's message or a
    /// branch's, if any; tabs when it has a pull request; and under them the pull request, or
    /// the files unless they're hidden, the window drawing the diff over the rest.
    pub(super) fn list_beside(
        &self,
        project: &ProjectId,
        header: Option<AnyElement>,
        theme: &Theme,
        window: &gpui::Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        let below = match (self.showing_review(cx), self.showing_brief()) {
            (true, _) => self.render_review_tab(project, theme, cx),
            (false, true) => self.render_brief_tab(theme, window, cx),
            (false, false) => self.render_files_beside(theme, window, cx),
        };
        let tabs = self.page_tabs(theme, window, cx).map(|tabs| {
            h_flex()
                .flex_none()
                .h(dp(TABS_HEIGHT))
                .px(dp(16.))
                .items_end()
                .border_b_1()
                .border_color(theme.border_subtle)
                .child(tabs)
        });
        // How wide it is, for whether the files fit beside the diff.
        let width = measured(&self.beside_width, &self.app, |bounds| {
            bounds.size.width.into()
        });
        v_flex()
            .relative()
            .flex_1()
            .h_full()
            .min_w_0()
            .children(header)
            .children(tabs)
            .child(below)
            .child(width)
            .into_any_element()
    }

    /// Under a list page's tabs: the files unless they're hidden, beside the diff, which the
    /// window draws over the rest. Sliding, they stay as they are, the diff sliding over them,
    /// and shutting, they're drawn till it's over them.
    fn render_files_beside(
        &self,
        theme: &Theme,
        window: &Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        let shown = self.beside_files_shown(cx);
        let drawn =
            shown || (self.has_files_beside(cx) && self.beside_slide.closing(Instant::now()));
        h_flex()
            .flex_1()
            .min_h_0()
            .items_start()
            .on_drag_move(resize_pane(Pane::BesideFiles, 0., self.store.clone()))
            .when(drawn, |el| {
                el.child(inert(
                    v_flex()
                        .w(dp(self.beside_files_width(cx)))
                        .flex_none()
                        .relative()
                        .h_full()
                        .pr(fixed(1.))
                        // Its own focus, so a file picked shows solid and the arrows step
                        // through the files, as in a checkout's file list.
                        .track_focus(&self.files_focus)
                        .key_context("Files")
                        .child(self.render_diff_file_list(theme, window, cx))
                        .child(pane_edge(theme))
                        .child(resize_handle(Pane::BesideFiles, &self.store, theme, cx)),
                    !shown,
                ))
            })
            .into_any_element()
    }

    /// Whether the message over a list page's diff draws: a commit's, or an opened branch's
    /// header. Always, unless it lists first among the files instead, as a commit's page
    /// or a branch's.
    pub(super) fn list_header_shown(&self, project: &ProjectId, cx: &gpui::App) -> bool {
        let on_branches = self.on_tab(ProjectTab::Branches).is_some();
        let part = match on_branches && self.picked_branch_commit(project).is_none() {
            true => Part::BranchHeader,
            false => Part::CommitHeader,
        };
        self.store.read(cx).prefs.shows(part)
    }

    /// The commit whose message shows over a list page's diff: the project page's, or the
    /// one picked of the opened branch.
    pub(super) fn target_message_commit<'a>(
        &'a self,
        project: &ProjectId,
        cx: &'a gpui::App,
    ) -> Option<&'a TargetCommit> {
        match (self.selection()?, self.project_tab()) {
            (Selection::Project(_), ProjectTab::Overview) => self.shown_target_commit(project, cx),
            (Selection::Project(_), ProjectTab::Branches) => self.picked_branch_commit(project),
            _ => None,
        }
    }

    /// [`Self::target_message_commit`]'s message, where the diff lists it first: its title,
    /// who wrote it and when, its ID, and the whole of the rest of it.
    pub(super) fn target_commit_message(
        &self,
        project: &ProjectId,
        flat: bool,
        theme: &Theme,
        cx: &gpui::App,
    ) -> Option<(gpui::Div, Option<gpui::Div>)> {
        let commit = self.target_message_commit(project, cx)?;
        let title = title_text(label(commit)).when(flat, |el| el.text_h2());
        let meta = meta_row(theme)
            .child(byline(
                &commit.author,
                &commit.email,
                commit.agent.as_ref(),
                commit.time,
                theme,
            ))
            .child(self.sha_chip(commit.id, theme));
        let top = v_flex().min_w_0().gap(dp(8.)).child(title).child(meta);
        let shown = target_text(commit);
        let body = (!shown.is_empty()).then(|| message_body(shown, theme));
        Some((top, body))
    }

    /// A target commit's message: its title and who wrote it and when, with a link that shows
    /// the rest of it, when there is any.
    pub(super) fn render_target_message(
        &self,
        commit: &TargetCommit,
        theme: &Theme,
        cx: &Context<Self>,
    ) -> AnyElement {
        // Folded, it's as tall whatever the commit, so picking another moves nothing below:
        // one line of title, and one of who wrote it, which holds the link.
        const LINE: f32 = 20.;
        let shown = target_text(commit);
        let title = label(commit).to_string();
        let open = self.message_open(cx);
        let toggle = (!shown.is_empty()).then(|| {
            let label = match open {
                true => "Hide message",
                false => "Show message",
            };
            button("target-message-more", label)
                .small()
                .style(ButtonStyle::Ghost)
                .on_click(cx.listener(|this, _, _, cx| this.toggle_message(cx)))
        });
        // And the rule along its bottom.
        let height = measured(&self.target_message_height, &self.app, |bounds| {
            f32::from(bounds.size.height) + 1.
        });
        v_flex()
            .relative()
            .flex_none()
            .gap(dp(6.))
            .px(dp(16.))
            .py(dp(12.))
            .border_b_1()
            .border_color(theme.border_subtle)
            .child(
                div()
                    .id("target-message-title")
                    .text_15()
                    .semibold()
                    .when(!open, |el| {
                        el.truncate().tooltip(Tooltip::text(title.clone()))
                    })
                    .child(SharedString::from(title)),
            )
            // As a commit's page header says who wrote it and when, with its ID to copy.
            .child(
                meta_row(theme)
                    .child(byline(
                        &commit.author,
                        &commit.email,
                        commit.agent.as_ref(),
                        commit.time,
                        theme,
                    ))
                    .child(self.sha_chip(commit.id, theme))
                    .children(toggle),
            )
            .when(open && !shown.is_empty(), |el| {
                el.child(
                    div()
                        .id("target-message-body")
                        .text_13()
                        .line_height(dp(LINE))
                        .text_color(theme.muted_foreground)
                        .whitespace_normal()
                        // A long one scrolls rather than push the diff out of the window.
                        .max_h(dp(LINE * 12.))
                        .overflow_y_scroll()
                        .child(SharedString::from(shown)),
                )
            })
            .child(height)
            .into_any_element()
    }

    /// A target commit opened on the project's page, over its tabs and diff, as but-ui-react's
    /// `ViewHeader` led by a back button: a merge by the branch it brought in, else by its
    /// title, with the rest of its message behind a button; then how many commits a merge
    /// brought in, who wrote it and when, and its ID. With `tabbed`, the tabs under it close
    /// it, so it draws no rule of its own.
    pub(super) fn render_opened_target(
        &self,
        project: &ProjectId,
        commit: &TargetCommit,
        tabbed: bool,
        theme: &Theme,
        cx: &Context<Self>,
    ) -> AnyElement {
        // Folded, it's as tall whatever the commit, so picking another moves nothing below.
        const LINE: f32 = 20.;
        let upstream = self.upstream_for(project);
        let merge = self.selected_target_commit(project).map(|c| c.id);
        let merged = upstream.and_then(|u| u.merged_pick);
        // Back where Esc goes, while there's a Shipped to go back to: its arrow on the header's
        // edge, as the button's inset pulls it out.
        let back = (upstream.is_some_and(|u| u.summary.is_some())).then(|| {
            div().h(dp(22.)).ml(dp(-6.)).flex().items_center().child(
                icon_button("target-back", Icon::ArrowLeft)
                    .tooltip_with_key("Back to Shipped", Some("Esc".into()))
                    .on_click(cx.listener(|this, _, _, cx| _ = this.close_opened_target(cx))),
            )
        });
        let menu = merge.map(|merge| {
            let project = project.clone();
            icon_button("target-menu", Icon::Kebab).on_click(cx.listener(
                move |this, event: &gpui::ClickEvent, window, cx| {
                    if !this.is_focused(window, cx) {
                        window.focus(&this.focus, cx);
                    }
                    this.target_commit_menu(&project, merge, merged, event.position(), cx)
                },
            ))
        });
        let (glyph, name) = match merged_branch(commit) {
            Some(branch) => (Icon::Branch, SharedString::from(branch)),
            None => (Icon::Commit, label(commit)),
        };
        let shown = target_text(commit);
        let title = self.message_title(title_text(name).truncate(), &shown, cx);
        // The back arrow leads the title in place of its glyph.
        let title = match back.is_some() {
            true => h_flex().min_w_0().flex_1().items_start().child(title),
            false => page_title(glyph, theme).flex_1().child(title),
        };
        let body = (self.message_open(cx) && !shown.is_empty()).then(|| {
            div()
                .id("target-message-body")
                .text_13()
                .line_height(dp(LINE))
                .text_color(theme.muted_foreground)
                .whitespace_normal()
                // A long one scrolls rather than push the diff out of the window.
                .max_h(dp(LINE * 12.))
                .overflow_y_scroll()
                .child(SharedString::from(shown))
        });
        // A merge counts what it brought in once that's read.
        let brought = (commit.merge)
            .then(|| self.store.read(cx).merged.get(&commit.id)?.as_ref())
            .flatten()
            .map(|(commits, _)| {
                meta_item(Icon::Commit, theme).child(plural(commits.len(), "commit"))
            });
        let meta = meta_row(theme)
            .children(brought)
            .child(byline(
                &commit.author,
                &commit.email,
                commit.agent.as_ref(),
                commit.time,
                theme,
            ))
            .child(self.sha_chip(commit.id, theme));
        // And the rule along its bottom, where it draws one.
        let rule = if tabbed { 0. } else { 1. };
        let height = measured(&self.target_message_height, &self.app, move |bounds| {
            f32::from(bounds.size.height) + rule
        });
        v_flex()
            .relative()
            .flex_none()
            .gap(dp(10.))
            .px(dp(16.))
            .pt(dp(16.))
            .pb(dp(if tabbed { 12. } else { 16. }))
            .when(!tabbed, |el| {
                el.border_b_1().border_color(theme.border_subtle)
            })
            .child(
                h_flex()
                    .items_start()
                    .gap(dp(16.))
                    .child(
                        h_flex()
                            .flex_1()
                            .min_w_0()
                            .items_start()
                            .gap(dp(8.))
                            .children(back)
                            .child(title),
                    )
                    .children(menu),
            )
            .children(body)
            .child(meta)
            .child(height)
            .into_any_element()
    }

    /// Whether the project's page shows what merged lately, in place of a diff.
    pub fn showing_shipped(&self, cx: &gpui::App) -> bool {
        (self.on_tab(ProjectTab::Overview)).is_some_and(|project| {
            self.editing(&project, cx).is_none()
                && (self.upstream_for(&project))
                    .is_some_and(|u| u.selected == Some(Picked::Shipped))
        })
    }

    /// Esc on the project's page with a commit shown: back to what merged
    /// lately, whether it did.
    pub fn close_opened_target(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(project) = self.on_tab(ProjectTab::Overview) else {
            return false;
        };
        let opened = self.editing(&project, cx).is_none()
            && (self.upstream_for(&project)).is_some_and(|u| {
                u.summary.is_some() && !matches!(u.selected, None | Some(Picked::Shipped))
            });
        if opened {
            self.pick_on_page(&project, Picked::Shipped, None, cx);
        }
        opened
    }

    fn upstream_rows(&self, upstream: &Upstream, target: &str, cx: &gpui::App) -> Vec<Row> {
        // The days picked and which is today, while there's a summary to count them in.
        let picked = (upstream.picked_days().zip(upstream.summary.as_ref()))
            .map(|(days, s)| (days, s.first_day + s.daily.len() as i64 - 1));
        // A person picked who's no longer among the summary's matches nothing, rather than
        // letting go of the filter unseen.
        let who = upstream.view.person.as_ref();
        let person = upstream.picked_person();
        // What merged in the area picked, of what the summary has; with no summary to say, the
        // area doesn't filter.
        let area = (upstream.view.area.as_ref()).filter(|_| upstream.summary.is_some());
        let in_area: HashSet<CommitId> = (area.zip(upstream.summary.as_ref()))
            .map(|(area, summary)| {
                (summary.merges.iter())
                    .filter(|l| l.areas.iter().any(|a| a == area))
                    .map(|l| l.id)
                    .collect()
            })
            .unwrap_or_default();
        let query = self.target_filter.read(cx).text().trim().to_lowercase();
        let says = |text: &str| text.to_lowercase().contains(&query);
        // By its words, who it's by, its pull request's title or number, or its ID.
        let found = |commit: &TargetCommit| {
            query.is_empty()
                || says(&commit.title)
                || says(&commit.body)
                || says(&commit.author)
                || (commit.review.as_ref()).is_some_and(|review| {
                    says(&review.title)
                        || query.trim_start_matches('#') == review.number.to_string()
                })
                || commit.id.0.to_string().starts_with(&query)
        };
        let filtered = !query.is_empty();
        let shown = |commit: &TargetCommit| {
            picked.is_none_or(|(d, today)| d.contains(&upstream::day_of(commit.time).min(today)))
                && who.is_none_or(|_| person.is_some_and(|p| p.merged.contains(&commit.id)))
                && area.is_none_or(|_| in_area.contains(&commit.id))
                && found(commit)
        };
        let mut rows = Vec::new();
        // The commits not in the workspace yet under a group of their own, newest first, then
        // each day's under a heading of its own: Today, Yesterday, then its date.
        let mut group: Option<Option<i64>> = None;
        for (ix, commit) in (upstream.commits.iter().enumerate()).filter(|(_, c)| shown(c)) {
            let its_group = (!commit.incoming).then(|| upstream::day_of(commit.time));
            if group != Some(its_group) {
                if group == Some(None) {
                    rows.push(Row::Update);
                }
                let after = group.is_some();
                group = Some(its_group);
                rows.push(match its_group {
                    None => Row::Incoming,
                    Some(_) => Row::Heading(crate::ui::day_label(commit.time), after),
                });
            }
            rows.push(Row::Commit(ix));
            // An open merge lists the commits it brought in under it, till it's shut.
            let open = upstream.view.open_merges.contains(&commit.id)
                || self.page_folds.closing(&PageFold::Merge(commit.id));
            if !(commit.merge && open) {
                continue;
            }
            match (self.store.read(cx).merged.get(&commit.id)).and_then(|m| m.as_ref()) {
                None => rows.push(Row::Note("Loading…")),
                Some((merged, _)) if merged.is_empty() => {
                    rows.push(Row::Note("This clone doesn't have its commits"))
                }
                Some((merged, more)) => {
                    rows.extend((0..merged.len()).map(|m| Row::Merged(ix, m)));
                    if *more {
                        rows.push(Row::Note("Older ones aren't listed"));
                    }
                }
            }
        }
        // With only commits not in the workspace yet listed, Update under them all the same.
        if group == Some(None) {
            rows.push(Row::Update);
        }
        // Read further back only while the picked days may have more, or the activity's
        // days, which all of a person's are on; a filter by words reads that far on its own,
        // and older ones a click at a time, rather than the whole history.
        // Without a summary to say where they start, a filter reads on a click from the first.
        let bounded = who.is_some() || area.is_some() || filtered;
        let first = (picked.and_then(|(days, _)| days.first()).copied())
            .or_else(|| {
                (upstream.summary.as_ref())
                    .filter(|_| bounded)
                    .map(|s| s.first_day)
            })
            .map(upstream::day_start);
        let past = (who.is_some() && person.is_none())
            || first.map_or(bounded, |start| {
                (upstream.commits.last()).is_some_and(|oldest| oldest.time < start)
            });
        if upstream.more && !past {
            rows.push(Row::More);
        } else if rows.is_empty() && picked.is_some() {
            rows.push(Row::Heading(format!("No commits on {target} then"), false));
        } else if rows.is_empty() && (bounded || upstream.view.path.is_some()) {
            rows.push(Row::Heading(format!("No commits on {target} match"), false));
        }
        if upstream.more && past && filtered && picked.is_none() && who.is_none() && area.is_none()
        {
            rows.push(Row::Older);
        }
        if filtered {
            rows.insert(0, Row::ChangedPath);
        }
        rows
    }

    /// What a project whose target an older GitButler stored as a remote branch asks, `choice`:
    /// which of the local branches tracking it, a row each, none named as the remote's branch,
    /// as the engine picks that one by itself. With none tracking it, the row is the one named as
    /// it, which picking makes track it. Choose another… offers every local branch. The branches
    /// not picked stay as they are.
    pub(super) fn target_chooser(
        &self,
        project: &ProjectId,
        choice: &backend::TargetChoice,
        theme: &Theme,
        cx: &Context<Self>,
    ) -> AnyElement {
        let pick = |name: &backend::FullName| {
            let (project, full) = (project.clone(), name.clone());
            cx.listener(
                move |this: &mut Self, _: &gpui::ClickEvent, window: &mut gpui::Window, cx| {
                    let (project, full) = (project.clone(), full.clone());
                    this.app.update_later(window, cx, move |app, _, cx| {
                        app.set_target(project, full, cx)
                    });
                },
            )
        };
        let remote = choice.remote.shorten();
        // Each row picks the branch it names, but the one to track the remote branch picks the
        // remote branch, which makes it track it.
        let picks: Vec<(&backend::FullName, &backend::FullName)> = match &choice.to_track {
            Some((local, _)) => vec![(local, &choice.remote)],
            None => choice.branches.iter().map(|name| (name, name)).collect(),
        };
        let asked = "Which branch is the target?";
        let untracked = format!("GitButler now targets a local branch, and none tracks {remote}.");
        let said = match &choice.to_track {
            Some((local, new)) => {
                let does = if *new {
                    "creates it to track"
                } else {
                    "has it track"
                };
                let local = backend::short_ref(local);
                format!(
                    "{untracked} Picking {local} {does} {remote}, so updates keep coming from there."
                )
            }
            None if choice.branches.is_empty() => {
                format!("{untracked} Pick the one your branches build on.")
            }
            None => {
                format!("Several branches track {remote}. Pick the one your branches build on.")
            }
        };
        let another = {
            let project = project.clone();
            let label = if picks.is_empty() {
                "Choose a branch…"
            } else {
                "Choose another…"
            };
            button("target-another", label)
                .style(ButtonStyle::Ghost)
                .on_click(cx.listener(move |this, _, window, cx| {
                    let project = project.clone();
                    this.app.update_later(window, cx, move |app, window, cx| {
                        app.pick_target(project, window, cx)
                    });
                }))
        };
        let has_rows = !picks.is_empty();
        let rows = (picks.into_iter().enumerate()).map(|(ix, (name, picked))| {
            list_row(("target-choice", ix), false, theme)
                .cursor_pointer()
                .child(small_icon(Icon::Branch).text_color(theme.subtle_foreground))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .child(backend::short_ref(name).into_owned()),
                )
                .on_click(pick(picked))
        });
        let answers = v_flex()
            .items_center()
            .gap(dp(8.))
            .when(has_rows, |answers| {
                answers.child(
                    v_flex()
                        .w(dp(260.))
                        .py(dp(4.))
                        .rounded(dp(theme.shape.popup))
                        .border_1()
                        .border_color(theme.border_subtle)
                        .text_left()
                        .children(rows),
                )
            })
            .child(another);
        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .px(dp(32.))
            .pb(dp(60.))
            .child(
                v_flex()
                    .max_w(dp(380.))
                    .items_center()
                    .gap(dp(16.))
                    .text_center()
                    .child(
                        v_flex()
                            .items_center()
                            .gap(dp(6.))
                            .child(div().text_14().semibold().child(asked))
                            .child(muted(said, theme)),
                    )
                    .child(answers),
            )
            .into_any_element()
    }

    /// `title` and `detail` over a button that picks `project`'s target branch.
    fn pick_target_state(
        &self,
        project: &ProjectId,
        title: String,
        detail: impl Into<SharedString>,
        theme: &Theme,
        cx: &Context<Self>,
    ) -> AnyElement {
        let project = project.clone();
        v_flex()
            .flex_1()
            .items_center()
            .justify_center()
            .gap(dp(4.))
            .px(dp(16.))
            .text_center()
            .child(div().text_14().semibold().child(title))
            .child(muted(detail.into(), theme).mb(dp(8.)))
            .child(
                crate::ui::button("pick-target", "Choose a target branch…").on_click(cx.listener(
                    move |this, _, window, cx| {
                        let project = project.clone();
                        this.app.update_later(window, cx, move |app, window, cx| {
                            app.pick_target(project, window, cx)
                        });
                    },
                )),
            )
            .into_any_element()
    }

    /// Pick the activity's days as `gesture` does, which filters the history to them.
    fn day_gesture(&mut self, project: &ProjectId, gesture: SlotGesture, cx: &mut Context<Self>) {
        if let Some(upstream) = self.upstream.get_mut(project)
            && upstream.view.days.apply(gesture)
        {
            self.show_newest_kept(cx);
            cx.notify();
        }
    }

    fn clear_days(&mut self, project: &ProjectId, cx: &mut Context<Self>) {
        if let Some(upstream) = self.upstream.get_mut(project) {
            upstream.view.days = SlotPick::default();
        }
        cx.notify();
    }

    /// Filter the history to what merged `email`'s commits, or not at all.
    fn filter_merged(
        &mut self,
        project: &ProjectId,
        email: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if let Some(upstream) = self.upstream.get_mut(project) {
            upstream.view.person = email;
        }
        self.show_newest_kept(cx);
        cx.notify();
    }

    /// Filter the history to what merged in `area`, or let go of the area.
    fn filter_area(&mut self, project: &ProjectId, area: Option<String>, cx: &mut Context<Self>) {
        if let Some(upstream) = self.upstream.get_mut(project) {
            upstream.view.area = area;
        }
        self.show_newest_kept(cx);
        cx.notify();
    }

    /// Back to the top of the history, its newest commit kept, as a filter changes.
    pub(super) fn show_newest_kept(&mut self, _cx: &mut Context<Self>) {
        self.forget_side_top();
        self.upstream_scroll.scroll_to(Default::default());
    }

    /// Whose commits merged into the target, the most merges first, counted on the days
    /// picked or all the activity's, and only those that changed the area picked; the one picked
    /// stays, however few they have then. Each is their email, name and how many merges, as a
    /// merge commit bringing in several of someone's commits counts once.
    fn people_counts(upstream: &Upstream) -> Vec<(String, String, usize)> {
        let Some(summary) = upstream.summary.as_ref() else {
            return Vec::new();
        };
        let (days, who) = (upstream.picked_days(), upstream.view.person.as_ref());
        // What merged in the area picked on those days, while one is.
        let in_area: Option<HashSet<CommitId>> = (upstream.view.area.as_ref()).map(|area| {
            (summary.merges.iter())
                .filter(|l| l.areas.contains(area) && days.is_none_or(|d| d.contains(&l.day)))
                .map(|l| l.id)
                .collect()
        });
        let on_days = |person: &Person| -> usize {
            if let Some(in_area) = &in_area {
                return person.merged.intersection(in_area).count();
            }
            (person.daily.iter().enumerate())
                .filter(|(ix, _)| {
                    days.is_none_or(|d| d.contains(&(summary.first_day + *ix as i64)))
                })
                .map(|(_, n)| *n as usize)
                .sum()
        };
        let mut people: Vec<_> = (summary.people.iter())
            .map(|person| (person, on_days(person)))
            .filter(|(person, n)| *n > 0 || who == Some(&person.email))
            .map(|(p, n)| (p.email.clone(), p.name.clone(), n))
            .collect();
        people.sort_by_key(|(.., n)| std::cmp::Reverse(*n));
        people
    }

    /// The history's field, and under it a tag for each filter picked elsewhere: the days off
    /// the activity, the person and the area off the overview, and the path whose commits it
    /// lists. Each tag's cross lets go of its filter; with two or more, the bin lets go of all.
    fn history_filters(
        &self,
        project: &ProjectId,
        upstream: &Upstream,
        window: &gpui::Window,
        cx: &Context<Self>,
    ) -> gpui::Div {
        let theme = Theme::get(cx);
        let input = &self.target_filter;
        let focused = gpui::Focusable::focus_handle(input, cx).is_focused(window);
        let field = field_leading(input, Icon::Search, focused, theme.sizes.control, theme);
        let let_go = |id: &'static str,
                      label: String,
                      clear: fn(&mut Self, &ProjectId, &mut Context<Self>)| {
            let project = project.clone();
            tag(id, label).on_remove(cx.listener(move |this, _, _, cx| clear(this, &project, cx)))
        };
        let days = days_said(&upstream.view.days.slots).map(|days| {
            let_go("filter-days", days, |this, project, cx| {
                this.clear_days(project, cx)
            })
            .icon(Icon::Calendar)
        });
        let person = upstream.picked_person().map(|person| {
            let_go("filter-person", person.name.clone(), |this, project, cx| {
                this.filter_merged(project, None, cx)
            })
            .lead(author_avatar(&person.name, &person.email, 16., theme))
        });
        let area = upstream.view.area.clone().map(|area| {
            let_go("filter-area", area, |this, project, cx| {
                this.filter_area(project, None, cx)
            })
            .icon(Icon::Folder)
        });
        let path = upstream.view.path.as_ref().map(|path| {
            let path = match path {
                PathQuery::Whole(path) => {
                    bstr::ByteSlice::to_str_lossy(path.as_slice()).into_owned()
                }
                PathQuery::Letters(letters) => letters.clone(),
            };
            let_go("filter-path", path, |this, project, cx| {
                this.filter_path(project, None, cx)
            })
            .icon(Icon::FileDiff)
        });
        let tags: Vec<AnyElement> = [days, person, area, path]
            .into_iter()
            .flatten()
            .map(|tag| tag.build(theme).into_any_element())
            .collect();
        let clear_all = (tags.len() > 1).then(|| {
            let project = project.clone();
            cx.listener(move |this, _, _, cx| this.clear_filters(&project, cx))
        });
        side_filters().child(filter_input(
            "history-filters",
            field,
            None,
            tags,
            &self.filter_tags_scroll,
            clear_all,
            // The history's ground, which the list under it sits on too.
            theme.background,
        ))
    }

    /// Let go of every filter picked off the overview and the path, keeping the words typed.
    fn clear_filters(&mut self, project: &ProjectId, cx: &mut Context<Self>) {
        let mut had_path = false;
        if let Some(upstream) = self.upstream.get_mut(project) {
            upstream.view.days = SlotPick::default();
            upstream.view.person = None;
            upstream.view.area = None;
            had_path = upstream.view.path.is_some();
        }
        // Only a path filter reads the history again, and its letting go shows the overview.
        if had_path {
            self.filter_path(project, None, cx);
        }
        self.show_newest_kept(cx);
        cx.notify();
    }

    /// Show all of a Shipped list, or only its first few again.
    fn toggle_list(
        &mut self,
        project: &ProjectId,
        list: shipped::ShippedList,
        cx: &mut Context<Self>,
    ) {
        if let Some(upstream) = self.upstream.get_mut(project)
            && !upstream.view.open_lists.remove(&list)
        {
            upstream.view.open_lists.insert(list);
        }
        cx.notify();
    }

    /// The page's crumbs after the project's: the target and the commit of it selected.
    pub(super) fn upstream_crumbs(
        &self,
        project: &ProjectId,
        crumbs: &mut Vec<Crumb>,
        cx: &Context<Self>,
    ) {
        let Some(upstream) = self.upstream_for(project) else {
            return;
        };
        // Over what merged lately, the target names the page, last.
        let target = (self.store.read(cx).workspace(project)).and_then(|ws| ws.target_name());
        if upstream.selected == Some(Picked::Shipped) {
            return crumbs.push((target.unwrap_or("Target".into()).into_owned().into(), None));
        }
        let Some(picked) = (self.selected_target_commit(project)).map(|c| c.id.short()) else {
            return;
        };
        // The target goes back to how the page opens, as the project's crumb does.
        let page = Selection::Project(project.clone()).into();
        crumbs.push((
            target.unwrap_or("Target".into()).into_owned().into(),
            Some(page),
        ));
        let merged = self.merged_commit(project, cx);
        // A merge's commit shown in its place goes back to the merge.
        let merge = match upstream.selected {
            Some(Picked::Commit(id)) if merged.is_some() => Some(CrumbTo::Merge(id)),
            _ => None,
        };
        crumbs.push((picked.into(), merge));
        if let Some(commit) = merged {
            crumbs.push((commit.id.short().into(), None));
        }
    }

    /// Coming back to the project's page, which shows what was picked on it last: a read cut
    /// short as it was left isn't still going.
    pub(super) fn resume_project_page(&mut self, project: &ProjectId, cx: &Context<Self>) {
        let Some(upstream) = self.upstream.get_mut(project) else {
            return;
        };
        upstream.paging.set(Paging::Idle);
        upstream.pending = None;
        // An Update since then may have brought in what the list has as new. Reading the list
        // again can take a while, as it waits for a worktree being deleted.
        let target = (self.store.read(cx).workspace(project)).and_then(|ws| ws.target.as_ref());
        if target.is_some_and(|target| target.behind == 0) {
            for commit in &mut upstream.commits {
                commit.incoming = false;
            }
        }
    }

    /// Back to what the page opens on, as when it's picked again.
    pub(super) fn pick_opening(&mut self, project: &ProjectId, cx: &mut Context<Self>) {
        let Some(upstream) = self.upstream_for(project) else {
            return;
        };
        if let Some(picked) = opening(upstream.summary.as_ref(), &upstream.commits) {
            self.pick_on_page(project, picked, None, cx)
        }
    }

    /// Pick commit `id` on the project page shown, as the crumb of a merge does over a commit
    /// of it.
    pub(super) fn pick_target_commit(&mut self, id: CommitId, cx: &mut Context<Self>) {
        if let Some(project) = self.selected_project() {
            self.pick_on_page(&project, Picked::Commit(id), None, cx)
        }
    }

    /// Open the commit on `project`'s history that merged a branch: the one that merged its
    /// pull request `pull`, else its commit `id` itself, as when it merged as it was. Says
    /// whether the history lists either.
    pub(super) fn open_merge(
        &mut self,
        project: &ProjectId,
        pull: Option<u64>,
        id: CommitId,
        cx: &mut Context<Self>,
    ) -> bool {
        let commits = self.upstream_for(project).map_or(&[][..], |u| &u.commits);
        let merged = (commits.iter())
            .find(|c| c.id == id || (c.review.as_ref()).is_some_and(|r| Some(r.number) == pull))
            .map(|c| c.id);
        if let Some(merged) = merged {
            self.pick_merged(project, merged, cx);
        }
        merged.is_some()
    }

    /// Read the next page of `project`'s history, while its oldest read is no older than
    /// `since`. Says whether it does.
    pub(super) fn read_back_to(
        &mut self,
        project: &ProjectId,
        since: i64,
        cx: &mut Context<Self>,
    ) -> bool {
        let older = (self.upstream_for(project))
            .is_some_and(|u| u.more && u.commits.last().is_some_and(|c| c.time >= since));
        if older {
            self.load_upstream(project, true, false, cx);
        }
        older
    }

    /// Open commit `id` of what merged lately, reading older pages of the history until
    /// it's listed.
    fn pick_merged(&mut self, project: &ProjectId, id: CommitId, cx: &mut Context<Self>) {
        let Some(upstream) = self.upstream.get_mut(project) else {
            return;
        };
        if upstream.commits.iter().any(|c| c.id == id) {
            self.pick_on_page(project, Picked::Commit(id), None, cx);
            return self.scroll_to_picked(project, cx);
        }
        if !upstream.more {
            return;
        }
        upstream.pending = Some(id);
        self.load_upstream(project, true, false, cx);
    }

    /// Bring the commit picked into view in the history, as it was picked from elsewhere.
    fn scroll_to_picked(&mut self, project: &ProjectId, cx: &mut Context<Self>) {
        self.forget_side_top();
        let Some(upstream) = self.upstream_for(project) else {
            return;
        };
        let Some(Picked::Commit(id)) = upstream.selected else {
            return;
        };
        let picked = |ix: &usize| upstream.commits.get(*ix).is_some_and(|c| c.id == id);
        let rows = self.upstream_rows(upstream, "", cx);
        let row = (rows.iter()).position(|row| matches!(row, Row::Commit(ix) if picked(ix)));
        if let Some(row) = row {
            let theme = Theme::get(cx);
            reveal_side_row(&self.upstream_scroll, rows.len(), row, true, theme);
        }
    }

    /// Pick `picked` on `project`'s page, and with `merged` a commit of that merge to show in
    /// its place.
    fn pick_on_page(
        &mut self,
        project: &ProjectId,
        picked: Picked,
        merged: Option<CommitId>,
        cx: &mut Context<Self>,
    ) {
        // A commit picked again, as by a second click, is shown already, and doesn't change.
        let again = |u: &Upstream| u.selected == Some(picked) && u.merged_pick == merged;
        if matches!(picked, Picked::Commit(_)) && self.upstream.get(project).is_some_and(again) {
            return;
        }
        if let Some(upstream) = self.upstream.get_mut(project) {
            upstream.selected = Some(picked);
            upstream.merged_pick = merged;
            // Picked now, a commit still waited for no longer is.
            upstream.pending = None;
        }
        self.open_at_path_filtered(project);
        self.close_message();
        self.load_selected_merge(project, cx);
        self.show_picked(cx);
    }

    /// Select the target's commit `merge`, or the one of its commits `merged`, and offer what
    /// applies to it there: its merged commits shown or hidden, its pull request opened and
    /// its ID copied, as for a branch's. Only one the workspace doesn't have yet is
    /// cherry-picked into a branch, as the others are already under every branch, and not a
    /// merge. The others can be reverted, a merge with all it brought in.
    fn target_commit_menu(
        &mut self,
        project: &ProjectId,
        merge: CommitId,
        merged: Option<CommitId>,
        at: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        self.pick_on_page(project, Picked::Commit(merge), merged, cx);
        let project = project.clone();
        let items = move |this: &mut Self, cx: &mut Context<Self>| {
            this.target_commit_items(&project, merge, merged, cx)
        };
        self.open_menu(at, items, cx);
    }

    /// The target commit picked, a merge's commit when one of those is: the merge, and the
    /// commit of it.
    fn picked_target_commit(&self, project: &ProjectId) -> Option<(&TargetCommit, CommitId)> {
        let upstream = self.upstream_for(project)?;
        let commit = self.selected_target_commit(project)?;
        Some((commit, upstream.merged_pick.unwrap_or(commit.id)))
    }

    /// The pull request of the target's merge picked, not one of its commits.
    pub(super) fn target_pull_request(&self, project: &ProjectId) -> Option<String> {
        let (commit, id) = self.picked_target_commit(project)?;
        (id == commit.id).then(|| commit.review.as_ref()?.url.clone())?
    }

    /// Register what's done to the target's commit picked on the project's page, from the
    /// list or its header: copying its ID, copying one coming in into the workspace, and
    /// reverting one the workspace has.
    pub(super) fn upstream_page_actions(
        &self,
        el: gpui::Stateful<gpui::Div>,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let Some(project) = self.on_tab(ProjectTab::Overview) else {
            return el;
        };
        let Some((commit, id)) = self.picked_target_commit(&project) else {
            return el;
        };
        let incoming = id == commit.id && commit.incoming && !commit.merge;
        let landed = !commit.incoming;
        let title: SharedString = commit.title.clone().into();
        let reverted = project.clone();
        let el = clipboard::copy_on::<CopyCommitId>(el, &self.store, id.0.to_string());
        el.when(landed, |el| {
            el.on_action(cx.listener(move |this, _: &Revert, _, cx| {
                (this.store).update(cx, |store, cx| store.revert(&reverted, id, cx))
            }))
        })
        .when(incoming, |el| {
            el.on_action(cx.listener(move |this, _: &CherryPick, window, cx| {
                let (project, copies) = (project.clone(), [(id, title.clone())].into());
                this.app.update_later(window, cx, move |app, window, cx| {
                    app.cherry_pick(project, Moving::Copies(copies), window, cx)
                })
            }))
        })
    }

    /// What right-clicking the target's commit picked offers, and where its row is while it
    /// shows.
    pub(super) fn target_page_menu(
        &self,
        project: &ProjectId,
        cx: &Context<Self>,
    ) -> Option<(Vec<MenuItem>, Option<Bounds<Pixels>>)> {
        let upstream = self.upstream_for(project)?;
        let merge = self.selected_target_commit(project)?.id;
        let merged = upstream.merged_pick;
        let items = self.target_commit_items(project, merge, merged, cx);
        let is_merge = |ix: usize| upstream.commits.get(ix).is_some_and(|c| c.id == merge);
        let is_merged = |m: usize| {
            let of = self.store.read(cx).merged.get(&merge)?.as_ref()?;
            Some(of.0.get(m)?.id)
        };
        let row = (self.upstream_rows(upstream, "", cx).iter()).position(|row| match *row {
            Row::Commit(ix) => merged.is_none() && is_merge(ix),
            Row::Merged(ix, m) => merged.is_some() && is_merge(ix) && is_merged(m) == merged,
            _ => false,
        });
        Some((
            items,
            row.and_then(|row| shown_row(&self.upstream_scroll, row)),
        ))
    }

    /// What [`Self::target_page_menu`]'s items act on.
    pub(super) fn selected_target_name(&self, project: &ProjectId) -> Option<SharedString> {
        let commit = self.selected_target_commit(project)?;
        match self.upstream_for(project)?.merged_pick {
            Some(merged) => Some(merged.short().into()),
            None => Some(label(commit)),
        }
    }

    /// What right-clicking the target's commit `merge`, or `merged` among its commits, offers.
    fn target_commit_items(
        &self,
        project: &ProjectId,
        merge: CommitId,
        merged: Option<CommitId>,
        cx: &Context<Self>,
    ) -> Vec<MenuItem> {
        let Some(upstream) = self.upstream_for(project) else {
            return Vec::new();
        };
        let Some(commit) = upstream.commits.iter().find(|c| c.id == merge) else {
            return Vec::new();
        };
        let mut items = Vec::new();
        if merged.is_none() {
            let shown = project.clone();
            if commit.merge {
                let label = match upstream.view.open_merges.contains(&merge) {
                    true => "Hide commits",
                    false => "Show commits",
                };
                // This page's, which needn't be the home tile's.
                let this = cx.entity();
                items.push(MenuItem::new(label, move |_, _, cx| {
                    this.update(cx, |detail, cx| detail.toggle_merge(&shown, merge, cx))
                }));
            }
        }
        items.extend([
            MenuItem::command(&CherryPick, cx),
            MenuItem::command(&Revert, cx),
            MenuItem::command(&OpenPullRequest, cx),
            MenuItem::command(&CopyPullRequestLink, cx),
            MenuItem::command(&CopyCommitId, cx).separated(),
        ]);
        items
    }

    /// ⇧→ in the list: open the picked merge, or step into its commits when it's open, as
    /// on the Branches page. ⇧← folds it, or steps from one of its commits back up to it.
    fn fold_upstream(&mut self, open: bool, cx: &mut Context<Self>) {
        let Some(project) = self.selected_project() else {
            return;
        };
        let Some(upstream) = self.upstream_for(&project) else {
            return;
        };
        let Some(Picked::Commit(id)) = upstream.selected else {
            return;
        };
        let merge = (upstream.commits.iter()).any(|commit| commit.id == id && commit.merge);
        match (
            open,
            upstream.merged_pick.is_some(),
            upstream.view.open_merges.contains(&id),
        ) {
            (true, false, false) if merge => self.toggle_merge(&project, id, cx),
            (true, false, true) => {
                self.step_upstream(1, cx);
            }
            (false, true, _) => self.pick_on_page(&project, Picked::Commit(id), None, cx),
            (false, false, true) => self.toggle_merge(&project, id, cx),
            _ => {}
        }
    }

    /// Return in the TUI's keymap: fold or unfold the picked merge's commits. One of them
    /// stays as it is.
    fn toggle_upstream_fold(&mut self, cx: &mut Context<Self>) {
        let Some(project) = self.selected_project() else {
            return;
        };
        let Some(upstream) = self.upstream_for(&project) else {
            return;
        };
        let Some(Picked::Commit(id)) = upstream.selected else {
            return;
        };
        let merge = (upstream.commits.iter()).any(|commit| commit.id == id && commit.merge);
        if upstream.merged_pick.is_none() && (merge || upstream.view.open_merges.contains(&id)) {
            self.toggle_merge(&project, id, cx)
        }
    }

    /// Select the target commit `delta` rows from the selected one, keeping it in view. Says
    /// whether there was one.
    pub(super) fn step_upstream(&mut self, delta: isize, cx: &mut Context<Self>) -> bool {
        let Some(project) = self.selected_project() else {
            return false;
        };
        let Some(upstream) = self.upstream_for(&project) else {
            return false;
        };
        let merged = |ix: usize, m: usize| {
            let merge = upstream.commits.get(ix)?.id;
            let merged = self.store.read(cx).merged.get(&merge)?.as_ref()?;
            Some((Picked::Commit(merge), Some(merged.0.get(m)?.id)))
        };
        // A merge's commit by the merge and it.
        let rows = self.upstream_rows(upstream, "", cx);
        let picks: Vec<_> = (rows.iter().enumerate())
            .filter_map(|(row, r)| match r {
                Row::Commit(ix) => {
                    Some((row, (Picked::Commit(upstream.commits.get(*ix)?.id), None)))
                }
                Row::Merged(ix, m) => Some((row, merged(*ix, *m)?)),
                _ => None,
            })
            .collect();
        // From what merged lately, which sits over the list, only down.
        if upstream.selected == Some(Picked::Shipped) && delta < 0 {
            return false;
        }
        let current = (upstream.selected, upstream.merged_pick);
        let at = (picks.iter()).position(|(_, (picked, pick))| (Some(*picked), *pick) == current);
        let Some(&(row, (picked, pick))) = step_from(&picks, at, delta) else {
            return false;
        };
        let count = rows.len();
        self.pick_on_page(&project, picked, pick, cx);
        reveal_side_row(&self.upstream_scroll, count, row, false, Theme::get(cx));
        true
    }

    /// How busy the target has been: a bar for each day, the last week's stronger, counting
    /// only what merged the person picked's commits and changed the area picked, as the history
    /// lists them. Clicking a day, shift-clicking another or dragging across them filters the
    /// history to them.
    fn render_activity(
        &self,
        project: &ProjectId,
        upstream: &Upstream,
        theme: &Theme,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let summary = upstream.summary.as_ref()?;
        // A person picked who's no longer among those who merged anything keeps nothing.
        let (who, area) = (upstream.view.person.as_ref(), upstream.view.area.as_ref());
        let theirs = upstream.picked_person().map(|p| &p.merged);
        let mut daily = vec![0; summary.daily.len()];
        for merge in (summary.merges.iter())
            .filter(|l| who.is_none() || theirs.is_some_and(|theirs| theirs.contains(&l.id)))
            .filter(|l| area.is_none_or(|area| l.areas.contains(area)))
        {
            let at = usize::try_from(merge.day - summary.first_day).ok();
            if let Some(n) = at.and_then(|at| daily.get_mut(at)) {
                *n += 1;
            }
        }
        let (project, cleared) = (project.clone(), project.clone());
        Some(activity_strip(
            &daily,
            summary.first_day,
            &upstream.view.days.slots,
            theme,
            cx,
            move |this, gesture, cx| this.day_gesture(&project, gesture, cx),
            move |this, cx| this.clear_days(&cleared, cx),
        ))
    }

    /// The header across a project's pages, `page` the one shown: its icon, which opens the
    /// picker, and its name, over where it is and when it last fetched, and under them the
    /// tabs to its other pages.
    pub(super) fn render_project_header(
        &self,
        page: &Selection,
        theme: &Theme,
        window: &Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        let project = page.project();
        let store = self.store.read(cx);
        let Some(entry) = store.project(project) else {
            return div().into_any_element();
        };
        let mark = ProjectIcon::parse(store.project_icon(project)).wear(
            store.path(project).as_deref(),
            16.,
            theme.foreground,
            theme,
        );
        let fetch = self.upstream_for(project).map(|u| u.fetch.clone());
        let picked = project.clone();
        // As wide as the other pages' icons, so the titles line up.
        let trigger = div()
            .id("project-icon")
            .flex_none()
            .w(dp(16.))
            .h(dp(22.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(dp(theme.shape.control))
            .hover(|el| el.bg(theme.hover))
            .text_16()
            .child(mark)
            // No tooltip: it would sit over the picker's search field.
            .on_click(
                cx.listener(move |this, event: &gpui::ClickEvent, window, cx| {
                    // Just under the button, which the click is half its height above.
                    let at =
                        event.position() + gpui::point(Pixels::ZERO, Theme::get(cx).scaled(14.));
                    let project = picked.clone();
                    this.app.update_later(window, cx, move |app, window, cx| {
                        app.open_icon_picker(project, at, window, cx)
                    });
                }),
            );
        let meta = meta_row(theme)
            .child(meta_path(crate::ui::short_path(&entry.project.path), theme))
            .when(!entry.gone, |el| {
                let said = match &fetch {
                    Some(None) => "No remote to fetch from".into(),
                    Some(Some((Some(at), _))) => format!("Fetched {}", crate::ui::ago(*at)),
                    _ => "Not fetched yet".into(),
                };
                let busy = store.fetching(project) && !matches!(fetch, Some(None));
                // Fetching says so over what it said, which keeps its room, so nothing beside
                // it moves; it's shorter than any of them.
                let item = meta_item(Icon::Refresh, theme).flex_none().child(
                    div()
                        .relative()
                        .child(div().when(busy, |el| el.invisible()).child(said))
                        .when(busy, |el| {
                            el.child(
                                div()
                                    .absolute()
                                    .top_0()
                                    .left_0()
                                    .whitespace_nowrap()
                                    .child("Fetching…"),
                            )
                        }),
                );
                // When it last fetched, which fetches again on a click, as ⌘R does.
                el.child(match fetch {
                    Some(None) => item.into_any_element(),
                    _ => {
                        let hover = theme.foreground;
                        div()
                            .id("fetch-now")
                            .flex_none()
                            .hover(move |el| el.text_color(hover))
                            .tooltip(Tooltip::keyed(
                                "Fetch, and check pull requests and CI again",
                                shortcut(&crate::app::Fetch, cx),
                            ))
                            .on_click(|_, window, cx| {
                                window.dispatch_action(Box::new(crate::app::Fetch), cx)
                            })
                            .child(item)
                            .into_any_element()
                    }
                })
            });
        // What's going on in it, in counts, after where it is on the same line, which gives
        // way first.
        let workspace = entry.workspace.as_ref();
        let applied = workspace.map_or(0, |ws| ws.branches_in(&Checkout::Main).count());
        let worktrees = workspace.map_or(0, |ws| ws.worktrees.len());
        let meta = meta
            .child(
                meta_item(Icon::Branch, theme)
                    .flex_none()
                    .child(format!("{applied} applied")),
            )
            .when(worktrees > 0, |el| {
                el.child(
                    meta_item(Icon::Folder, theme)
                        .flex_none()
                        .child(plural(worktrees, "linked worktree")),
                )
            })
            .children(self.mesh_meta(project, theme, cx))
            .children(workspace.and_then(|ws| {
                let target = ws.target.as_ref()?;
                let remote = target.untracked.as_ref()?;
                Some(
                    meta_item(Icon::Warning, theme)
                        .flex_none()
                        .id("untracked-target")
                        .text_color(theme.warning_text)
                        .child(format!("{} doesn't track {remote}", target.name))
                        .tooltip(Tooltip::text(format!(
                            "What's pushed to {remote} doesn't show here, nor can branches be \
                             pushed. Track it with `git branch -u {remote} {}`",
                            target.name
                        ))),
                )
            }));
        let title = h_flex()
            .items_start()
            .gap(dp(8.))
            .child(trigger)
            .child(title_text(entry.project.name.clone()));
        let tabs = self.project_tabs(page, theme, window, cx);
        self.project_page_header(title, meta, project, tabs, theme, cx)
    }

    pub(crate) fn project_tabs_focused(&self, window: &Window) -> bool {
        self.project_tabs_focus.is_focused(window)
    }

    /// The tabs to a project's pages, `page` the one selected; Branches says how many are in
    /// progress without being applied. They take the keys as the panes do.
    fn project_tabs(
        &self,
        page: &Selection,
        theme: &Theme,
        window: &Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        let project = page.project();
        let unapplied = self.unapplied(project).filter(|n| *n > 0);
        let solid = has_keys(&self.project_tabs_focus, window, cx);
        let row = ProjectTab::ALL.map(|to| {
            let (id, glyph, label) = match to {
                ProjectTab::Overview => ("tab-overview", Icon::ChartBar, "Overview"),
                ProjectTab::Branches => ("tab-branches", Icon::Branch, "Branches"),
                ProjectTab::History => ("tab-history", Icon::History, "Operations history"),
                ProjectTab::Graph => ("tab-graph", Icon::Fork, "Graph"),
            };
            let count = unapplied.filter(|_| to == ProjectTab::Branches);
            let label = (Tab::new(label).icon(glyph)).when_some(count, Tab::count);
            let selected = self.project_tab() == to;
            let el = tab(id, label, selected, theme)
                .when(to == ProjectTab::Branches, |el| {
                    el.tooltip(Tooltip::text(
                        "Branches that aren't applied. The count is those in progress: \
                         with commits of their own, and no merged or closed pull request",
                    ))
                })
                // Clicking what's open only gives the tabs the keys, as any press on them.
                .when(!selected, |el| {
                    el.on_click(
                        cx.listener(move |this, _, window, cx| this.show_tab(to, window, cx)),
                    )
                });
            (el, selected)
        });
        tabs(tabs_id("project-tabs", project), solid, row)
            .track_focus(&self.project_tabs_focus)
            .map(|el| self.tab_keys(el, cx))
            .into_any_element()
    }

    pub(super) fn render_upstream_side(
        &self,
        project: &ProjectId,
        theme: &Theme,
        window: &gpui::Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        let store = self.store.read(cx);
        let Some(entry) = store.project(project) else {
            return not_found("Project not found", theme, cx);
        };
        let target = entry
            .workspace
            .as_ref()
            .and_then(|ws| ws.target.as_ref())
            .map(|t| t.name.clone());
        let upstream = self.upstream_for(project);
        let missing = entry.gone;
        let fetch_error = upstream.and_then(|u| u.fetch.as_ref()?.1.clone());
        let fetched = upstream.and_then(|u| u.fetch.as_ref()?.0);
        let fetching = store.fetching(project);
        // Said in or outside the workspace, as the uncommitted changes say it.
        let unfinished = (entry.workspace.as_ref())
            .and_then(|ws| ws.git_operation)
            .map(|op| unfinished_banner(op, theme));
        // A box of what needs doing, with the button that does it.
        let callout = |ground: gpui::Hsla| {
            v_flex()
                .items_start()
                .mt(dp(4.))
                .gap(dp(8.))
                .p(dp(8.))
                .rounded(dp(theme.shape.card))
                .bg(ground)
        };
        // Where it is and when it fetched head its page; here, what needs doing, if anything.
        let needs_doing: Vec<AnyElement> = [
            // As a conflict is, a condition with its fix rather than an alarm: what Git said
            // shows on hover, the column being narrow.
            fetch_error.map(|err| {
                let last = fetched.map(|at| format!(" It last fetched {}.", crate::ui::ago(at)));
                let again = super::resolve::banner_action("fetch-again", "Try again")
                    .busy(fetching.then_some("Fetching"))
                    .dispatch(&crate::app::Fetch);
                super::resolve::warn_banner(
                    "Couldn't fetch",
                    format!("{}{}", git_said(&err), last.unwrap_or_default()),
                    Some(again.into_any_element()),
                    theme,
                )
                .into_any_element()
            }),
            upstream.and_then(|u| u.unconnected_forge).map(|forge| {
                callout(theme.hover)
                    .child(div().text_color(theme.foreground).child(format!(
                        "Connect {} to see pull requests and CI here.",
                        forge.name()
                    )))
                    .child(
                        crate::ui::button("connect-forge", "Connect…")
                            .small()
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.app.update_later(window, cx, move |app, window, cx| {
                                    app.open_accounts(window, cx)
                                });
                            })),
                    )
                    .into_any_element()
            }),
            missing.then(|| {
                let (relocate, remove) = (project.clone(), project.clone());
                callout(theme.surface(Hue::Danger))
                    .child(
                        div()
                            .text_color(theme.danger_soft_foreground)
                            .children(entry.error.clone()),
                    )
                    .child(
                        h_flex()
                            .gap(dp(6.))
                            .child(
                                crate::ui::button("relocate", "Relocate folder")
                                    .small()
                                    .icon(Icon::Folder)
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        let project = relocate.clone();
                                        this.app.update_later(window, cx, move |app, _, cx| {
                                            app.locate_project(project, cx)
                                        });
                                    })),
                            )
                            .child(crate::ui::button("forget", "Remove").small().on_click(
                                cx.listener(move |this, _, _, cx| {
                                    let project = remove.clone();
                                    this.store
                                        .update(cx, |store, cx| store.remove_project(&project, cx));
                                }),
                            )),
                    )
                    .into_any_element()
            }),
            entry.commits_above.map(|above| {
                let project = project.clone();
                callout(theme.surface(Hue::Danger))
                    .child(
                        div()
                            .text_color(theme.danger_soft_foreground)
                            .children(entry.error.clone()),
                    )
                    .child(
                        crate::ui::button("uncommit-above", "Uncommit, keep the changes")
                            .small()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let project = project.clone();
                                this.store.update(cx, |store, cx| {
                                    store.apply(
                                        &project,
                                        "Uncommit",
                                        Default::default(),
                                        backend::history::UncommitAboveWorkspace {
                                            workspace_commit: above.workspace_commit_id,
                                        },
                                        |_, (), _| {},
                                        cx,
                                    )
                                })
                            })),
                    )
                    .into_any_element()
            }),
            // Which branch is the target is asked beside, so it isn't said here too.
            (entry.error.clone())
                .filter(|_| {
                    !missing && entry.target_choice.is_none() && entry.commits_above.is_none()
                })
                .map(|err| {
                    h_flex()
                        .gap(dp(8.))
                        .text_color(theme.danger_text)
                        .child(icon(Icon::Warning).text_color(theme.danger_text))
                        .child(div().flex_1().min_w_0().child(err))
                        .into_any_element()
                }),
        ]
        .into_iter()
        .flatten()
        .collect();
        let list = match upstream {
            // Its banner says so; reading its history fails with no more to say.
            _ if missing => div().flex_1().into_any_element(),
            // There's no branch to pick until the first commit makes one.
            _ if (entry.workspace.as_ref()).is_some_and(|ws| ws.tree.is_none()) => {
                crate::ui::empty_state(
                    None,
                    "No commits yet",
                    "Make the first one, then pick the branch your work goes into",
                    theme,
                    cx,
                )
            }
            None => crate::ui::loading_state("Loading…", theme, cx),
            // Picking the target again is the way out of what it most often is, as a target that
            // more than one local branch tracks.
            // Its target is being asked for beside, the history waiting on it.
            Some(Upstream {
                failed: Some(_), ..
            }) if entry.target_choice.is_some() => crate::ui::empty_state(
                None,
                "",
                "The target's history shows here once it's picked",
                theme,
                cx,
            ),
            Some(Upstream {
                failed: Some(err), ..
            }) => self.pick_target_state(
                project,
                "Couldn't read the target's history".to_owned(),
                error_summary(err),
                theme,
                cx,
            ),
            // The page lists what it read, whether or not the project is expanded and loaded.
            // Not while it's being read again for a path, or when no commit changed that path.
            Some(upstream)
                if upstream.commits.is_empty()
                    && !upstream.more
                    && upstream.view.path.is_none() =>
            {
                // A target the remote renamed or deleted is said so, not as if never picked.
                let lost = (entry.workspace.as_ref()).and_then(|ws| ws.lost_target.clone());
                let unpushed = (entry.workspace.as_ref()).and_then(|ws| ws.target_branch.clone());
                let untargeted = (entry.workspace.as_ref()).is_some() && unpushed.is_none();
                let (title, detail) = match lost {
                    Some(name) => (
                        format!("{name} is gone"),
                        "The remote no longer has it. Pick the branch your work goes into now; \
                         one only the remote has needs a local branch first, as \
                         `git switch -c main --track origin/main` makes",
                    ),
                    // A loaded project without a target needs one picked first, remote or not.
                    None if untargeted => (
                        "No target branch".to_owned(),
                        "Pick the branch your work goes into, like main",
                    ),
                    // The history is the target's remote branch's, so a target picked here
                    // shows none either.
                    None if upstream.fetch.is_none() => (
                        "No remote".to_owned(),
                        "The target's history shows here once the repository has a remote",
                    ),
                    // Picked, but with no branch on the remote yet, as before a first push.
                    None if let Some(name) = unpushed => (
                        format!("{} isn't on the remote yet", backend::short_ref(&name)),
                        "Push it once, with `git push -u`, and its history shows here",
                    ),
                    None => (
                        "No target branch".to_owned(),
                        "Pick the branch your work goes into, like main",
                    ),
                };
                self.pick_target_state(project, title, detail, theme, cx)
            }
            Some(upstream) => {
                let target = target.unwrap_or_else(|| "the target".into());
                let merge_at =
                    |ix: usize| upstream.commits.get(ix).filter(|c| c.merge).map(|c| c.id);
                let reloaded = self.page_folds.openness(&PageFold::Came(project.clone()));
                let (rows, places) = match reloaded {
                    Some(_) => upstream.view.moving.clone(),
                    None => self.page_folds.place(
                        self.upstream_rows(upstream, &target, cx),
                        |row| match *row {
                            Row::Commit(ix) => merge_at(ix).map(PageFold::Merge),
                            _ => None,
                        },
                        |merge, row| match (merge, row) {
                            (Row::Commit(ix), Row::Merged(of, _)) => ix == of,
                            (Row::Commit(_), Row::Note(_)) => true,
                            _ => false,
                        },
                        |merge| rows_under(&self.upstream_scroll, merge, theme),
                    ),
                };
                let shown = project.clone();
                self.restore_side_top(&self.upstream_scroll, rows.len(), cx);
                // The label of the group scrolled into, pinned over the list's top once its own
                // has scrolled away; at rest, none.
                let (pinned, push, scrolled) = pinned_label(
                    &self.upstream_scroll,
                    &rows,
                    reload::is_label,
                    |row| row_height(row, theme),
                    |row| match row {
                        Row::Heading(_, true) => GROUP_GAP,
                        _ => 0.,
                    },
                    theme,
                );
                let sticky = pinned
                    .and_then(|ix| heading_label(rows.get(ix)?, "target-sticky", theme))
                    .map(|label| list_sticky_header(label.build(theme), theme));
                let list = side_list(
                    rows.len(),
                    &self.upstream_scroll,
                    "target-scrollbar",
                    cx,
                    move |this, ix| {
                        this.page_folds
                            .moved(places.get(ix).and_then(Option::as_ref))
                    },
                    move |this, ix, theme, window, cx| {
                        let upstream = this.upstream_for(&shown)?;
                        let solid = has_keys(&this.side_focus, window, cx);
                        // A commit, or one that merge `under` brought in, as but-ui's
                        // `commit_item`. A click picks it and a right-click opens its menu.
                        let commit_row = |commit: &TargetCommit, under: Option<&TargetCommit>| {
                            let id = commit.id;
                            let (merge, merged) = under.map_or((id, None), |m| (m.id, Some(id)));
                            // One a merge brought in is as new to the workspace as the merge.
                            let incoming = under.map_or(commit.incoming, |m| m.incoming);
                            let selected = upstream.selected == Some(Picked::Commit(merge))
                                && upstream.merged_pick == merged;
                            // Upstream while the workspace doesn't have it yet; integrated,
                            // as everything else here is.
                            let place = match incoming {
                                true => CommitPlace::Upstream,
                                false => CommitPlace::Integrated,
                            };
                            // One that merged a pull request by the request, its number, when,
                            // merge commit and ID on hover.
                            let tip = (commit.review.as_ref()).map(|review| {
                                let (number, time) = (review.number, commit.time);
                                let title = commit.title.clone();
                                move |window: &mut Window, cx: &mut App| {
                                    let (when, short) = (crate::ui::local_time(time), id.short());
                                    let tip = format!("#{number} · {when} · {title} · {short}");
                                    Tooltip::text(tip)(window, cx)
                                }
                            });
                            let row = commit_item(
                                ("target-commit", ix),
                                label(commit),
                                place,
                                commit.merge,
                                false,
                                theme,
                            )
                            .selected(selected, solid);
                            let row = match under {
                                // Under its merge, one level in, the guide running on while
                                // more of its commits follow.
                                Some(_) => {
                                    let more = matches!(
                                        rows.get(ix + 1),
                                        Some(Row::Merged(..) | Row::Note(_))
                                    );
                                    let guide = if more { Guide::Line } else { Guide::Last };
                                    row.depth(1, vec![guide])
                                }
                                // A merge's chevron folds the commits it brought in, by hand.
                                None if commit.merge => {
                                    let open = upstream.view.open_merges.contains(&id);
                                    let (detail, project) =
                                        (cx.entity().downgrade(), shown.clone());
                                    row.fold(if open { Fold::Open } else { Fold::Folded })
                                        .on_toggle(move |_, cx| {
                                            (detail.update(cx, |this, cx| {
                                                this.toggle_merge(&project, id, cx)
                                            }))
                                            .ok();
                                        })
                                }
                                // The others keep a chevron's room, so the titles line up.
                                None => row.fold_room(),
                            };
                            // Who it's from at its end, as the navigator has it: a commit's
                            // author; a folded merge, who the commits it brought in are from,
                            // once read, or else who wrote the newest of them.
                            let row = match commit.merge && under.is_none() {
                                false => {
                                    let by = match &commit.agent {
                                        Some(agent) => format!(
                                            "Committed by {}, written by {}",
                                            commit.author, agent.name
                                        ),
                                        None => format!("Authored by {}", commit.author),
                                    };
                                    row.author(
                                        div()
                                            .id(("target-commit-author", ix))
                                            .child(byline_avatar(
                                                &commit.author,
                                                &commit.email,
                                                commit.agent.as_ref(),
                                                14.,
                                                theme,
                                            ))
                                            .tooltip(Tooltip::text(by)),
                                    )
                                }
                                true if upstream.view.open_merges.contains(&id) => row,
                                true => {
                                    let read = (this.store.read(cx).merged.get(&id))
                                        .and_then(|read| read.as_ref())
                                        .map(|(merged, _)| {
                                            (merged.iter())
                                                .map(|c| (c.author.clone(), c.email.clone()))
                                                .collect::<Vec<_>>()
                                        });
                                    let newest = || {
                                        let summary = upstream.summary.as_ref()?;
                                        let by = (summary.merges.iter())
                                            .find(|m| m.id == id)?
                                            .by
                                            .as_ref()?;
                                        let person =
                                            summary.people.iter().find(|p| p.email == *by)?;
                                        Some(vec![(person.name.clone(), person.email.clone())])
                                    };
                                    let people = read.or_else(newest).unwrap_or_default();
                                    let people =
                                        people.iter().map(|(n, e)| (n.as_str(), e.as_str()));
                                    match crate::navigator::authors_stack(people, theme) {
                                        Some(stack) => row.meta(stack),
                                        None => row,
                                    }
                                }
                            };
                            let (project, menu_project) = (shown.clone(), shown.clone());
                            row.build(theme)
                                .mx(dp(SIDE_INSET))
                                .when_some(tip, |el, tip| el.tooltip(tip))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.pick_on_page(&project, Picked::Commit(merge), merged, cx)
                                }))
                                .on_mouse_down(
                                    MouseButton::Right,
                                    cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                                        let (project, at) = (&menu_project, event.position);
                                        this.target_commit_menu(project, merge, merged, at, cx)
                                    }),
                                )
                                .into_any_element()
                        };
                        Some(match rows.get(ix)? {
                            // Each group after the first opens on a gap, as the branches' days do.
                            row @ (Row::Heading(..) | Row::Incoming) => v_flex()
                                .mx(dp(SIDE_INSET))
                                .when(matches!(row, Row::Heading(_, true)), |el| {
                                    el.pt(dp(GROUP_GAP))
                                })
                                .child(
                                    heading_label(row, ("target-heading", ix), theme)?.build(theme),
                                )
                                .into_any_element(),
                            Row::Update => div()
                                .px(dp(8. + 6.))
                                .pt(dp(10.))
                                .pb(dp(6.))
                                .child(
                                    button("target-update", "Update")
                                        .icon(Icon::ArrowDown)
                                        .style(ButtonStyle::Warning)
                                        .fill()
                                        .busy(
                                            (this.store.read(cx).updating(&shown))
                                                .then_some("Updating"),
                                        )
                                        .dispatch(&crate::app::UpdateFromTarget),
                                )
                                .into_any_element(),
                            // Under a merge's commits, the last thing under it.
                            Row::Note(note) => sidebar_row(("target-note", ix))
                                .depth(1, vec![Guide::Last])
                                .quiet()
                                .muted_text()
                                .label(div().min_w_0().truncate().text_13().child(*note))
                                .build(theme)
                                .mx(dp(SIDE_INSET))
                                .into_any_element(),
                            Row::Merged(merge_ix, merged_ix) => {
                                let merge = upstream.commits.get(*merge_ix)?;
                                let (merged, _) =
                                    this.store.read(cx).merged.get(&merge.id)?.as_ref()?;
                                commit_row(merged.get(*merged_ix)?, Some(merge))
                            }
                            Row::Commit(commit_ix) => {
                                commit_row(upstream.commits.get(*commit_ix)?, None)
                            }
                            // A page at a time, on a click, saying so while it reads.
                            Row::Older if upstream.paging.get() == Paging::Loading => {
                                loading_item("target-older", 160.)
                                    .build(theme)
                                    .mx(dp(SIDE_INSET))
                                    .into_any_element()
                            }
                            // Saying how far back it has read, as a filter can find nothing
                            // in years of history.
                            Row::Older => {
                                let project = shown.clone();
                                let read_to = (upstream.commits.last()).map_or_else(
                                    || "Show older".to_owned(),
                                    |c| format!("Show older than {}", crate::ui::day_label(c.time)),
                                );
                                more_item("target-older", read_to, false, theme)
                                    .build(theme)
                                    .mx(dp(SIDE_INSET))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.load_upstream(&project, true, false, cx);
                                        cx.notify();
                                    }))
                                    .into_any_element()
                            }
                            Row::ChangedPath => {
                                let project = shown.clone();
                                more_item(
                                    "target-changed-path",
                                    "Search changed paths",
                                    false,
                                    theme,
                                )
                                .build(theme)
                                .mx(dp(SIDE_INSET))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.search_paths(&project, cx)
                                }))
                                .into_any_element()
                            }
                            // Drawn once it scrolls into view, which reads the next page.
                            Row::More => {
                                let project = shown.clone();
                                if upstream.paging.get() == Paging::Idle {
                                    upstream.paging.set(Paging::Loading);
                                    let project = project.clone();
                                    cx.spawn(async move |this, cx| {
                                        this.update(cx, |this, cx| {
                                            this.load_upstream(&project, true, false, cx)
                                        })
                                        .ok();
                                    })
                                    .detach();
                                }
                                match upstream.paging.get() {
                                    Paging::Failed => {
                                        more_item("target-more", "Show older", false, theme)
                                            .build(theme)
                                            .mx(dp(SIDE_INSET))
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.load_upstream(&project, true, false, cx)
                                            }))
                                            .into_any_element()
                                    }
                                    _ => loading_item("target-more", 160.)
                                        .build(theme)
                                        .mx(dp(SIDE_INSET))
                                        .into_any_element(),
                                }
                            }
                        })
                    },
                );
                // The activity over the history, which scrolls between it and the people.
                self.list_column(
                    Self::step_upstream,
                    Some(Self::fold_upstream),
                    Some(Self::toggle_upstream_fold),
                    None,
                    cx,
                )
                .child(self.history_filters(project, upstream, window, cx))
                .child(with_pinned_label(
                    list.size_full(),
                    sticky,
                    push,
                    scrolled,
                    theme,
                ))
                .into_any_element()
            }
        };
        v_flex()
            .size_full()
            .children(unfinished)
            .when(!needs_doing.is_empty(), |el| {
                el.child(side_header(theme).text_12().children(needs_doing))
            })
            .child(list)
            .into_any_element()
    }
}

/// The label over a group of the history's rows, `row` a heading: a day, or the commits not in the
/// workspace yet, whose Update stands under them.
fn heading_label(row: &Row, id: impl Into<gpui::ElementId>, theme: &Theme) -> Option<SidebarRow> {
    let label = match row {
        Row::Heading(heading, _) => heading.clone(),
        Row::Incoming => "Not in your workspace yet".to_owned(),
        _ => return None,
    };
    Some(group_label(id, label, None, None, theme))
}

/// How tall a history row is drawn, in design pixels: a control, but for Update, which stands
/// 10px under the commits it brings in and 6px over the gap after them, and a group's label after
/// the first, under its gap.
fn row_height(row: &Row, theme: &Theme) -> f32 {
    match row {
        Row::Update => theme.sizes.control + 16.,
        Row::Heading(_, true) => theme.sizes.control + GROUP_GAP,
        _ => theme.sizes.control,
    }
}

/// The days picked, said short: one by its date, a span by its ends, days apart by how
/// many; `None` while none is.
fn days_said(picked: &BTreeSet<i64>) -> Option<String> {
    let date = |day: i64| crate::ui::local_date(noon(day));
    let (&first, &last) = picked.first().zip(picked.last())?;
    Some(match picked.len() {
        1 => date(first),
        len if (last - first + 1) as usize == len => format!("{} – {}", date(first), date(last)),
        len => format!("{len} days"),
    })
}

/// What a thread reading `what` found, or nothing, saying why it couldn't.
fn joined<T>(read: std::thread::Result<anyhow::Result<T>>, what: &str) -> Option<T> {
    read.ok()?
        .inspect_err(|err| tracing::warn!(?err, "couldn't read {what}"))
        .ok()
}

/// A day's noon, clear of a clock change, to date it by.
pub(super) fn noon(day: i64) -> i64 {
    const DAY: i64 = 24 * 60 * 60;
    upstream::day_start(day) + DAY / 2
}

/// How busy the target has been, an [`activity_chart`] of a bar for each day of `daily`, from
/// `first_day`. Pressing a day, shift-pressing another or dragging across them hands `gesture`
/// what the pointer did, for a [`SlotPick`]; Clear, beside the days picked, calls `clear`.
fn activity_strip(
    daily: &[u32],
    first_day: i64,
    picked: &BTreeSet<i64>,
    theme: &Theme,
    cx: &Context<Detail>,
    gesture: impl Fn(&mut Detail, SlotGesture, &mut Context<Detail>) + Clone + 'static,
    clear: impl Fn(&mut Detail, &mut Context<Detail>) + 'static,
) -> AnyElement {
    let week: u32 = daily.iter().rev().take(7).sum();
    let caption = match days_said(picked) {
        Some(days) => {
            let n: u32 = (daily.iter().enumerate())
                .filter(|(ix, _)| picked.contains(&(first_day + *ix as i64)))
                .map(|(_, n)| n)
                .sum();
            format!("{days} · {}", plural(n as usize, "commit"))
        }
        None => format!("{week} in the last 7 days"),
    };
    let label = |ix: usize| {
        let day = first_day + ix as i64;
        let said = match daily.get(ix).copied().unwrap_or(0) {
            0 => "quiet".to_owned(),
            n => plural(n as usize, "commit"),
        };
        format!("{} · {said}", crate::ui::local_weekday(noon(day)))
    };
    let drag = gesture.clone();
    let chart = activity_chart(daily.to_vec(), caption)
        .picked(
            (picked.iter())
                .filter_map(|day| usize::try_from(day - first_day).ok())
                .filter(|ix| *ix < daily.len()),
        )
        .day_label(label)
        .axis(format!("{} days ago", daily.len()), "Today")
        .slot(|ix, column| slot_gestures(column, first_day + ix as i64, gesture.clone(), cx))
        .strip(|strip| ends_drag(strip, drag, cx))
        .on_clear(cx.listener(move |this, _, _, cx| clear(this, cx)))
        .build(theme);
    chart.into_any_element()
}

/// What Git said, as sentences: its lines without `fatal:` or `error:`, each capitalised and
/// ending in a full stop.
fn git_said(err: &str) -> String {
    (error_summary(err).lines())
        .map(|line| {
            line.trim_start_matches("fatal:")
                .trim_start_matches("error:")
                .trim()
        })
        .filter(|line| !line.is_empty())
        .map(|line| {
            let mut chars = line.chars();
            let first = chars.next().map(|c| c.to_uppercase().to_string());
            let mut said = first.unwrap_or_default() + chars.as_str();
            if !said.ends_with(['.', '!', '?']) {
                said.push('.');
            }
            said
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::named_in;

    #[test]
    fn a_merge_is_named_by_the_branch_it_brought_in() {
        assert_eq!(
            named_in("Merge pull request #17525 from gitbutlerapp/gpui-toasts"),
            Some("gpui-toasts"),
            "the owner goes, the branch stays"
        );
        assert_eq!(
            named_in("Merge pull request #12 from someone/pavel/rank-rows"),
            Some("pavel/rank-rows"),
            "a branch keeps the slashes in its own name"
        );
        assert_eq!(
            named_in("Merge branch 'master' into topic"),
            Some("master"),
            "Git's own merge names the branch it merged"
        );
        assert_eq!(
            named_in("Fix the toasts"),
            None,
            "a plain title names no branch"
        );
    }
}

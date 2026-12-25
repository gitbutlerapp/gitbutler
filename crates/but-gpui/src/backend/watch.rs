//! File watching, so the UI follows changes made by editors, agents and other GitButler clients.

use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, LazyLock},
    time::{Duration, Instant},
};

use anyhow::Result;
use bstr::ByteSlice as _;
use but_filemonitor::{Request, StatusResult, active_worktree_filter};
use gix::notify::{
    Changes, Outcome, Scope, WorktreeChange, WorktreeCoverage,
    plumbing::{PathKind, RegistrationBatch, WatchPool},
};
use gix::status::monitor::subscriptions::{CheckoutId, RefreshMode};
use indexmap::IndexSet;
use tokio::sync::{mpsc, oneshot};

use super::{Checkout, Project, open, runtime};

/// The repository information a watcher invalidates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    /// Repository settings, layout and all workspace views.
    Full,
    /// Application metadata, references and Git operation state, keeping unaffected file lists.
    Commits,
    /// Reload commits and request an early forge poll after an external review mutation.
    Forge,
    /// Uncommitted files of one checkout.
    Files,
}

pub(super) type StatusResponse = oneshot::Receiver<StatusResult>;

/// Request snapshots from the project monitor as its workspace load reaches each checkout.
pub struct StatusRequests {
    requests: mpsc::UnboundedSender<Request>,
    changes: Option<HashMap<Checkout, Changes>>,
    batch: Option<Batch>,
}

/// Linked checkouts in the order they first had to wait, independent of display order.
#[derive(Debug, Default)]
pub struct Background {
    pub names: IndexSet<bstr::BString>,
    yielded: bool,
}

impl Background {
    pub fn merge(&mut self, other: Self) {
        self.names.extend(other.names);
        self.yielded |= other.yielded;
    }
}

/// Limit time spent scanning other checkouts before the store can publish results and
/// reconsider demand. No timer wakes the monitor or delays an individual status request.
struct Batch {
    foreground: HashSet<bstr::BString>,
    started: Option<Instant>,
    waiting: Background,
    remaining: IndexSet<bstr::BString>,
}

impl StatusRequests {
    pub(super) fn requested_in_foreground(&self, linked: &HashSet<bstr::BString>) -> bool {
        self.batch
            .as_ref()
            .is_some_and(|batch| !batch.foreground.is_disjoint(linked))
    }

    /// Publish the graph and visible edits first. Under continuous foreground activity,
    /// allow one background read on the next pass so the navigator still catches up.
    pub(super) fn defer(&mut self, name: &bstr::BStr, foreground_only: bool) -> bool {
        let Some(batch) = &mut self.batch else {
            return false;
        };
        if batch.foreground.contains(name) {
            return false;
        }
        // Both workspace and file-only loads walk in display order. Reserve the
        // first read for the oldest waiter before spending any of the time budget.
        let defer = match batch.started {
            None => {
                (foreground_only && !batch.waiting.yielded)
                    || batch
                        .waiting
                        .names
                        .first()
                        .is_some_and(|first| first != name)
            }
            Some(start) => foreground_only || start.elapsed() >= Duration::from_millis(32),
        };
        if defer {
            batch.remaining.insert(name.to_owned());
            return true;
        }
        batch.started.get_or_insert_with(Instant::now);
        false
    }

    pub fn remaining(self) -> Background {
        let Some(batch) = self.batch else {
            return Background::default();
        };
        // Drop completed or vanished checkouts, then append new arrivals. Repeated
        // invalidations of a waiting checkout don't move it to the back.
        let mut names = batch.waiting.names;
        names.retain(|name| batch.remaining.contains(name));
        let yielded = !names.is_empty() && batch.started.is_none();
        names.extend(batch.remaining);
        Background { names, yielded }
    }

    pub(super) fn snapshot(&self, checkout: &Checkout) -> Option<StatusResponse> {
        let refresh = match &self.changes {
            Some(changes) => changes
                .get(checkout)
                .cloned()
                .map_or(RefreshMode::Pending, RefreshMode::Scoped),
            None => RefreshMode::Full,
        };
        let checkout = CheckoutId::from(checkout);
        let (response, reply) = oneshot::channel();
        match self.requests.send(Request::Snapshot {
            checkout,
            refresh,
            response,
        }) {
            Ok(()) => Some(reply),
            Err(_) => {
                tracing::warn!("the status monitor stopped");
                None
            }
        }
    }
}

/// Keeps a project's watcher alive; dropping it stops watching.
pub struct Watcher {
    requests: mpsc::UnboundedSender<Request>,
    checkouts: HashSet<Checkout>,
}

impl Watcher {
    pub(crate) fn channel() -> (Self, mpsc::UnboundedReceiver<Request>) {
        let (requests, receiver) = mpsc::unbounded_channel();
        (
            Self {
                requests,
                checkouts: HashSet::new(),
            },
            receiver,
        )
    }

    pub fn is_closed(&self) -> bool {
        self.requests.is_closed()
    }

    /// Update coverage after the set of active worktree registrations changes.
    pub fn reconcile_subscriptions(&self) {
        self.requests.send(Request::ReconcileSubscriptions).ok();
    }

    /// Tell the monitor which handles belong to open Uncommitted pages.
    pub fn set_checkouts(&mut self, checkouts: Vec<Checkout>) -> bool {
        let checkouts: HashSet<_> = checkouts.into_iter().collect();
        if checkouts == self.checkouts {
            return true;
        }
        if self
            .requests
            .send(Request::SetCheckouts(
                checkouts.iter().map(Into::into).collect(),
            ))
            .is_err()
        {
            return false;
        }
        self.checkouts = checkouts;
        true
    }

    /// The navigator can fill in after the selected checkout and open Uncommitted panes.
    /// Only use this for reads driven by Gix. An operation's explicit writes belong in
    /// the load that settles it, even if its checkout isn't visible.
    pub fn incremental_status(
        &self,
        selected: Option<Checkout>,
        mut waiting: Background,
    ) -> StatusRequests {
        let mut status = self.status_requests(Some(HashMap::new()));
        let foreground: HashSet<_> = self
            .checkouts
            .iter()
            .chain(selected.iter())
            .filter_map(|checkout| checkout.linked().map(ToOwned::to_owned))
            .collect();
        waiting.names.retain(|name| !foreground.contains(name));
        status.batch = Some(Batch {
            foreground,
            started: None,
            waiting,
            remaining: IndexSet::new(),
        });
        status
    }

    /// Prepare the monitor once for this load. `None` requests full snapshots.
    pub fn status_requests(&self, changes: Option<HashMap<Checkout, Changes>>) -> StatusRequests {
        if changes.is_none() {
            self.reconcile_subscriptions();
        }
        StatusRequests {
            requests: self.requests.clone(),
            changes,
            batch: None,
        }
    }
}

impl From<&Checkout> for CheckoutId {
    fn from(checkout: &Checkout) -> Self {
        match checkout {
            Checkout::Main => Self::Primary,
            Checkout::Linked(name) => Self::Other(Some(name.clone())),
        }
    }
}

impl From<CheckoutId> for Checkout {
    fn from(checkout: CheckoutId) -> Self {
        match checkout {
            CheckoutId::Primary | CheckoutId::Other(None) => Self::Main,
            CheckoutId::Other(Some(name)) => Self::Linked(name),
        }
    }
}

pub fn defer_registrations() -> RegistrationBatch {
    static POOL: LazyLock<WatchPool> = LazyLock::new(WatchPool::default);
    POOL.defer_registrations()
}

fn notification_options(pool: WatchPool) -> gix::notify::Options {
    gix::notify::Options {
        watch_pool: Some(pool),
        // Deliver the first save immediately, then batch bursts independently per checkout.
        worktree_batch_interval: Duration::from_millis(60),
        worktree_coverage: Some(WorktreeCoverage::ExcludeIgnoredFiles),
        ..Default::default()
    }
}

/// Collect coverage on the blocking worker. Only start delivery after the batch is installed.
pub fn prepare<F: Fn(Change, Checkout, Vec<Arc<str>>) + Send + Sync + 'static>(
    project: &Project,
    pool: WatchPool,
    on_change: F,
) -> Result<impl FnOnce() -> Watcher + use<F>> {
    let ctx = open(&project.path)?;
    let repo = ctx.repo.get()?;
    let mut monitor = but_filemonitor::FileMonitor::new(
        &repo,
        notification_options(pool),
        but_core::diff::status_monitor_options,
        active_worktree_filter,
    )?;
    // Fold the initial invalidations for all checkouts into one workspace recheck.
    let path = project.path.clone();
    let initial = monitor.start();
    tracing::debug!(project = %path.display(), added = initial.statistics.added, "registering file watcher");
    for err in initial.errors {
        tracing::warn!(project = %path.display(), ?err, "file watcher reported an error during registration");
    }
    Ok(move || {
        on_change(Change::Full, Checkout::Main, Vec::new());
        let (watcher, requested) = Watcher::channel();
        runtime().spawn(async move {
            if let Err(err) = monitor
                .run(
                    requested,
                    |outcome| {
                        for err in &outcome.errors {
                            tracing::warn!(project = %path.display(), ?err, "file watcher reported an error");
                        }
                        forward(outcome, &on_change);
                    },
                    |checkout| on_change(Change::Files, checkout.into(), Vec::new()),
                )
                .await
            {
                tracing::warn!(project = %path.display(), ?err, "file watcher stopped");
            } else {
                tracing::debug!(project = %path.display(), "file watcher stopped");
            }
        });
        watcher
    })
}

fn forward(outcome: Outcome, mut on_change: impl FnMut(Change, Checkout, Vec<Arc<str>>)) {
    let mut changes = outcome.changes;
    changes.layout |= outcome.primary.is_some();
    forward_changes(
        changes,
        Checkout::Main,
        &outcome.additional_invalidations,
        &mut on_change,
    );
    for worktree in outcome.other_worktrees {
        let checkout = worktree
            .worktree_id()
            .map(|id| id.map_or(Checkout::Main, |id| Checkout::Linked(id.to_owned())));
        match worktree.kind {
            WorktreeChange::Added | WorktreeChange::Moved { .. } | WorktreeChange::Removed => {
                on_change(Change::Full, Checkout::Main, Vec::new());
            }
            WorktreeChange::Changed(changes) => match checkout {
                Ok(checkout) => forward_changes(changes, checkout, &[], &mut on_change),
                Err(error) => {
                    tracing::warn!(?error, "could not identify monitored checkout");
                    on_change(Change::Full, Checkout::Main, Vec::new());
                }
            },
        }
    }
}

fn forward_changes(
    changes: Changes,
    checkout: Checkout,
    metadata: &[gix::notify::InvalidationId],
    on_change: &mut impl FnMut(Change, Checkout, Vec<Arc<str>>),
) {
    let forge = metadata.contains(&but_filemonitor::FORGE);
    if forge {
        on_change(Change::Forge, checkout.clone(), Vec::new());
    }
    if changes.configuration || changes.attributes || changes.layout {
        on_change(Change::Full, checkout.clone(), Vec::new());
    } else if !forge && (!metadata.is_empty() || changes.references || changes.operations) {
        on_change(Change::Commits, checkout.clone(), Vec::new());
    }
    if changes.index || changes.ignores || changes.worktree.is_some() {
        let paths = match changes.worktree {
            None | Some(Scope::All) => Vec::new(),
            Some(Scope::Paths(paths)) => paths
                .into_iter()
                .filter(|path| path.path_kind == PathKind::File)
                .map(|path| path.path.to_str_lossy().into_owned().into())
                .collect(),
        };
        on_change(Change::Files, checkout, paths);
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use gix::notify::{PathChange, WorktreeChanges, plumbing::EventKind};

    use super::*;

    #[test]
    fn visible_edits_land_before_the_rest_of_a_linked_worktree_load() {
        use super::super::{
            Kept, lane_tests::linked_workspace, load_workspace_with_status,
            reload_uncommitted_with_status,
        };

        linked_workspace(|path| {
            let repo = gix::open(path).unwrap();
            for proxy in repo.worktrees().unwrap() {
                std::fs::write(proxy.base().unwrap().join("dirty"), "linked").unwrap();
            }
            // A closed channel falls back to direct reads, keeping the scheduling test
            // independent of the native event stream and the speed of the filesystem.
            let (requests, _) = mpsc::unbounded_channel();
            let selected = Checkout::Linked("wt-top".into());
            let pinned = Checkout::Linked("wt-stacked".into());
            let watcher = Watcher {
                requests,
                checkouts: HashSet::from([pinned.clone()]),
            };
            let mut first =
                watcher.incremental_status(Some(selected.clone()), Background::default());
            let shown =
                load_workspace_with_status(path, Kept::default(), Some(&mut first)).unwrap();
            for checkout in [&selected, &pinned] {
                assert!(
                    shown
                        .uncommitted_in(checkout)
                        .unwrap()
                        .iter()
                        .any(|file| file.path == "dirty"),
                    "the selection and its split have status when the graph lands"
                );
            }
            let waiting = first.remaining();
            let pending: HashSet<_> = waiting.names.iter().cloned().collect();
            assert_eq!(
                pending,
                HashSet::from(["wt".into()]),
                "only the unshown checkout waits"
            );
            std::fs::write(path.join("visible"), "edited").unwrap();
            let mut edit = watcher.incremental_status(Some(Checkout::Main), waiting);
            let shown =
                reload_uncommitted_with_status(path, shown, true, &pending, Some(&mut edit))
                    .unwrap();
            assert!(
                shown.uncommitted.iter().any(|file| file.path == "visible"),
                "the main edit is visible before the backlog drains"
            );
            let waiting = edit.remaining();
            assert_eq!(
                waiting.names.iter().cloned().collect::<HashSet<_>>(),
                pending,
                "the main edit doesn't wait for another checkout"
            );

            let mut rest = watcher.incremental_status(None, waiting);
            let shown =
                reload_uncommitted_with_status(path, shown, false, &pending, Some(&mut rest))
                    .unwrap();
            assert!(
                rest.remaining().names.is_empty(),
                "a background pass always makes progress"
            );
            assert!(
                shown
                    .worktrees
                    .iter()
                    .all(|w| w.uncommitted.iter().any(|file| file.path == "dirty")),
                "finishing the navigator preserves the visible results"
            );
        });
    }

    #[test]
    fn a_slow_checkout_yields_to_new_demand_without_sleeping() {
        let (watcher, _) = Watcher::channel();
        let mut batch = watcher.incremental_status(None, Background::default());
        assert!(
            !batch.defer("first".into(), false),
            "even a slow batch starts one read"
        );
        batch.batch.as_mut().unwrap().started = Some(Instant::now() - Duration::from_secs(1));
        assert!(
            batch.defer("second".into(), false),
            "the elapsed budget ends the batch"
        );
        assert!(batch.defer("third".into(), false));
        let mut next =
            watcher.incremental_status(Some(Checkout::Linked("second".into())), batch.remaining());
        assert!(
            !next.defer("second".into(), true),
            "a newly selected checkout now has priority"
        );
        assert!(
            next.defer("third".into(), true),
            "other work waits for the visible edit"
        );
        let mut busy = watcher.incremental_status(None, next.remaining());
        assert!(
            !busy.defer("third".into(), true),
            "another edit can't starve the waiting checkout"
        );
        assert!(
            busy.defer("fourth".into(), true),
            "only one background read gets through during a burst"
        );
    }

    #[test]
    fn slow_checkouts_take_turns_even_when_invalidated_during_every_read() {
        let (watcher, _) = Watcher::channel();
        let mut waiting = Background::default();
        for expected in ["a", "b", "c", "a", "b", "c"] {
            let mut batch = watcher.incremental_status(None, waiting);
            let mut read = Vec::new();
            for name in ["a", "b", "c"] {
                if !batch.defer(name.into(), false) {
                    read.push(name);
                    batch.batch.as_mut().unwrap().started =
                        Some(Instant::now() - Duration::from_secs(1));
                }
            }
            assert_eq!(read, [expected]);
            waiting = batch.remaining();
        }
    }

    #[test]
    fn a_changed_listing_drops_missing_waiters_and_promotes_visible_ones() {
        let (watcher, _) = Watcher::channel();
        let mut initial = watcher.incremental_status(None, Background::default());
        for name in ["gone", "visible", "waiting"] {
            assert!(initial.defer(name.into(), true));
        }
        let selected = Checkout::Linked("visible".into());
        let mut listing = watcher.incremental_status(Some(selected), initial.remaining());
        assert!(listing.defer("new".into(), true));
        assert!(!listing.defer("visible".into(), true));
        assert!(listing.defer("waiting".into(), true));

        let mut next = watcher.incremental_status(None, listing.remaining());
        assert!(next.defer("new".into(), true));
        assert!(!next.defer("waiting".into(), true));
        assert_eq!(
            next.remaining().names,
            IndexSet::from([bstr::BString::from("new")])
        );
    }

    #[test]
    fn a_full_workspace_load_prepares_subscriptions_once() {
        let (watcher, mut received) = Watcher::channel();
        let status = watcher.status_requests(None);
        let _primary = status.snapshot(&Checkout::Main).unwrap();
        let _linked = status.snapshot(&Checkout::Linked("linked".into())).unwrap();
        assert!(
            matches!(
                received.try_recv().unwrap(),
                Request::ReconcileSubscriptions
            ),
            "reconcile the worktree selection before requesting snapshots"
        );
        for checkout in [
            CheckoutId::Primary,
            CheckoutId::Other(Some("linked".into())),
        ] {
            let Request::Snapshot {
                checkout: received_checkout,
                refresh,
                ..
            } = received.try_recv().unwrap()
            else {
                panic!("only snapshot requests should follow the project-wide request");
            };
            assert_eq!(
                received_checkout, checkout,
                "request each selected checkout"
            );
            assert!(
                matches!(refresh, RefreshMode::Full),
                "an explicit reload invalidates each snapshot"
            );
        }
        assert!(
            received.try_recv().is_err(),
            "one reconciliation covers the entire load"
        );
    }

    #[test]
    fn scoped_status_requests_invalidate_only_the_changed_checkout() {
        let linked = Checkout::Linked("linked".into());
        let (requests, mut received) = mpsc::unbounded_channel();
        let status = StatusRequests {
            requests,
            batch: None,
            changes: Some(HashMap::from([(
                linked.clone(),
                Changes {
                    index: true,
                    ..Default::default()
                },
            )])),
        };
        let _main = status
            .snapshot(&Checkout::Main)
            .expect("the main checkout can request its status");
        let _linked = status
            .snapshot(&linked)
            .expect("the linked checkout can request its status");
        assert!(
            matches!(
                received.try_recv().unwrap(),
                but_filemonitor::Request::Snapshot {
                    checkout: CheckoutId::Primary,
                    refresh: RefreshMode::Pending,
                    ..
                }
            ),
            "the main checkout uses only its pending notifications"
        );
        assert!(
            matches!(
                received.try_recv().unwrap(),
                but_filemonitor::Request::Snapshot {
                    checkout: CheckoutId::Other(Some(id)),
                    refresh: RefreshMode::Scoped(changes),
                    ..
                } if id == "linked" && changes.index && changes.worktree.is_none()
            ),
            "the linked checkout receives the index invalidation"
        );
    }

    #[test]
    fn native_file_discovery_survives_clean_and_inactive_status_consumers() {
        use crate::backend::ops::tests::{agent_worktree, repo_with, target_origin_main};
        use crate::backend::{
            Kept, Workspace, load_workspace_with_status, reload_uncommitted_with_status,
        };
        use std::time::Duration;

        async fn reload_after_file_event(
            received: &mut mpsc::UnboundedReceiver<(Change, Checkout, Vec<Arc<str>>)>,
            path: &Path,
            shown: Workspace,
            checkout: &Checkout,
            mut status: StatusRequests,
        ) -> Workspace {
            tokio::time::timeout(Duration::from_secs(10), async {
                while let Some((change, changed, _)) = received.recv().await {
                    if change == Change::Files && changed == *checkout {
                        return;
                    }
                }
                panic!("the native watcher remains connected");
            })
            .await
            .expect("filesystem changes still reload a checkout without a status consumer");
            let path = path.to_owned();
            let main = *checkout == Checkout::Main;
            let linked = match checkout {
                Checkout::Main => HashSet::new(),
                Checkout::Linked(name) => HashSet::from([name.clone()]),
            };
            super::super::run(move || {
                reload_uncommitted_with_status(&path, shown, main, &linked, Some(&mut status))
            })
            .await
            .expect("file invalidations reload the navigator's uncommitted rows")
        }

        but_testsupport::isolated_app_data_dir(|| {
            let dir = repo_with("one\n");
            let path = dir.path();
            target_origin_main(path);
            let (_outside, linked) = agent_worktree(path);
            super::super::apply(
                path,
                super::super::worktrees::SetArchived {
                    name: "agent".into(),
                    archived: false,
                },
            )
            .expect("the linked checkout is shown in the navigator");
            let checkouts = [
                (Checkout::Main, path),
                (Checkout::Linked("agent".into()), linked.as_path()),
            ];
            for (_, folder) in &checkouts {
                std::fs::write(folder.join("untracked"), "existing change\n")
                    .expect("both checkouts start dirty");
            }
            let project = Project {
                id: "project".into(),
                name: "fixture".into(),
                path: path.to_owned(),
                last_active: None,
                last_fetch: None,
            };
            let (events, mut received) = mpsc::unbounded_channel();
            let batch = defer_registrations();
            let start = prepare(&project, batch.pool(), move |change, checkout, paths| {
                events.send((change, checkout, paths)).ok();
            })
            .expect("GPUI's actual watcher can be constructed");
            assert!(
                received.is_empty(),
                "registration cannot request status before coverage"
            );
            batch.finish().expect("install initial watches");
            let mut watcher = start();
            assert_eq!(
                received.try_recv().expect("initial recheck"),
                (Change::Full, Checkout::Main, Vec::new())
            );
            runtime().block_on(async {
                let mut initial = watcher.status_requests(Some(HashMap::new()));
                let folder = path.to_owned();
                let mut shown = super::super::run(move || {
                    load_workspace_with_status(&folder, Kept::default(), Some(&mut initial))
                })
                .await
                .expect("the first workspace load can request status for both checkouts");
                assert!(
                    received.is_empty(),
                    "registration must not queue a second full workspace load"
                );
                for (checkout, folder) in checkouts {
                    assert!(
                        shown.uncommitted_in(&checkout).is_some_and(|files| {
                            files.iter().any(|file| file.path == "untracked")
                        }),
                        "opening the project discovers existing changes"
                    );
                    assert!(
                        watcher.set_checkouts(vec![checkout.clone()]),
                        "opening the pane retains the checkout's status handle"
                    );
                    let response = watcher.status_requests(Some(HashMap::new()))
                        .snapshot(&checkout)
                        .expect("the selected snapshot can be requested");
                    let snapshot = tokio::time::timeout(Duration::from_secs(10), response).await
                        .expect("the selected status refresh completes")
                        .expect("the status monitor answers")
                        .expect("the selected status snapshot succeeds");
                    assert!(
                        !snapshot.changed() && snapshot.snapshot().iter().flatten().any(|item| item.location() == "untracked"),
                        "opening the pane reuses the baseline from the first workspace load"
                    );
                    assert!(
                        watcher.set_checkouts(Vec::new()),
                        "closing the pane releases its status handle"
                    );
                    std::fs::write(folder.join("untracked"), "edited again\n")
                        .expect("the editor saves an existing untracked file");
                    tokio::time::timeout(Duration::from_secs(10), async {
                        while let Some((change, changed, paths)) = received.recv().await {
                            if change == Change::Files && changed == checkout
                                && paths.iter().any(|path| path.as_ref() == "untracked")
                            {
                                return;
                            }
                        }
                        panic!("the native watcher remains connected");
                    })
                    .await
                    .expect("a save reaches the activity chart even when status stays untracked");
                    for present in [false, true, false, true] {
                        if present {
                            std::fs::write(folder.join("untracked"), "new file\n")
                                .expect("the editor creates an untracked file");
                        } else {
                            std::fs::remove_file(folder.join("untracked"))
                                .expect("removing the last untracked file makes the checkout clean");
                        }
                        shown = reload_after_file_event(
                            &mut received, path, shown, &checkout, watcher.status_requests(Some(HashMap::new()))
                        ).await;
                        assert_eq!(
                            shown.uncommitted_in(&checkout).is_some_and(|files| {
                                files.iter().any(|file| file.path == "untracked")
                            }),
                            present,
                            "native file events remove and restore the navigator row without refresh"
                        );
                    }

                }
            });
        });
    }

    #[test]
    fn native_coverage_excludes_archived_broken_worktrees_and_recovers_after_unarchive() {
        use gix::notify::CoverageStatus;

        use crate::backend::ops::tests::{agent_worktree, repo_with, target_origin_main};

        async fn next(events: &mut mpsc::UnboundedReceiver<Outcome>) -> Outcome {
            let outcome = tokio::time::timeout(Duration::from_secs(10), events.recv())
                .await
                .expect("the monitor responds")
                .expect("the monitor stays connected");
            assert!(
                outcome.errors.is_empty(),
                "coverage updates without errors: {:?}",
                outcome.errors
            );
            assert!(
                !matches!(outcome.coverage, CoverageStatus::Recovering { .. }),
                "changing the selection must not start a recovery cooldown"
            );
            outcome
        }

        but_testsupport::isolated_app_data_dir(|| {
            let dir = repo_with("one\n");
            let path = dir.path();
            target_origin_main(path);
            let (_outside, _linked) = agent_worktree(path);
            crate::backend::apply(
                path,
                super::super::worktrees::SetArchived {
                    name: "agent".into(),
                    archived: true,
                },
            )
            .expect("the linked worktree can be archived");
            let index = path.join(".git/worktrees/agent/index");
            let original_index = std::fs::read(&index).expect("the linked index can be saved");
            std::fs::write(&index, "invalid").expect("the archived index can be made unreadable");
            let repo = gix::open_opts(path, gix::open::Options::isolated())
                .expect("the main fixture repository can be opened");
            let monitor = but_filemonitor::FileMonitor::new(
                &repo,
                notification_options(WatchPool::default()),
                but_core::diff::status_monitor_options,
                active_worktree_filter,
            )
            .expect("the primary monitor can be constructed");
            runtime().block_on(async {
                let (requests, requested) = mpsc::unbounded_channel();
                let (events, mut received) = mpsc::unbounded_channel();
                let task = runtime().spawn(monitor.run(
                    requested,
                    move |outcome| {
                        events.send(outcome).ok();
                    },
                    |_| {},
                ));
                let initial = next(&mut received).await;
                assert!(
                    initial.other_worktrees.is_empty(),
                    "archived worktrees receive no private or checkout coverage"
                );
                assert!(
                    initial.changes.worktree.is_some(),
                    "the selected primary checkout remains monitored"
                );
                std::fs::write(&index, original_index).expect("the linked index can be restored");
                let mut watcher = Watcher {
                    requests,
                    checkouts: HashSet::new(),
                };
                assert!(
                    watcher.set_checkouts(vec![Checkout::Main]),
                    "keep the primary baseline across subscription changes"
                );
                let primary = || {
                    watcher
                        .status_requests(Some(HashMap::new()))
                        .snapshot(&Checkout::Main)
                        .expect("the monitor accepts status requests")
                };
                assert!(
                    primary().await.unwrap().unwrap().snapshot().is_clean(),
                    "the primary starts clean"
                );
                for archived in [false, true, false] {
                    crate::backend::apply(
                        path,
                        super::super::worktrees::SetArchived {
                            name: "agent".into(),
                            archived,
                        },
                    )
                    .expect("the linked worktree can change archive state");
                    watcher.reconcile_subscriptions();
                    loop {
                        let outcome = next(&mut received).await;
                        if outcome.other_worktrees.iter().any(|worktree| {
                            worktree.worktree_id().expect("the registration is ASCII")
                                == Some(b"agent".as_bstr())
                                && matches!(
                                    (archived, &worktree.kind),
                                    (false, WorktreeChange::Added)
                                        | (true, WorktreeChange::Removed)
                                )
                        }) {
                            break;
                        }
                    }
                    // As in an open pane, consume the registration invalidations now.
                    // Coverage can stay Updating until this refresh checks submodules.
                    assert!(
                        primary().await.unwrap().unwrap().snapshot().is_clean(),
                        "subscription changes leave the primary clean"
                    );
                }
                std::fs::write(path.join("file"), "edited after changing subscriptions\n").unwrap();
                loop {
                    let outcome = next(&mut received).await;
                    if outcome.changes.worktree.is_some()
                        && !primary().await.unwrap().unwrap().snapshot().is_clean()
                    {
                        break;
                    }
                }
                drop(watcher);
                task.await
                    .expect("the monitor task finishes")
                    .expect("the monitor shuts down");
            });
        });
    }

    #[test]
    fn selection_keeps_unreadable_and_inaccessible_unarchived_worktrees() {
        use crate::backend::ops::tests::{agent_worktree, git, repo_with, target_origin_main};

        but_testsupport::isolated_app_data_dir(|| {
            let dir = repo_with("one\n");
            let path = dir.path();
            target_origin_main(path);
            let (outside, linked) = agent_worktree(path);
            crate::backend::apply(
                path,
                super::super::worktrees::SetArchived {
                    name: "agent".into(),
                    archived: false,
                },
            )
            .expect("the linked worktree can be made active");
            let repo = gix::open_opts(path, gix::open::Options::isolated())
                .expect("the main fixture repository can be opened");
            std::fs::write(path.join(".git/worktrees/agent/HEAD"), "invalid\n")
                .expect("the private HEAD can be made unreadable");
            git(
                path,
                &[
                    "worktree",
                    "lock",
                    linked.to_str().expect("the test path is UTF-8"),
                ],
            );
            for inaccessible in [false, true] {
                if inaccessible {
                    std::fs::rename(&linked, outside.path().join("temporarily-moved"))
                        .expect("the locked checkout can be made unavailable");
                }
                let selected = active_worktree_filter(&repo)
                    .expect("selection reads registration and archive state")
                    .expect("GPUI always selects explicit native coverage");
                assert!(
                    selected
                        .iter()
                        .any(|git_dir| git_dir.ends_with("worktrees/agent")),
                    "unreadable or unavailable worktrees remain selected for Gix recovery"
                );
            }
        });
    }

    #[test]
    fn index_and_ignore_invalidations_reload_only_files() {
        for changes in [
            Changes {
                index: true,
                ..Changes::default()
            },
            Changes {
                ignores: true,
                ..Changes::default()
            },
        ] {
            let mut events = Vec::new();
            forward(
                Outcome {
                    changes,
                    ..Outcome::default()
                },
                |change, checkout, paths| events.push((change, checkout, paths)),
            );
            assert_eq!(
                events,
                vec![(Change::Files, Checkout::Main, Vec::new())],
                "staging and ignore changes only need to reread checkout files"
            );
        }
    }

    #[test]
    fn references_and_index_preserve_both_invalidations() {
        let mut events = Vec::new();
        forward(
            Outcome {
                changes: Changes {
                    references: true,
                    index: true,
                    ..Changes::default()
                },
                ..Outcome::default()
            },
            |change, checkout, paths| events.push((change, checkout, paths)),
        );
        assert_eq!(
            events,
            vec![
                (Change::Commits, Checkout::Main, Vec::new()),
                (Change::Files, Checkout::Main, Vec::new())
            ],
            "a commit and simultaneous index update invalidate both repository views"
        );
    }

    #[test]
    fn metadata_flags_request_the_narrowest_reload() {
        for (changes, expected) in [
            (
                Changes {
                    references: true,
                    ..Changes::default()
                },
                Change::Commits,
            ),
            (
                Changes {
                    operations: true,
                    ..Changes::default()
                },
                Change::Commits,
            ),
            (
                Changes {
                    configuration: true,
                    ..Changes::default()
                },
                Change::Full,
            ),
            (
                Changes {
                    attributes: true,
                    ..Changes::default()
                },
                Change::Full,
            ),
            (
                Changes {
                    layout: true,
                    ..Changes::default()
                },
                Change::Full,
            ),
        ] {
            let mut events = Vec::new();
            forward(
                Outcome {
                    changes,
                    ..Outcome::default()
                },
                |change, checkout, paths| events.push((change, checkout, paths)),
            );
            assert_eq!(
                events,
                vec![(expected, Checkout::Main, Vec::new())],
                "metadata invalidations reread only the affected repository views"
            );
        }
    }

    #[test]
    fn broad_scopes_reload_without_file_activity() {
        for scope in [
            Scope::All,
            Scope::Paths(vec![PathChange {
                path: "dir".into(),
                kind: EventKind::Any,
                path_kind: PathKind::Directory,
            }]),
            Scope::Paths(vec![PathChange {
                path: "unknown".into(),
                kind: EventKind::Any,
                path_kind: PathKind::Any,
            }]),
        ] {
            let mut events = Vec::new();
            forward(
                Outcome {
                    changes: Changes {
                        worktree: Some(scope),
                        ..Changes::default()
                    },
                    ..Outcome::default()
                },
                |change, checkout, paths| {
                    events.push((change, checkout, paths));
                },
            );
            assert_eq!(
                events,
                vec![(Change::Files, Checkout::Main, Vec::new())],
                "broad invalidations reload the checkout without counting a directory as a save"
            );
        }
    }

    #[test]
    fn metadata_and_files_both_reach_the_reload_channel() {
        let mut events = Vec::new();
        forward(
            Outcome {
                changes: Changes {
                    references: true,
                    worktree: Some(Scope::Paths(vec![PathChange {
                        path: "file".into(),
                        kind: EventKind::Any,
                        path_kind: PathKind::File,
                    }])),
                    ..Changes::default()
                },
                ..Outcome::default()
            },
            |change, checkout, paths| events.push((change, checkout, paths)),
        );
        assert_eq!(
            events,
            vec![
                (Change::Commits, Checkout::Main, Vec::new()),
                (Change::Files, Checkout::Main, vec![Arc::from("file")])
            ],
            "commit reloads preserve simultaneous checkout invalidations and file activity"
        );
    }

    #[test]
    fn application_metadata_reloads_the_workspace_without_inventing_file_activity() {
        let mut events = Vec::new();
        forward(
            Outcome {
                additional_invalidations: vec![but_filemonitor::WORKSPACE],
                ..Outcome::default()
            },
            |change, checkout, paths| events.push((change, checkout, paths)),
        );
        assert_eq!(
            events,
            vec![(Change::Commits, Checkout::Main, Vec::new())],
            "application metadata is not a Git write"
        );
    }

    #[test]
    fn forge_mutations_request_a_poll_even_alongside_a_full_reload() {
        let mut events = Vec::new();
        forward(
            Outcome {
                additional_invalidations: vec![but_filemonitor::WORKSPACE, but_filemonitor::FORGE],
                ..Outcome::default()
            },
            |change, _, _| events.push(change),
        );
        assert_eq!(
            events,
            [Change::Forge],
            "publishing a review requests just one workspace reload"
        );
        events.clear();
        forward(
            Outcome {
                additional_invalidations: vec![but_filemonitor::FORGE],
                changes: Changes {
                    layout: true,
                    ..Default::default()
                },
                ..Outcome::default()
            },
            |change, _, _| events.push(change),
        );
        assert_eq!(
            events,
            [Change::Forge, Change::Full],
            "a workspace reload alone would only read the cache"
        );
    }

    #[test]
    fn primary_lifecycle_reloads_the_workspace() {
        use gix::notify::PrimaryChange;

        for primary in [
            PrimaryChange::Missing,
            PrimaryChange::Restored,
            PrimaryChange::Relocated {
                previous_git_dir: ".git".into(),
            },
        ] {
            let mut events = Vec::new();
            forward(
                Outcome {
                    primary: Some(primary),
                    ..Outcome::default()
                },
                |change, checkout, paths| events.push((change, checkout, paths)),
            );
            assert_eq!(events, vec![(Change::Full, Checkout::Main, Vec::new())]);
        }
    }

    #[test]
    fn worktree_lifecycle_and_changes_preserve_checkout_identity() {
        for kind in [
            WorktreeChange::Added,
            WorktreeChange::Moved {
                previous_worktree: "old".into(),
            },
            WorktreeChange::Removed,
        ] {
            let mut events = Vec::new();
            forward(
                Outcome {
                    other_worktrees: vec![WorktreeChanges {
                        registration: Some("linked".into()),
                        git_dir: ".git/worktrees/linked".into(),
                        worktree: "linked".into(),
                        kind,
                    }],
                    ..Outcome::default()
                },
                |change, checkout, paths| {
                    events.push((change, checkout, paths));
                },
            );
            assert_eq!(
                events,
                vec![(Change::Full, Checkout::Main, Vec::new())],
                "registration transitions require a fresh workspace listing"
            );
        }
        let mut events = Vec::new();
        forward(
            Outcome {
                other_worktrees: vec![
                    WorktreeChanges {
                        registration: Some("linked".into()),
                        git_dir: "resolved/metadata".into(),
                        worktree: "moved".into(),
                        kind: WorktreeChange::Changed(Changes::all_worktree()),
                    },
                    WorktreeChanges {
                        registration: None,
                        git_dir: "main/.git".into(),
                        worktree: "main".into(),
                        kind: WorktreeChange::Changed(Changes::all_worktree()),
                    },
                ],
                ..Outcome::default()
            },
            |change, checkout, paths| {
                events.push((change, checkout, paths));
            },
        );
        assert_eq!(
            events,
            vec![
                (Change::Files, Checkout::Linked("linked".into()), Vec::new()),
                (Change::Files, Checkout::Main, Vec::new()),
            ],
            "the registration, not the resolved directory name, identifies the checkout"
        );
    }
}

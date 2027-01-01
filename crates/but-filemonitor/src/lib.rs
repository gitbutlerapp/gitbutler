//! Repository invalidations and demand-driven status snapshots backed by Gix.
//!
//! Use [`spawn()`] if you only need events. For on-demand status, run one [`FileMonitor`]
//! per project and keep its request sender for as long as the project is open.
//!
//! # Example
//!
//! ```no_run
//! use but_filemonitor::{FileMonitor, Request, active_worktree_filter};
//! use gix::status::monitor::subscriptions::{CheckoutId, RefreshMode};
//! use tokio::sync::{mpsc, oneshot};
//!
//! # #[tokio::main(flavor = "current_thread")]
//! # async fn main() -> anyhow::Result<()> {
//! let repo = gix::open(".")?;
//! let monitor = FileMonitor::new(
//!     &repo,
//!     Default::default(),
//!     |_| Ok(Default::default()),
//!     active_worktree_filter,
//! )?;
//! let (requests, receiver) = mpsc::unbounded_channel();
//! let task = tokio::spawn(monitor.run(
//!     receiver,
//!     |outcome| println!("Changes: {:?}", outcome.changes),
//!     |checkout| println!("Retry status for {checkout:?}"),
//! ));
//!
//! // Pending applies changes to a cached snapshot or builds one if needed.
//! let (response, result) = oneshot::channel();
//! requests.send(Request::Snapshot {
//!     checkout: CheckoutId::Primary,
//!     refresh: RefreshMode::Pending,
//!     response,
//! })?;
//! let status = result.await??;
//! println!("Clean: {}", status.snapshot().is_clean());
//!
//! drop(requests); // Closing the last sender stops the monitor.
//! task.await??;
//! # Ok(())
//! # }
//! ```
#![deny(unsafe_code)]

use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    time::{Duration, Instant, SystemTime},
};

use anyhow::{Context as _, Result};
use but_project_handle::{COMMENTS_FILE, EDIT_MODE_FILE, ProjectSignal, process_sentinel_token};
use gix::{
    notify::{
        Changes, InvalidationId, InvalidationPath, Outcome, RepositoryMonitor, plumbing::WatchPool,
    },
    status::monitor::{
        Options, Refresh, Subscriptions,
        subscriptions::{CheckoutId, RefreshMode},
    },
};
use tokio::sync::{mpsc, oneshot};

mod events;

pub use events::{Checkout, Event, FileMonitorHandle, GitChanges, spawn};

/// Workspace metadata or branch order in the project database.
pub const WORKSPACE: InvalidationId = InvalidationId(1);
/// Active linked worktrees in the project database.
pub const WORKTREES: InvalidationId = InvalidationId(2);
/// Diff comments in project storage.
pub const COMMENTS: InvalidationId = InvalidationId(3);
/// The edit-mode session in project storage.
pub const EDIT_MODE: InvalidationId = InvalidationId(4);
/// Another process changed reviews on the forge. Refresh the listing early.
pub const FORGE: InvalidationId = InvalidationId(5);

/// Work requested by the application. Dropping every sender stops the monitor.
pub enum Request {
    /// Reconcile project-wide subscriptions before a load's snapshot requests.
    ReconcileSubscriptions,
    /// Keep status for these open panes even when clean. Release handles for panes that closed.
    /// Filesystem subscriptions continue independently.
    SetCheckouts(Vec<CheckoutId>),
    /// Read status for a pane or the navigator, retaining the handle if dirty or in use by a pane.
    Snapshot {
        /// The checkout whose status is requested.
        checkout: CheckoutId,
        /// Extra invalidation supplied by the caller.
        refresh: RefreshMode,
        /// Receives a snapshot that may include entry errors. Collection failures schedule a reload.
        response: oneshot::Sender<StatusResult>,
    },
}

pub type StatusResult = Result<Refresh>;
type Reply = (oneshot::Sender<StatusResult>, StatusResult);

/// A project monitor with on-demand status for its checkouts and GitButler's refresh signals.
///
/// Construct this off the UI thread, then run it on a Tokio runtime. Notification service
/// continues while status consumers are hidden; status refreshes run only on request.
pub struct FileMonitor<F> {
    repository: RepositoryMonitor,
    state: Project<F>,
}

struct Project<F> {
    selector: F,
    open_at: PathBuf,
    open_options: gix::open::Options,
    status_options: fn(&gix::Repository) -> Result<Options>,
    status: Subscriptions,
    checkouts: HashSet<CheckoutId>,
    reconcile: bool,
    retry: Option<SubscriptionRetry>,
    /// Modification time and size of each signal file when it was last reported, on Windows.
    signals: HashMap<PathBuf, Option<(SystemTime, u64)>>,
    forge: ForgeSignal,
}

struct SubscriptionRetry {
    at: Instant,
    block_service: bool,
}

impl<F> FileMonitor<F>
where
    F: FnMut(&gix::Repository) -> Result<Option<Vec<PathBuf>>> + Send + 'static,
{
    /// Resolve coverage and GitButler's signal paths, performing filesystem work.
    /// Coverage and timing use `notifications`. The selector supplies the worktree filter, and
    /// GitButler supplies the additional signal paths.
    /// Status options are read again for each requested checkout to follow submodule configuration.
    pub fn new(
        repo: &gix::Repository,
        notifications: gix::notify::Options,
        status_options: fn(&gix::Repository) -> Result<Options>,
        mut selector: F,
    ) -> Result<Self> {
        let options = repository_options(repo, selector(repo)?, notifications)?;
        let repository = repo.monitor(options)?;
        let layout = repository.layout();
        let state = Project {
            open_at: layout.worktree.as_ref().unwrap_or(&layout.git_dir).clone(),
            selector,
            open_options: repo.open_options().clone_without_trust(),
            status_options,
            status: Subscriptions::default(),
            checkouts: HashSet::new(),
            reconcile: false,
            retry: None,
            signals: HashMap::new(),
            forge: ForgeSignal::default(),
        };
        Ok(Self { repository, state })
    }

    /// Install watches before a caller's initial full read. That read covers the returned
    /// invalidations. Later changes are delivered by [`Self::run`].
    pub fn start(&mut self) -> Outcome {
        self.state.service(&mut self.repository, None).0
    }

    /// Drive native notifications and application requests until every sender is dropped.
    /// Watch repair belongs to Gix; the application must request status again after a failure.
    pub async fn run(
        self,
        requests: mpsc::UnboundedReceiver<Request>,
        on_change: impl FnMut(Outcome),
        on_status_retry: impl FnMut(CheckoutId),
    ) -> Result<()> {
        self.run_with(
            requests,
            |_, outcome| outcome,
            on_change,
            on_status_retry,
            Duration::ZERO,
        )
        .await
    }

    async fn run_with<T: Send + 'static>(
        self,
        mut requests: mpsc::UnboundedReceiver<Request>,
        process: impl FnMut(&RepositoryMonitor, Outcome) -> T + Send + 'static,
        mut on_change: impl FnMut(T),
        mut on_status_retry: impl FnMut(CheckoutId),
        debounce: Duration,
    ) -> Result<()> {
        let mut idle = self.repository.into_async((self.state, process));
        let mut request = None;
        loop {
            let (next, (outcome, reply)) = idle
                .with_blocking(move |repository, (state, process)| {
                    let (outcome, reply) = state.service(repository, request);
                    (process(repository, outcome), reply)
                })
                .await
                .context("servicing GitButler's repository monitor")?;
            idle = next;
            on_change(outcome);
            if let Some((response, result)) = reply {
                response.send(result).ok();
            }
            let state = &idle.state().0;
            request = None;
            if state.reconcile && state.retry.is_none() && !idle.monitor().is_primary_missing() {
                continue;
            }
            tokio::select! {
                received = requests.recv() => match received {
                    Some(next) => request = Some(next),
                    None => break,
                },
                _ = wait_until(state.retry.as_ref().map(|retry| retry.at)) => {},
                _ = wait_until(state.status.next_retry()) => {
                    for checkout in idle.state_mut().0.status.take_due_retries(Instant::now()) {
                        on_status_retry(checkout);
                    }
                }
                _ = async {
                    idle.monitor().ready_with_status_async(state.status.handles()).await;
                    if !debounce.is_zero() {
                        tokio::time::sleep(debounce).await;
                    }
                }, if !state.blocked() => {},
            }
        }
        idle.shutdown()
            .await
            .context("shutting down GitButler's repository monitor")
    }
}

impl<F> Project<F>
where
    F: FnMut(&gix::Repository) -> Result<Option<Vec<PathBuf>>>,
{
    fn blocked(&self) -> bool {
        self.retry.as_ref().is_some_and(|retry| retry.block_service)
    }

    fn service(
        &mut self,
        repository: &mut RepositoryMonitor,
        request: Option<Request>,
    ) -> (Outcome, Option<Reply>) {
        let pool = repository.options().watch_pool.clone();
        let removals = pool.as_ref().map(WatchPool::defer_removals);
        match &request {
            Some(Request::SetCheckouts(selected)) => {
                let next: HashSet<_> = selected.iter().cloned().collect();
                for closed in self.checkouts.difference(&next) {
                    self.status.remove(closed);
                }
                self.checkouts = next;
            }
            Some(Request::ReconcileSubscriptions) => {
                self.reconcile = true;
                self.retry = None;
            }
            _ => {}
        }
        let mut outcome = self.service_repository(repository);
        // Windows reports a folder when files in it come and go, and Gix takes that as a change to
        // every signal below it. The database is one of those files, so a reload would cause the next.
        if cfg!(windows) {
            let paths = &repository.options().additional_paths;
            outcome.additional_invalidations.retain(|id| {
                let Some(signal) = paths.iter().find(|signal| signal.id == *id) else {
                    return true;
                };
                let now = events::stamp(&signal.path);
                self.signals.insert(signal.path.clone(), now) != Some(now)
            });
        }
        if outcome.primary.is_some() {
            self.reconcile = true;
            self.retry = None;
        }
        self.reconcile |= outcome.changes.configuration
            || outcome.changes.layout
            || outcome.additional_invalidations.contains(&WORKTREES);
        if outcome.additional_invalidations.contains(&FORGE) && !self.forge.changed(repository) {
            outcome.additional_invalidations.retain(|id| *id != FORGE);
        }
        drop(removals);

        if let Some(Request::Snapshot {
            checkout,
            refresh,
            response,
        }) = request
            && !response.is_closed()
        {
            let result = self.snapshot(repository, &checkout, refresh, &response);
            outcome.coverage = repository.coverage_with_status(self.status.handles());
            return (outcome, Some((response, result)));
        }
        (outcome, None)
    }

    fn service_repository(&mut self, repository: &mut RepositoryMonitor) -> Outcome {
        let open = || gix::open_opts(&self.open_at, self.open_options.clone_without_trust());
        let mut reopened = None;
        let mut error = None;
        if self.reconcile
            && !repository.is_primary_missing()
            && self
                .retry
                .as_ref()
                .is_none_or(|retry| retry.at <= Instant::now())
        {
            let prepared = (|| -> Result<()> {
                let repo = reopened.insert(open()?);
                let options = repository_options(repo, (self.selector)(repo)?, Default::default())?;
                repository
                    .update_subscriptions(options.worktree_filter, options.additional_paths)?;
                Ok(())
            })();
            match prepared {
                Ok(()) => {
                    self.reconcile = false;
                    self.retry = None;
                }
                Err(err) => {
                    error = Some(gix::Error::from_boxed(err.into_boxed_dyn_error()));
                    self.retry = Some(SubscriptionRetry {
                        at: Instant::now() + repository.options().retry_interval,
                        // A missing repository needs native service to rediscover it. A failed
                        // selection must not open an index that may have been archived.
                        block_service: reopened.is_some(),
                    });
                }
            }
        }
        let mut outcome = if self.blocked() {
            Outcome {
                coverage: repository.coverage_with_status(self.status.handles()),
                ..Outcome::default()
            }
        } else {
            self.status.service(repository, Instant::now(), || {
                reopened.take().map_or_else(open, Ok)
            })
        };
        outcome.errors.extend(error);
        outcome
    }

    fn snapshot(
        &mut self,
        repository: &RepositoryMonitor,
        checkout: &CheckoutId,
        refresh: RefreshMode,
        response: &oneshot::Sender<StatusResult>,
    ) -> StatusResult {
        if let Some(retry) = &self.retry {
            self.status.defer(checkout, refresh, retry.at);
            anyhow::bail!("status refresh waits for subscription selection to recover");
        }
        let result = self.status.refresh(
            repository,
            checkout,
            refresh,
            |repo| {
                (self.status_options)(repo)
                    .map_err(|err| gix::Error::from_boxed(err.into_boxed_dyn_error()))
            },
            || response.is_closed(),
        )?;
        if !self.checkouts.contains(checkout) && result.snapshot().is_clean() {
            self.status.remove(checkout);
        }
        Ok(result)
    }
}

async fn wait_until(deadline: Option<Instant>) {
    match deadline {
        Some(at) => tokio::time::sleep_until(at.into()).await,
        None => std::future::pending().await,
    }
}

/// Unlike a local re-read, a forge request costs network access. Gix reports all
/// dependencies on startup, reconfiguration and recovery, not just actual writes.
#[derive(Default)]
struct ForgeSignal {
    path: PathBuf,
    token: Option<String>,
}

impl ForgeSignal {
    fn changed(&mut self, repository: &RepositoryMonitor) -> bool {
        let Some(watch) = repository
            .options()
            .additional_paths
            .iter()
            .find(|watch| watch.id == FORGE)
        else {
            return false;
        };
        let token = std::fs::read_to_string(&watch.path).ok();
        if self.path != watch.path {
            self.path.clone_from(&watch.path);
            self.token = token;
            return false;
        }
        if self.token == token {
            return false;
        }
        self.token = token;
        self.token
            .as_deref()
            .and_then(|value| value.split_once(':'))
            .is_some_and(|(pid, nonce)| !nonce.is_empty() && pid != process_sentinel_token())
    }
}

fn repository_options(
    repo: &gix::Repository,
    mut worktree_filter: Option<Vec<PathBuf>>,
    options: gix::notify::Options,
) -> Result<gix::notify::Options> {
    let storage = but_project_handle::gitbutler_storage_path(repo)?;
    if let Some(paths) = &mut worktree_filter {
        paths.sort();
        paths.dedup();
    }
    Ok(gix::notify::Options {
        all_worktrees: true,
        worktree_filter,
        additional_paths: [
            (WORKSPACE, ProjectSignal::Workspace.file_name()),
            (WORKTREES, ProjectSignal::Worktrees.file_name()),
            (COMMENTS, COMMENTS_FILE),
            (EDIT_MODE, EDIT_MODE_FILE),
            (FORGE, ProjectSignal::Forge.file_name()),
        ]
        .into_iter()
        .map(|(id, name)| InvalidationPath {
            id,
            path: storage.join(name),
            changes: Changes::default(),
        })
        .collect(),
        ..options
    })
}

/// Return the Git directories of unarchived linked worktrees for [`FileMonitor`],
/// including those whose checkouts are unavailable.
pub fn active_worktree_filter(repo: &gix::Repository) -> Result<Option<Vec<PathBuf>>> {
    let mut db =
        but_db::DbHandle::new_in_directory(but_project_handle::gitbutler_storage_path(repo)?)?;
    Ok(Some(but_db::worktrees::active_worktree_git_dirs(
        repo, &mut db,
    )?))
}

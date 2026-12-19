//! Repository invalidations and demand-driven status snapshots backed by Gix.
#![deny(unsafe_code)]

use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    time::Instant,
};

use anyhow::{Context as _, Result};
use gix::{
    notify::{Changes, InvalidationPath, Outcome, RepositoryMonitor, plumbing::WatchPool},
    status::{
        WorktreeStatusHandle,
        monitor::{Options, Refresh},
    },
};
use tokio::sync::{mpsc, oneshot};

/// A checkout's identity across changes to its Git directory.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub enum CheckoutId {
    /// The checkout that started the monitor.
    Primary,
    /// An additional checkout's Git worktree ID.
    Linked(gix::bstr::BString),
}

/// Work requested by the application. Dropping every sender stops the monitor.
pub enum Request {
    /// Reconcile subscriptions before rescanning all selected checkouts.
    Rescan,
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
        refresh: StatusRefresh,
        /// Receives a snapshot that may include entry errors, or a failed collection and its retry deadline.
        response: oneshot::Sender<StatusResult>,
    },
    /// Ask for a reload when a failed read can be retried. A new snapshot request supersedes it.
    RetryStatus { checkout: CheckoutId, at: Instant },
}

pub type StatusResult = Result<Refresh, StatusFailure>;

#[derive(Debug)]
pub struct StatusFailure {
    pub error: anyhow::Error,
    /// `None` while the primary checkout is missing. Its return will invalidate the workspace.
    pub retry_at: Option<Instant>,
}

/// How to refresh a snapshot in addition to consuming pending filesystem notifications.
pub enum StatusRefresh {
    /// Use the invalidations collected by the monitor.
    Pending,
    /// Include changes known to the caller.
    Scoped(Changes),
    /// Invalidate the entire snapshot for this checkout.
    Full,
}

/// A project monitor with on-demand status for its checkouts and GitButler's refresh signals.
///
/// Construct this off the UI thread, then run it on a Tokio runtime. Notification service
/// continues while status consumers are hidden; status refreshes run only on request.
pub struct FileMonitor<F> {
    repository: RepositoryMonitor,
    selector: F,
    open_options: gix::open::Options,
    status_options: fn(&gix::Repository) -> Result<Options>,
}

struct IdleMonitor {
    monitors: Option<Monitors>,
    runtime: tokio::runtime::Handle,
}

struct Monitors {
    repository: RepositoryMonitor,
    status: HashMap<CheckoutId, WorktreeStatusHandle>,
}

impl Monitors {
    fn shutdown(self) {
        // Release checkout, metadata and submodule subscriptions in one physical update.
        let pool = self.repository.options().watch_pool.clone();
        let _removals = pool.as_ref().map(WatchPool::defer_removals);
        drop(self);
    }
}

struct SubscriptionRetry {
    at: Instant,
    block_service: bool,
}

impl Drop for IdleMonitor {
    fn drop(&mut self) {
        if let Some(monitors) = self.monitors.take() {
            // Cancellation must not join native watcher threads on the executor.
            self.runtime.spawn_blocking(move || monitors.shutdown());
        }
    }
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
        Ok(Self {
            repository: repo.monitor(options)?,
            selector,
            open_options: repo.open_options().clone_without_trust(),
            status_options,
        })
    }

    /// Establish coverage and monitor until every request sender is dropped.
    /// Every outcome is forwarded whole, including simultaneous errors and invalidations.
    /// A status retry asks the application to reload a checkout when it needs the snapshot again.
    /// Filesystem work and native teardown remain on Tokio blocking workers.
    pub async fn run(
        self,
        mut requests: mpsc::UnboundedReceiver<Request>,
        mut on_change: impl FnMut(Outcome),
        mut on_status_retry: impl FnMut(CheckoutId),
    ) -> Result<()> {
        let Self {
            repository,
            mut selector,
            open_options,
            status_options,
        } = self;
        let layout = repository.layout();
        let open_at = layout.worktree.as_ref().unwrap_or(&layout.git_dir).clone();
        let retry_interval = repository.options().retry_interval;
        let mut refresh_options = false;
        let mut rescan = false;
        let mut retry: Option<SubscriptionRetry> = None;
        let mut request = None;
        let mut checkouts = HashSet::new();
        let mut status_retries = HashMap::new();
        let mut idle = IdleMonitor {
            monitors: Some(Monitors {
                repository,
                status: HashMap::new(),
            }),
            runtime: tokio::runtime::Handle::current(),
        };

        'watch: loop {
            let open_at = open_at.clone();
            let open_options = open_options.clone_without_trust();
            let mut work = idle;
            let (next, outcome, response) = tokio::task::spawn_blocking(move || {
                let open = || gix::open_opts(&open_at, open_options.clone_without_trust());
                let monitors = work
                    .monitors
                    .as_mut()
                    .expect("the worker owns the monitors");
                let project = &mut monitors.repository;
                // A layout or archive change can retire many checkouts in one pass.
                // Flush the batch before collecting status or waiting for native events.
                let pool = project.options().watch_pool.clone();
                let removals = pool.as_ref().map(WatchPool::defer_removals);
                if let Some(Request::SetCheckouts(selected)) = &request {
                    let next: HashSet<_> = selected.iter().cloned().collect();
                    monitors.status.retain(|checkout, _| {
                        !checkouts.contains(checkout) || next.contains(checkout)
                    });
                    checkouts = next;
                }
                let mut preparation_error = None;
                let mut reopened = None;
                if refresh_options
                    && !project.is_primary_missing()
                    && retry
                        .as_ref()
                        .is_none_or(|retry| retry.at <= Instant::now())
                {
                    let prepared = match open() {
                        Ok(repo) => {
                            let prepared = (|| -> Result<()> {
                                let next = repository_options(
                                    &repo,
                                    selector(&repo)?,
                                    Default::default(),
                                )?;
                                project.update_subscriptions(
                                    next.worktree_filter,
                                    next.additional_paths,
                                )?;
                                Ok(())
                            })();
                            reopened = Some(repo);
                            prepared.map_err(|error| {
                                (gix::Error::from_boxed(error.into_boxed_dyn_error()), true)
                            })
                        }
                        // The monitor must still service native events and rediscover the checkout.
                        Err(error) => Err((error, false)),
                    };
                    match prepared {
                        Ok(()) => {
                            refresh_options = false;
                            retry = None;
                        }
                        Err((error, block_service)) => {
                            preparation_error = Some(error);
                            retry = Some(SubscriptionRetry {
                                at: Instant::now() + retry_interval,
                                block_service,
                            });
                        }
                    }
                }
                // Excluded indexes must not be opened by a rescan before selection is updated.
                let blocked = retry.as_ref().is_some_and(|retry| retry.block_service);
                let mut outcome = if blocked {
                    Outcome::default()
                } else {
                    if rescan && !refresh_options {
                        project.rescan();
                        for handle in monitors.status.values_mut() {
                            handle.rescan();
                        }
                        rescan = false;
                    }
                    project.service_with_status(
                        Instant::now(),
                        || reopened.take().map_or_else(open, Ok),
                        monitors.status.values_mut(),
                    )
                };
                outcome.errors.extend(preparation_error);
                if outcome.primary.is_some() {
                    refresh_options = true;
                    retry = None;
                }
                refresh_options |= outcome.changes.configuration || outcome.changes.layout;
                monitors.status.retain(|_, handle| !handle.is_closed());
                drop(removals);
                let response = match request {
                    Some(Request::Snapshot {
                        checkout,
                        refresh,
                        response,
                    }) if !response.is_closed() => {
                        // Keep the requested invalidations if opening the checkout fails before
                        // refresh can run. A new handle always starts with a full scan.
                        if let Some(handle) = monitors.status.get_mut(&checkout) {
                            match refresh {
                                StatusRefresh::Pending => {}
                                StatusRefresh::Scoped(changes) => {
                                    handle.invalidate_changes(&changes)
                                }
                                StatusRefresh::Full => handle.invalidate(),
                            }
                        }
                        let mut retry_at = retry.as_ref().map(|retry| retry.at);
                        let snapshot = (|| -> Result<Refresh> {
                            anyhow::ensure!(
                                !project.is_primary_missing(),
                                "the primary Git directory is missing"
                            );
                            anyhow::ensure!(
                                retry.is_none(),
                                "status refresh waits for subscription selection to recover"
                            );
                            let layout = match &checkout {
                                CheckoutId::Primary => project.layout(),
                                CheckoutId::Linked(id) => {
                                    project.worktree_by_id(Some(id.as_ref()))?.with_context(
                                        || format!("linked worktree {id:?} is not monitored"),
                                    )?
                                }
                            };
                            let repo = project.open_worktree(&layout.git_dir)?;
                            let status_options = status_options(&repo)?;
                            let handle = match monitors.status.entry(checkout.clone()) {
                                std::collections::hash_map::Entry::Occupied(entry) => {
                                    let handle = entry.into_mut();
                                    handle.set_options(status_options);
                                    handle
                                }
                                std::collections::hash_map::Entry::Vacant(entry) => {
                                    entry.insert(project.worktree_status(&repo, status_options)?)
                                }
                            };
                            let result = handle
                                .refresh(&repo, || response.is_closed())
                                .map_err(anyhow::Error::from);
                            retry_at = handle.refresh_failure().map(|failure| failure.retry_at);
                            if !checkouts.contains(&checkout)
                                && handle
                                    .snapshot()
                                    .is_none_or(gix::status::monitor::Snapshot::is_clean)
                            {
                                monitors.status.remove(&checkout);
                            }
                            result
                        })()
                        .map_err(|error| StatusFailure {
                            error,
                            retry_at: (!project.is_primary_missing()).then(|| {
                                let now = Instant::now();
                                retry_at
                                    .filter(|at| *at > now)
                                    .unwrap_or(now + retry_interval)
                            }),
                        });
                        Some((response, snapshot))
                    }
                    _ => None,
                };
                if response.is_some() || blocked {
                    outcome.coverage = project.coverage_with_status(monitors.status.values());
                }
                (
                    (work, selector, refresh_options, rescan, retry, checkouts),
                    outcome,
                    response,
                )
            })
            .await
            .context("servicing GitButler's repository monitor")?;
            (idle, selector, refresh_options, rescan, retry, checkouts) = next;
            request = None;
            if outcome.primary.is_some() {
                status_retries.clear();
            }
            on_change(outcome);
            if let Some((response, snapshot)) = response {
                response.send(snapshot).ok();
            }
            let monitors = idle
                .monitors
                .as_ref()
                .context("service returns the monitors")?;
            if refresh_options && retry.is_none() && !monitors.repository.is_primary_missing() {
                continue;
            }
            loop {
                let status_retry = status_retries.values().copied().min();
                tokio::select! {
                    biased;
                    received = requests.recv() => match received {
                        Some(Request::RetryStatus { checkout, at }) => {
                            if !monitors.repository.is_primary_missing() {
                                status_retries.insert(checkout, at);
                            }
                        }
                        Some(next) => {
                            if matches!(&next, Request::Rescan | Request::ReconcileSubscriptions) {
                                refresh_options = true;
                                retry = None;
                            }
                            if let Request::Snapshot { checkout, .. } = &next {
                                status_retries.remove(checkout);
                            }
                            rescan |= matches!(&next, Request::Rescan);
                            request = Some(next);
                            break;
                        }
                        None => break 'watch,
                    },
                    _ = wait_until(retry.as_ref().map(|retry| retry.at)) => break,
                    _ = wait_until(status_retry) => {
                        let now = Instant::now();
                        status_retries.retain(|checkout, at| {
                            if *at > now {
                                return true;
                            }
                            on_status_retry(checkout.clone());
                            false
                        });
                    }
                    _ = monitors.repository.ready_with_status_async(monitors.status.values()),
                        if retry.as_ref().is_none_or(|retry| !retry.block_service) => break,
                }
            }
        }
        if let Some(monitors) = idle.monitors.take() {
            tokio::task::spawn_blocking(move || monitors.shutdown())
                .await
                .context("shutting down GitButler's repository monitor")?;
        }
        Ok(())
    }
}

async fn wait_until(deadline: Option<Instant>) {
    match deadline {
        Some(at) => tokio::time::sleep_until(at.into()).await,
        None => std::future::pending().await,
    }
}

fn repository_options(
    repo: &gix::Repository,
    mut worktree_filter: Option<Vec<PathBuf>>,
    options: gix::notify::Options,
) -> Result<gix::notify::Options> {
    let sentinel = Path::new(but_project_handle::REFRESH_SENTINEL_PATH)
        .file_name()
        .context("Refresh sentinel has a filename")?;
    if let Some(paths) = &mut worktree_filter {
        paths.sort();
        paths.dedup();
    }
    let full = Changes {
        references: true,
        layout: true,
        ..Changes::default()
    };
    Ok(gix::notify::Options {
        all_worktrees: true,
        worktree_filter,
        additional_paths: vec![
            InvalidationPath {
                path: but_project_handle::gitbutler_storage_path(repo)?.join(sentinel),
                changes: full.clone(),
            },
            InvalidationPath {
                path: repo.git_dir().join("GB_FLUSH"),
                changes: full,
            },
            InvalidationPath {
                path: repo.git_dir().join("logs/HEAD"),
                changes: Changes {
                    references: true,
                    ..Changes::default()
                },
            },
        ],
        ..options
    })
}

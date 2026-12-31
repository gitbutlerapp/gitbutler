use std::{
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, SystemTime},
};

use anyhow::Result;
use but_ctx::Context;
use but_project_handle::process_sentinel_token;
use gix::{
    bstr::BString,
    notify::{Changes, Outcome, RepositoryMonitor, Scope, WorktreeChange},
};
use tokio::sync::mpsc;

use crate::{
    COMMENTS, EDIT_MODE, FORGE, FileMonitor, Request, WORKSPACE, WORKTREES, active_worktree_filter,
};

/// The checkout whose state needs to be refreshed.
#[derive(Debug)]
pub enum Checkout {
    /// The primary checkout the monitor was started from.
    Main,
    /// A linked worktree identified by its Git registration name (`<id>` in `.git/worktrees/<id>`),
    /// not its checkout path or branch name.
    Linked(BString),
}

/// An invalidation for the repository or one of its checkouts.
#[derive(Debug)]
pub enum Event {
    /// The primary checkout's HEAD or fetch state, or shared workspace metadata, may have changed.
    Git(GitChanges),
    /// Paths and their descendants are checkout-relative. Empty means refresh the entire checkout.
    Worktree(Checkout, Vec<PathBuf>),
}

/// Metadata invalidations used by the desktop clients and TUI.
#[derive(Debug, Default)]
pub struct GitChanges {
    /// HEAD or its associated edit-mode metadata needs to be read again.
    pub head: bool,
    /// The new commit when the primary checkout's HEAD moved.
    pub head_commit: Option<gix::ObjectId>,
    /// A fetch wrote FETCH_HEAD in the primary checkout.
    pub fetch: bool,
    /// Refs, Git operations, worktree registrations or GitButler metadata may have changed.
    pub workspace: bool,
    /// Another client changed reviews on the forge.
    pub forge: bool,
}

/// Drop this handle to stop watching.
pub struct FileMonitorHandle {
    _requests: mpsc::UnboundedSender<Request>,
}

/// Watch the primary checkout and its active linked worktrees on the current Tokio runtime.
/// Keep the handle alive and consume events until the receiver closes. Clients that need
/// computed diffs and hunk assignments can use the gitbutler-watcher adapter.
pub fn spawn(ctx: &Context) -> Result<(FileMonitorHandle, mpsc::UnboundedReceiver<Event>)> {
    let repo = ctx.repo.get()?;
    let listed = Arc::new(AtomicBool::new(false));
    let was_listed = listed.clone();
    let monitor = FileMonitor::new(
        &repo,
        gix::notify::Options {
            watch_pool: Some(Default::default()),
            // Every batch makes the clients compute a full diff, so send one at most this often
            // while a build or an agent keeps writing files. The first after a quiet spell isn't held.
            worktree_batch_interval: Duration::from_secs(1),
            ..Default::default()
        },
        |_| Ok(Default::default()),
        // A project opens even if its database can't be read, as when it's locked. Until it can
        // be, only the main checkout is watched.
        move |repo| match active_worktree_filter(repo) {
            Err(err) if !was_listed.load(Ordering::Relaxed) => {
                tracing::warn!(?err, "couldn't list linked worktrees to watch");
                Ok(Some(Vec::new()))
            }
            filter => {
                was_listed.store(true, Ordering::Relaxed);
                filter
            }
        },
    )?;
    let (out, events) = mpsc::unbounded_channel();
    let mut state = State::new(&repo, out.clone());
    let (requests, requested) = mpsc::unbounded_channel();
    // Nothing reports that the database can be read again, so keep trying until it can. A locked
    // one takes seconds to fail, so try outside the monitor, where that would hold back events.
    let retry = requests.downgrade();
    let sync_repo = repo.clone().into_sync();
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(5)).await;
            if listed.load(Ordering::Relaxed) {
                return;
            }
            let repo = sync_repo.clone();
            let readable = tokio::task::spawn_blocking(move || {
                active_worktree_filter(&repo.to_thread_local()).is_ok()
            });
            let readable = readable.await.unwrap_or(false);
            let Some(requests) = retry.upgrade() else {
                return;
            };
            if readable {
                requests.send(Request::ReconcileSubscriptions).ok();
            }
        }
    });
    tokio::spawn(async move {
        tokio::select! {
            result = monitor.run_with(
                requested,
                move |monitor, outcome| state.publish(monitor, outcome),
                |()| {},
                |_| {},
                Duration::from_millis(100),
            ) => {
                if let Err(err) = result {
                    tracing::warn!(%err, "file monitor stopped");
                }
            }
            _ = out.closed() => {}
        }
    });
    Ok((
        FileMonitorHandle {
            _requests: requests,
        },
        events,
    ))
}

struct State {
    head: Option<(Option<gix::refs::FullName>, Option<gix::ObjectId>)>,
    fetch_stamp: Option<(SystemTime, u64)>,
    out: mpsc::UnboundedSender<Event>,
}

impl State {
    fn new(repo: &gix::Repository, out: mpsc::UnboundedSender<Event>) -> Self {
        Self {
            head: head(repo).ok(),
            fetch_stamp: stamp(&repo.git_dir().join("FETCH_HEAD")),
            out,
        }
    }

    fn publish(&mut self, monitor: &RepositoryMonitor, outcome: Outcome) {
        for err in outcome.errors {
            tracing::warn!(%err, "repository watch error");
        }
        if monitor.is_primary_missing() {
            return;
        }

        let changes = outcome.changes;
        let mut git = GitChanges {
            workspace: changes.references || outcome.primary.is_some(),
            ..Default::default()
        };
        if git.workspace {
            let fetch = stamp(&monitor.layout().git_dir.join("FETCH_HEAD"));
            git.fetch = fetch.is_some() && self.fetch_stamp != fetch;
            self.fetch_stamp = fetch;
            match monitor
                .open_worktree(&monitor.layout().git_dir)
                .and_then(|repo| head(&repo))
            {
                Ok((name, id)) => {
                    git.head = self.head.as_ref().is_none_or(|(old, _)| *old != name);
                    git.head_commit =
                        id.filter(|id| self.head.as_ref().and_then(|(_, old)| *old) != Some(*id));
                    self.head = Some((name, id));
                }
                Err(err) => tracing::debug!(%err, "could not resolve watched HEAD"),
            }
        }
        let ids = &outcome.additional_invalidations;
        // The desktop receives the operating mode together with HEAD, but the
        // session file may arrive in a different batch from the branch switch.
        git.head |= ids.contains(&EDIT_MODE);
        git.forge = ids.contains(&FORGE);
        git.workspace |= changes.operations
            || changes.layout
            || changes.configuration
            || git.forge
            || ids.contains(&COMMENTS)
            || ids.contains(&EDIT_MODE);
        // Reconciliation has already seen our own archive changes. Only suppress
        // the corresponding UI echo, never a simultaneous external invalidation.
        if !git.workspace && !ids.is_empty() {
            git.workspace = monitor.options().additional_paths.iter().any(|watch| {
                matches!(watch.id, WORKSPACE | WORKTREES)
                    && ids.contains(&watch.id)
                    && fs::read_to_string(&watch.path)
                        .map_or(true, |contents| contents.trim() != process_sentinel_token())
            });
        }
        git.workspace |= outcome
            .other_worktrees
            .iter()
            .any(|worktree| match &worktree.kind {
                WorktreeChange::Changed(changes) => {
                    changes.references
                        || changes.layout
                        || changes.operations
                        || changes.configuration
                }
                WorktreeChange::Added | WorktreeChange::Moved { .. } | WorktreeChange::Removed => {
                    true
                }
            });
        if git.workspace || git.fetch || git.head || git.head_commit.is_some() {
            let _ = self.out.send(Event::Git(git));
        }
        publish_worktree(&self.out, Checkout::Main, changes);

        for worktree in outcome.other_worktrees {
            let Ok(Some(name)) = worktree.worktree_id() else {
                continue;
            };
            let checkout = Checkout::Linked(name.to_owned());
            let changes = match worktree.kind {
                WorktreeChange::Changed(changes) => changes,
                // Gix requires a fresh baseline when it installs or replaces checkout watches.
                WorktreeChange::Added | WorktreeChange::Moved { .. } => Changes::all_worktree(),
                WorktreeChange::Removed => continue,
            };
            publish_worktree(&self.out, checkout, changes);
        }
    }
}

fn publish_worktree(out: &mpsc::UnboundedSender<Event>, checkout: Checkout, changes: Changes) {
    let refresh_all = changes.index || changes.ignores || changes.attributes;
    let paths = match (changes.worktree, refresh_all) {
        (Some(Scope::Paths(paths)), false) => paths
            .into_iter()
            .map(|change| gix::path::from_bstring(change.path))
            .collect::<Result<Vec<_>, _>>()
            .unwrap_or_default(),
        (Some(Scope::All), _) | (_, true) => Vec::new(),
        (None, false) => return,
    };
    let _ = out.send(Event::Worktree(checkout, paths));
}

fn head(
    repo: &gix::Repository,
) -> gix::Result<(Option<gix::refs::FullName>, Option<gix::ObjectId>)> {
    let head = repo.head()?;
    Ok((
        head.referent_name().map(ToOwned::to_owned),
        head.id().map(|id| id.detach()),
    ))
}

pub(crate) fn stamp(path: &Path) -> Option<(SystemTime, u64)> {
    let metadata = path.metadata().ok()?;
    Some((metadata.modified().ok()?, metadata.len()))
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;

//! File watching, so the UI follows changes made by editors, agents and other GitButler clients.

use std::{
    path::PathBuf,
    sync::Arc,
};

use anyhow::Result;
use bstr::ByteSlice as _;
use gix::notify::{Changes, Outcome, Scope, WorktreeChange, plumbing::PathKind};
use tokio::sync::mpsc;

use super::{Checkout, Project, open, runtime};

/// The repository information a watcher invalidates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    /// Repository settings, layout and all workspace views.
    Full,
    /// References and Git operation state.
    Commits,
    /// Uncommitted files of one checkout.
    Files,
}

/// Keeps a project's watcher alive; dropping it stops watching.
pub struct Watcher {
    rescans: mpsc::UnboundedSender<()>,
}

impl Watcher {
    /// Reconcile all monitored checkouts after an explicit refresh.
    /// Return whether the monitor is still running.
    pub fn rescan(&self) -> bool {
        self.rescans.send(()).is_ok()
    }
}

/// Signal changes on a background task, identifying the checkout and individual file activity.
/// Metadata and broad worktree invalidations reload through the app's existing change channel.
pub fn watch(
    project: &Project,
    on_change: impl Fn(Change, Checkout, Vec<Arc<str>>) + Send + Sync + 'static,
) -> Result<Watcher> {
    let ctx = open(&project.path)?;
    let monitor = but_filemonitor::FileMonitor::new(&*ctx.repo.get()?, worktree_filter)?;
    let (rescans, requested) = mpsc::unbounded_channel();
    runtime().spawn(async move {
        if let Err(err) = monitor
            .run(requested, move |outcome| {
                tracing::debug!(
                    received = outcome.statistics.received,
                    rescans = outcome.statistics.rescans,
                    added = outcome.statistics.added,
                    removed = outcome.statistics.removed,
                    primary = ?outcome.primary,
                    coverage = ?outcome.coverage,
                    "file watcher outcome"
                );
                for err in &outcome.errors {
                    tracing::warn!(?err, "file watcher reported an error");
                }
                forward(outcome, &on_change);
            })
            .await
        {
            tracing::warn!(?err, "file watcher stopped");
        }
    });
    Ok(Watcher { rescans })
}

fn worktree_filter(repo: &gix::Repository) -> Result<Option<Vec<PathBuf>>> {
    Ok(Some(but_ctx::worktrees::active_worktree_git_dirs(repo)?))
}

fn forward(outcome: Outcome, mut on_change: impl FnMut(Change, Checkout, Vec<Arc<str>>)) {
    let mut changes = outcome.changes;
    changes.layout |= outcome.primary.is_some();
    forward_changes(changes, Checkout::Main, &mut on_change);
    for worktree in outcome.other_worktrees {
        let checkout = worktree
            .worktree_id()
            .map(|id| id.map_or(Checkout::Main, |id| Checkout::Linked(id.to_owned())));
        match worktree.kind {
            WorktreeChange::Added | WorktreeChange::Moved { .. } | WorktreeChange::Removed => {
                on_change(Change::Full, Checkout::Main, Vec::new());
            }
            WorktreeChange::Changed(changes) => match checkout {
                Ok(checkout) => forward_changes(changes, checkout, &mut on_change),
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
    on_change: &mut impl FnMut(Change, Checkout, Vec<Arc<str>>),
) {
    if changes.configuration || changes.attributes || changes.layout {
        on_change(Change::Full, checkout.clone(), Vec::new());
    } else if changes.references || changes.operations {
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
    use gix::notify::{PathChange, WorktreeChanges, plumbing::EventKind};

    use super::*;

    #[test]
    fn native_coverage_excludes_archived_broken_worktrees_and_recovers_after_unarchive() {
        use crate::backend::ops::tests::{agent_worktree, repo_with, target_origin_main};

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
            let monitor = but_filemonitor::FileMonitor::new(&repo, worktree_filter)
            .expect("the primary monitor can be constructed");
            runtime().block_on(async {
                let (rescans, requested) = mpsc::unbounded_channel();
                let (events, mut received) = mpsc::unbounded_channel();
                let task = runtime().spawn(monitor.run(requested, move |outcome| {
                    events.send(outcome).ok();
                }));
                let initial =
                    tokio::time::timeout(std::time::Duration::from_secs(10), received.recv())
                        .await
                        .expect("initial coverage is established")
                        .expect("initial coverage emits an outcome");
                assert!(
                    initial.errors.is_empty(),
                    "an archived index is never opened: {:?}",
                    initial.errors
                );
                assert!(
                    initial.other_worktrees.is_empty(),
                    "archived worktrees receive no private or checkout coverage"
                );
                assert!(
                    initial.changes.worktree.is_some(),
                    "the selected primary checkout remains monitored"
                );
                std::fs::write(&index, original_index).expect("the linked index can be restored");
                crate::backend::apply(
                    path,
                    super::super::worktrees::SetArchived {
                        name: "agent".into(),
                        archived: false,
                    },
                )
                .expect("the linked worktree can be unarchived");
                assert!(
                    rescans.send(()).is_ok(),
                    "the rescan channel remains connected"
                );
                tokio::time::timeout(std::time::Duration::from_secs(10), async {
                    while let Some(outcome) = received.recv().await {
                        assert!(
                            outcome.errors.is_empty(),
                            "unarchiving establishes native coverage without errors: {:?}",
                            outcome.errors
                        );
                        if outcome.other_worktrees.iter().any(|worktree| {
                            worktree.worktree_id().expect("the registration is ASCII")
                                == Some(b"agent".as_bstr())
                                && matches!(worktree.kind, WorktreeChange::Added)
                        }) {
                            return;
                        }
                    }
                    panic!("unarchived coverage must emit a fresh worktree baseline");
                })
                .await
                .expect("unarchiving establishes coverage without restarting GPUI's watcher");
                drop(rescans);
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
                let selected = worktree_filter(&repo)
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

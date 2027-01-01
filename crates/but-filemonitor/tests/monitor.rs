#![cfg(unix)]

use std::{
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use anyhow::{Context as _, Result};
use but_filemonitor::{FileMonitor, Request};
use but_project_handle::ProjectSignal;
use gix::notify::{
    Changes, CoverageStatus, Outcome, PathChange, PrimaryChange, Scope, WorktreeChange,
    WorktreeCoverage,
    plumbing::{EventKind, PathKind},
};
use gix::status::monitor::subscriptions::{CheckoutId, RefreshMode};
use tokio::sync::{mpsc, oneshot};

async fn expect_outcome(
    events: &mut mpsc::UnboundedReceiver<Outcome>,
    mut matches: impl FnMut(&Outcome) -> bool,
) -> Result<Outcome> {
    tokio::time::timeout(Duration::from_secs(10), async {
        while let Some(outcome) = events.recv().await {
            assert!(
                outcome.errors.is_empty()
                    || outcome.statistics.rescans > 0
                        && outcome.errors.iter().all(gix::Error::is_conflict),
                "native coverage loss is recoverable; other monitor errors fail: {:?}",
                outcome.errors
            );
            if matches(&outcome) {
                return Ok(outcome);
            }
        }
        anyhow::bail!("monitor stopped before delivering the expected invalidation")
    })
    .await
    .context("waiting for repository invalidation")?
}

async fn settle(events: &mut mpsc::UnboundedReceiver<Outcome>) {
    while let Ok(Some(outcome)) =
        tokio::time::timeout(Duration::from_millis(300), events.recv()).await
    {
        assert!(
            outcome.errors.is_empty(),
            "monitoring settles without failures: {:?}",
            outcome.errors
        );
    }
}

fn git(path: &Path, args: &[&str]) {
    let output = gix_testtools::git_command(path)
        .args(args)
        .output()
        .expect("Git runs");
    assert!(
        output.status.success(),
        "Git fixture operation succeeds: {output:?}"
    );
}

fn repository(path: &Path) -> Result<gix::Repository> {
    git(path, &["init"]);
    std::fs::write(path.join("file"), "initial")?;
    git(path, &["add", "file"]);
    git(
        path,
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.com",
            "commit",
            "-m",
            "initial",
        ],
    );
    Ok(gix::open_opts(path, gix::open::Options::isolated())?)
}

#[expect(
    clippy::type_complexity,
    reason = "the test owns the control channel, outcome stream and task"
)]
fn start(
    repo: &gix::Repository,
) -> Result<(
    mpsc::UnboundedSender<Request>,
    mpsc::UnboundedReceiver<Outcome>,
    tokio::task::JoinHandle<Result<()>>,
)> {
    let monitor = FileMonitor::new(
        repo,
        gix::notify::Options {
            watch_pool: Some(Default::default()),
            worktree_coverage: Some(WorktreeCoverage::ExcludeIgnoredFiles),
            ..Default::default()
        },
        |_| Ok(Default::default()),
        |_| Ok(None),
    )?;
    let (stop, stopped) = mpsc::unbounded_channel();
    let (events, received) = mpsc::unbounded_channel();
    let task = tokio::spawn(monitor.run(
        stopped,
        move |outcome| {
            events.send(outcome).ok();
        },
        |_| {},
    ));
    Ok((stop, received, task))
}

fn invalidates(scope: &Option<Scope>, path: &str) -> bool {
    match scope {
        Some(Scope::All) => true,
        Some(Scope::Paths(paths)) => paths
            .iter()
            .any(|change| change.path == path || path.starts_with(&format!("{}/", change.path))),
        None => false,
    }
}

#[tokio::test]
async fn native_file_exclusions_keep_tracked_invalidations() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let repo = repository(tmp.path())?;
    std::fs::write(repo.git_dir().join("info/exclude"), "file\nignored\n")?;
    let (control, mut events, task) = start(&repo)?;
    expect_outcome(&mut events, |outcome| {
        outcome.coverage == CoverageStatus::Healthy
    })
    .await?;
    settle(&mut events).await;

    std::fs::write(tmp.path().join("ignored"), "ignored and untracked")?;
    std::fs::write(tmp.path().join("file"), "tracked despite the exclude rule")?;
    expect_outcome(&mut events, |outcome| {
        assert!(
            !invalidates(&outcome.changes.worktree, "ignored"),
            "the adapter preserves Gix's ignored-file exclusions"
        );
        invalidates(&outcome.changes.worktree, "file")
    })
    .await?;
    while let Ok(Some(outcome)) =
        tokio::time::timeout(Duration::from_millis(300), events.recv()).await
    {
        assert!(
            !invalidates(&outcome.changes.worktree, "ignored"),
            "deferred notifications also exclude the ignored untracked file"
        );
    }
    drop(control);
    tokio::time::timeout(Duration::from_secs(10), task).await???;
    Ok(())
}

#[tokio::test]
async fn files_workspace_signal_and_idle_shutdown() -> Result<()> {
    // Cover both the missing default storage directory and a configured external directory.
    for external_storage in [false, true] {
        let tmp = tempfile::tempdir()?;
        let repo = repository(tmp.path())?;
        let external = tempfile::tempdir()?;
        if external_storage {
            git(
                tmp.path(),
                &[
                    "config",
                    but_project_handle::storage_path_config_key(),
                    external.path().to_str().expect("temporary path is UTF-8"),
                ],
            );
        }
        let repo = gix::open_opts(repo.git_dir(), gix::open::Options::isolated())?;
        let storage = but_project_handle::gitbutler_storage_path(&repo)?;
        let (stop, mut events, task) = start(&repo)?;
        expect_outcome(&mut events, |outcome| {
            matches!(outcome.changes.worktree, Some(Scope::All))
        })
        .await?;

        std::fs::write(tmp.path().join("file"), "changed")?;
        expect_outcome(&mut events, |outcome| {
            invalidates(&outcome.changes.worktree, "file")
        })
        .await?;

        std::fs::create_dir_all(&storage)?;
        std::fs::write(
            storage.join(ProjectSignal::Workspace.file_name()),
            "another-process",
        )?;
        expect_outcome(&mut events, |outcome| {
            outcome
                .additional_invalidations
                .contains(&but_filemonitor::WORKSPACE)
        })
        .await?;
        // Once the directory exists, the sentinel itself still triggers later refreshes.
        std::fs::write(
            storage.join(ProjectSignal::Workspace.file_name()),
            "another-process-again",
        )?;
        expect_outcome(&mut events, |outcome| {
            outcome
                .additional_invalidations
                .contains(&but_filemonitor::WORKSPACE)
        })
        .await?;

        drop(stop);
        tokio::time::timeout(Duration::from_secs(10), task).await???;
        assert!(
            events.is_closed(),
            "idle shutdown releases the event sender"
        );
    }
    Ok(())
}

#[tokio::test]
async fn workspace_signal_follows_live_storage_configuration() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let repo = repository(tmp.path())?;
    let default_storage = but_project_handle::gitbutler_storage_path(&repo)?;
    assert!(
        !default_storage.exists(),
        "monitoring begins before the default storage directory exists"
    );
    let external = tempfile::tempdir()?;
    let (control, mut events, task) = start(&repo)?;
    expect_outcome(&mut events, |outcome| {
        matches!(outcome.changes.worktree, Some(Scope::All))
    })
    .await
    .context("initial coverage before changing storage")?;
    settle(&mut events).await;

    git(
        tmp.path(),
        &[
            "config",
            but_project_handle::storage_path_config_key(),
            external.path().to_str().expect("temporary path is UTF-8"),
        ],
    );
    expect_outcome(&mut events, |outcome| outcome.changes.configuration)
        .await
        .context("configuration change retargets storage")?;
    // A queued configuration invalidation must not satisfy the new sentinel assertion.
    settle(&mut events).await;
    let fresh = gix::open_opts(repo.git_dir(), gix::open::Options::isolated())?;
    let storage = but_project_handle::gitbutler_storage_path(&fresh)?;
    assert!(
        storage.starts_with(external.path()) && !storage.exists(),
        "the reconfigured storage directory is external and initially missing"
    );
    std::fs::create_dir_all(&storage)?;
    settle(&mut events).await;
    let sentinel = storage.join(ProjectSignal::Workspace.file_name());
    std::fs::write(&sentinel, "after changing storage")?;
    expect_outcome(&mut events, |outcome| {
        outcome
            .additional_invalidations
            .contains(&but_filemonitor::WORKSPACE)
    })
    .await
    .context("workspace signal at the new external storage path")?;

    // An external sentinel can also be published by replacing the file atomically.
    settle(&mut events).await;
    let replacement = sentinel.with_extension("next");
    std::fs::write(&replacement, "atomic refresh")?;
    settle(&mut events).await;
    std::fs::rename(&replacement, &sentinel)?;
    expect_outcome(&mut events, |outcome| {
        outcome
            .additional_invalidations
            .contains(&but_filemonitor::WORKSPACE)
    })
    .await
    .context("atomic replacement of the external workspace signal")?;

    drop(control);
    tokio::time::timeout(Duration::from_secs(10), task).await???;
    assert!(
        events.is_closed(),
        "live retargeting keeps orderly shutdown"
    );
    Ok(())
}

#[tokio::test]
async fn linked_worktree_add_edit_move_remove() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let main = tmp.path().join("main");
    std::fs::create_dir(&main)?;
    let repo = repository(&main)?;
    let (stop, mut events, task) = start(&repo)?;
    expect_outcome(&mut events, |outcome| {
        matches!(outcome.changes.worktree, Some(Scope::All))
    })
    .await?;

    let linked = tmp.path().join("linked");
    git(
        &main,
        &[
            "worktree",
            "add",
            "-b",
            "linked",
            linked.to_str().expect("temporary path is UTF-8"),
        ],
    );
    let added = expect_outcome(&mut events, |outcome| {
        outcome
            .other_worktrees
            .iter()
            .any(|other| matches!(other.kind, WorktreeChange::Added))
    })
    .await?;
    let registration = added
        .other_worktrees
        .iter()
        .find(|other| matches!(other.kind, WorktreeChange::Added))
        .expect("addition matched");
    let id = registration
        .worktree_id()?
        .context("a linked checkout has an ID")?;
    let same_registration = |other: &gix::notify::WorktreeChanges| {
        other.worktree_id().expect("the registration is ASCII") == Some(id)
    };

    std::fs::write(linked.join("file"), "linked edit")?;
    expect_outcome(&mut events, |outcome| outcome.other_worktrees.iter().any(|other| {
        same_registration(other) && matches!(&other.kind, WorktreeChange::Changed(changes) if invalidates(&changes.worktree, "file"))
    })).await?;

    let moved = tmp.path().join("moved");
    git(
        &main,
        &[
            "worktree",
            "move",
            linked.to_str().expect("temporary path is UTF-8"),
            moved.to_str().expect("temporary path is UTF-8"),
        ],
    );
    expect_outcome(&mut events, |outcome| {
        outcome.other_worktrees.iter().any(|other| {
            same_registration(other) && matches!(other.kind, WorktreeChange::Moved { .. })
        })
    })
    .await?;
    let moved_repo = gix::open_opts(&moved, gix::open::Options::isolated())?;
    let refreshed = snapshot(&stop, &moved_repo, false).await?;
    assert_eq!(
        refreshed.snapshot().git_dir(),
        registration.git_dir,
        "a snapshot request still finds the registration after its checkout moves"
    );

    git(
        &main,
        &[
            "worktree",
            "remove",
            "--force",
            moved.to_str().expect("temporary path is UTF-8"),
        ],
    );
    let removed = expect_outcome(&mut events, |outcome| {
        outcome
            .other_worktrees
            .iter()
            .any(|other| same_registration(other) && matches!(other.kind, WorktreeChange::Removed))
    })
    .await?;

    if removed.coverage != CoverageStatus::Healthy {
        expect_outcome(&mut events, |outcome| {
            outcome.coverage == CoverageStatus::Healthy && outcome.errors.is_empty()
        })
        .await
        .context("native coverage recovers after worktree removal")?;
    }

    drop(stop);
    tokio::time::timeout(Duration::from_secs(10), task).await???;
    Ok(())
}

#[tokio::test]
async fn full_status_refresh_preserves_watches_without_spurious_invalidations() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let main = tmp.path().join("main");
    std::fs::create_dir(&main)?;
    let repo = repository(&main)?;
    let linked = tmp.path().join("linked");
    git(
        &main,
        &[
            "worktree",
            "add",
            "-b",
            "linked",
            linked.to_str().expect("temporary path is UTF-8"),
        ],
    );
    let linked_repo = gix::open_opts(&linked, gix::open::Options::isolated())?;
    let identity = linked_repo.git_dir().canonicalize()?;
    // Establish stable coverage first: installing a new native watch can itself invalidate the pool.
    let storage = but_project_handle::gitbutler_storage_path(&repo)?;
    std::fs::create_dir_all(&storage)?;
    let (control, mut events, task) = start(&repo)?;
    expect_outcome(&mut events, |outcome| {
        matches!(outcome.changes.worktree, Some(Scope::All))
            && outcome.other_worktrees.iter().any(|other| {
                other.git_dir == identity && matches!(other.kind, WorktreeChange::Added)
            })
    })
    .await?;
    control.send(Request::SetCheckouts(vec![
        CheckoutId::Primary,
        CheckoutId::Other(Some("linked".into())),
    ]))?;
    for checkout in [&repo, &linked_repo] {
        snapshot(&control, checkout, false).await?;
    }
    settle(&mut events).await;

    control.send(Request::ReconcileSubscriptions)?;
    for checkout in [&repo, &linked_repo] {
        let refresh = snapshot(&control, checkout, true).await?;
        assert!(
            matches!(refresh.coverage().unstaged(), Some(Scope::All)),
            "explicit refresh recomputes the checkout even without writes"
        );
    }
    while let Ok(outcome) = events.try_recv() {
        assert!(
            outcome.errors.is_empty()
                && outcome.changes.is_empty()
                && outcome.other_worktrees.is_empty()
                && outcome.statistics.rescans == 0,
            "refreshing status must not rebuild watches or invalidate other views"
        );
    }

    std::fs::write(linked.join("file"), "monitored after refresh")?;
    expect_outcome(&mut events, |outcome| {
        outcome.other_worktrees.iter().any(|other| {
            other.git_dir == identity
                && matches!(&other.kind, WorktreeChange::Changed(changes) if invalidates(&changes.worktree, "file"))
        })
    })
    .await?;

    settle(&mut events).await;
    let before = snapshot(&control, &repo, false).await?.snapshot().id();
    std::fs::write(
        storage.join(ProjectSignal::Workspace.file_name()),
        "after refresh",
    )?;
    let signal = expect_outcome(&mut events, |outcome| {
        outcome
            .additional_invalidations
            .contains(&but_filemonitor::WORKSPACE)
    })
    .await?;
    // Having lost events, as macOS does while the disk is busy, a rescan reports everything.
    assert!(
        signal.changes.is_empty() || signal.statistics.rescans > 0,
        "GitButler metadata is not Git state: {:?}, rescans: {}",
        signal.changes,
        signal.statistics.rescans
    );
    let after = snapshot(&control, &repo, false).await?;
    assert_eq!(
        before,
        after.snapshot().id(),
        "the refresh signal preserves the open pane's status baseline"
    );

    drop(control);
    tokio::time::timeout(Duration::from_secs(10), task).await???;
    assert!(
        events.is_closed(),
        "dropping the control sender shuts down the monitor"
    );
    Ok(())
}

#[tokio::test]
async fn only_archive_signals_reselect_worktrees_and_only_new_external_reviews_request_network()
-> Result<()> {
    use but_filemonitor::{COMMENTS, EDIT_MODE, FORGE, WORKSPACE, WORKTREES};
    use but_project_handle::{COMMENTS_FILE, EDIT_MODE_FILE};

    let tmp = tempfile::tempdir()?;
    let repo = repository(tmp.path())?;
    let storage = but_project_handle::gitbutler_storage_path(&repo)?;
    std::fs::create_dir_all(&storage)?;
    let forge = storage.join(ProjectSignal::Forge.file_name());
    std::fs::write(&forge, "0:old")?;
    let calls = Arc::new(AtomicUsize::new(0));
    let selector_calls = calls.clone();
    let mut monitor = FileMonitor::new(
        &repo,
        Default::default(),
        |_| Ok(Default::default()),
        move |_| {
            selector_calls.fetch_add(1, Ordering::SeqCst);
            Ok(None)
        },
    )?;
    assert!(
        !monitor.start().additional_invalidations.contains(&FORGE),
        "registration does not replay a past forge mutation"
    );
    let (control, requested) = mpsc::unbounded_channel();
    let (events, mut received) = mpsc::unbounded_channel();
    let task = tokio::spawn(monitor.run(
        requested,
        move |outcome| {
            events.send(outcome).ok();
        },
        |_| {},
    ));
    settle(&mut received).await;
    let initial = calls.load(Ordering::SeqCst);
    let mut rescanned = false;
    for (file, id) in [
        (COMMENTS_FILE, COMMENTS),
        (EDIT_MODE_FILE, EDIT_MODE),
        (ProjectSignal::Workspace.file_name(), WORKSPACE),
    ] {
        let lock = storage.join(format!("{file}.lock"));
        std::fs::write(&lock, "new")?;
        std::fs::rename(lock, storage.join(file))?;
        let outcome = expect_outcome(&mut received, |outcome| {
            outcome.additional_invalidations.contains(&id)
        })
        .await?;
        if outcome.statistics.rescans > 0 {
            rescanned = true;
            continue;
        }
        assert_eq!(
            outcome.additional_invalidations,
            [id],
            "atomic writes invalidate only their own dependency"
        );
        assert!(
            outcome.changes.worktree.is_none() && !outcome.changes.index,
            "metadata never invents checkout changes"
        );
    }
    ProjectSignal::Forge.write(&storage);
    // A subsequent ordered event lets us check that the previous write was suppressed.
    std::fs::remove_file(storage.join(EDIT_MODE_FILE))?;
    expect_outcome(&mut received, |outcome| {
        assert!(
            !outcome.additional_invalidations.contains(&FORGE),
            "own writes do not request a poll"
        );
        outcome.additional_invalidations.contains(&EDIT_MODE)
    })
    .await?;
    for nonce in ["0:first", "0:again"] {
        std::fs::write(&forge, nonce)?;
        expect_outcome(&mut received, |outcome| {
            rescanned |= outcome.statistics.rescans > 0;
            outcome.additional_invalidations.contains(&FORGE)
        })
        .await?;
    }
    std::fs::write(&forge, "0:again")?;
    assert!(
        rescanned || calls.load(Ordering::SeqCst) == initial,
        "other project data leaves subscriptions alone"
    );
    ProjectSignal::Worktrees.write(&storage);
    expect_outcome(&mut received, |outcome| {
        assert!(
            !outcome.additional_invalidations.contains(&FORGE),
            "the same token cannot cause a second poll"
        );
        outcome.additional_invalidations.contains(&WORKTREES)
    })
    .await?;
    expect_outcome(&mut received, |_| calls.load(Ordering::SeqCst) > initial).await?;
    drop(control);
    tokio::time::timeout(Duration::from_secs(10), task).await???;
    Ok(())
}

#[tokio::test]
async fn subscription_selection_retries_without_filesystem_activity() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let repo = repository(tmp.path())?;
    let fail_next = Arc::new(AtomicBool::new(false));
    let selector_failure = fail_next.clone();
    let calls = Arc::new(AtomicUsize::new(0));
    let selector_calls = calls.clone();
    let monitor = FileMonitor::new(
        &repo,
        gix::notify::Options {
            retry_interval: Duration::from_millis(250),
            ..Default::default()
        },
        |_| Ok(Default::default()),
        move |_| {
            selector_calls.fetch_add(1, Ordering::SeqCst);
            if selector_failure.swap(false, Ordering::SeqCst) {
                anyhow::bail!("fixture selector fails once");
            }
            Ok(None)
        },
    )?;
    let (control, requested) = mpsc::unbounded_channel();
    let (events, mut received) = mpsc::unbounded_channel();
    let task = tokio::spawn(monitor.run(
        requested,
        move |outcome| {
            events.send(outcome).ok();
        },
        |_| {},
    ));
    expect_outcome(&mut received, |outcome| {
        matches!(outcome.changes.worktree, Some(Scope::All))
    })
    .await?;
    settle(&mut received).await;

    let initial = calls.load(Ordering::SeqCst);
    fail_next.store(true, Ordering::SeqCst);
    control.send(Request::ReconcileSubscriptions)?;
    let failed = tokio::time::timeout(Duration::from_secs(10), received.recv())
        .await
        .context("reconciliation reports the selector failure")?
        .context("selector failure keeps the outcome stream open")?;
    assert!(
        !failed.errors.is_empty() && !fail_next.load(Ordering::SeqCst),
        "the armed selector failure reaches the consumer"
    );
    assert!(
        !task.is_finished(),
        "a selector error retains the main monitor for recovery"
    );
    expect_outcome(&mut received, |_| {
        calls.load(Ordering::SeqCst) >= initial + 2
    })
    .await
    .context("selection retries without another request or filesystem activity")?;
    snapshot(&control, &repo, false).await?;

    drop(control);
    tokio::time::timeout(Duration::from_secs(10), task).await???;
    assert!(received.is_closed(), "recovery preserves orderly shutdown");
    Ok(())
}

#[tokio::test]
async fn ref_changes_without_reflogs_refresh_references_without_relisting_worktrees() -> Result<()>
{
    let tmp = tempfile::tempdir()?;
    let repo = repository(tmp.path())?;
    let (control, mut events, task) = start(&repo)?;
    expect_outcome(&mut events, |outcome| {
        matches!(outcome.changes.worktree, Some(Scope::All))
    })
    .await?;
    settle(&mut events).await;

    git(
        tmp.path(),
        &["-c", "core.logAllRefUpdates=false", "branch", "other"],
    );
    let outcome = expect_outcome(&mut events, |outcome| outcome.changes.references).await?;
    assert!(
        !outcome.changes.layout,
        "a branch update refreshes references without relisting worktrees"
    );
    drop(control);
    tokio::time::timeout(Duration::from_secs(10), task).await???;
    Ok(())
}

async fn snapshot(
    control: &mpsc::UnboundedSender<Request>,
    repo: &gix::Repository,
    refresh: bool,
) -> Result<gix::status::monitor::Refresh> {
    let refresh = if refresh {
        RefreshMode::Full
    } else {
        RefreshMode::Pending
    };
    snapshot_with_refresh(control, repo, refresh).await
}

async fn snapshot_with_refresh(
    control: &mpsc::UnboundedSender<Request>,
    repo: &gix::Repository,
    refresh: RefreshMode,
) -> Result<gix::status::monitor::Refresh> {
    let (response, received) = oneshot::channel();
    control
        .send(Request::Snapshot {
            checkout: match repo.worktree() {
                Some(worktree) => worktree.id()?.map_or(CheckoutId::Primary, |id| {
                    CheckoutId::Other(Some(id.to_owned()))
                }),
                None => CheckoutId::Primary,
            },
            refresh,
            response,
        })
        .map_err(|_| anyhow::anyhow!("monitor accepts snapshot requests"))?;
    tokio::time::timeout(Duration::from_secs(10), received).await??
}

#[tokio::test]
async fn primary_recovery_keeps_servicing_and_reacquires_open_pane_status() -> Result<()> {
    async fn transition(events: &mut mpsc::UnboundedReceiver<Outcome>, expected: PrimaryChange) {
        tokio::time::timeout(Duration::from_secs(10), async {
            while let Some(outcome) = events.recv().await {
                if outcome.primary.as_ref() == Some(&expected) {
                    return;
                }
            }
            panic!("monitor stopped before {expected:?}");
        })
        .await
        .unwrap_or_else(|_| panic!("monitor didn't report {expected:?}"));
    }

    let tmp = tempfile::tempdir()?;
    let checkout = tmp.path().join("checkout");
    std::fs::create_dir(&checkout)?;
    let repo = repository(&checkout)?;
    let git_dir = repo.git_dir().canonicalize()?;
    let moved = tmp.path().canonicalize()?.join("moved.git");
    let monitor = FileMonitor::new(
        &repo,
        gix::notify::Options {
            retry_interval: Duration::from_millis(250),
            ..Default::default()
        },
        |_| Ok(Default::default()),
        |_| Ok(None),
    )?;
    let (control, requested) = mpsc::unbounded_channel();
    let (send, mut events) = mpsc::unbounded_channel();
    let task = tokio::spawn(monitor.run(
        requested,
        move |outcome| {
            send.send(outcome).ok();
        },
        |_| {},
    ));
    expect_outcome(&mut events, |outcome| {
        outcome.coverage == CoverageStatus::Healthy
    })
    .await?;
    control.send(Request::SetCheckouts(vec![CheckoutId::Primary]))?;
    assert!(
        snapshot(&control, &repo, false)
            .await?
            .snapshot()
            .is_clean()
    );
    settle(&mut events).await;

    let moved_checkout = tmp.path().join("moved-checkout");
    std::fs::rename(&checkout, &moved_checkout)?;
    transition(&mut events, PrimaryChange::Missing).await;
    let error = snapshot(&control, &repo, false)
        .await
        .expect_err("the monitor no longer offers the old snapshot");
    assert!(
        error
            .to_string()
            .contains("primary Git directory is missing")
    );

    std::fs::rename(&moved_checkout, &checkout)?;
    transition(&mut events, PrimaryChange::Restored).await;
    let restored = snapshot(&control, &repo, false).await?;
    assert!(restored.changed() && restored.snapshot().is_clean());

    std::fs::rename(&git_dir, &moved)?;
    std::fs::write(&git_dir, format!("gitdir: {}\n", moved.display()))?;
    transition(
        &mut events,
        PrimaryChange::Relocated {
            previous_git_dir: git_dir,
        },
    )
    .await;
    let reopened = gix::open_opts(&checkout, gix::open::Options::isolated())?;
    let relocated = snapshot(&control, &reopened, false).await?;
    assert_eq!(relocated.snapshot().git_dir(), moved);
    assert!(relocated.changed() && relocated.snapshot().is_clean());
    assert!(
        !snapshot(&control, &reopened, false).await?.changed(),
        "the open pane keeps its new clean baseline without resending demand"
    );
    settle(&mut events).await;
    let storage = but_project_handle::gitbutler_storage_path(&reopened)?;
    std::fs::create_dir_all(&storage)?;
    std::fs::write(
        storage.join(ProjectSignal::Workspace.file_name()),
        "another-process",
    )?;
    expect_outcome(&mut events, |outcome| {
        outcome
            .additional_invalidations
            .contains(&but_filemonitor::WORKSPACE)
    })
    .await
    .context("GitButler's refresh signal follows the relocated Git directory")?;
    drop(control);
    task.await??;
    Ok(())
}

#[tokio::test]
async fn status_is_demand_driven_and_refresh_failure_keeps_monitoring() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let repo = repository(tmp.path())?;
    let head = repo.head_id()?.to_string();
    let object = repo
        .git_dir()
        .join("objects")
        .join(&head[..2])
        .join(&head[2..]);
    let original = std::fs::read(&object)?;
    let retry_interval = Duration::from_millis(250);
    let monitor = FileMonitor::new(
        &repo,
        gix::notify::Options {
            retry_interval,
            ..Default::default()
        },
        |_| Ok(Default::default()),
        |_| Ok(None),
    )?;
    let (control, requested) = mpsc::unbounded_channel();
    let (updates, mut events) = mpsc::unbounded_channel();
    let (retries, mut retry_requested) = mpsc::unbounded_channel();
    let task = tokio::spawn(monitor.run(
        requested,
        move |outcome| {
            updates.send(outcome).ok();
        },
        move |checkout| {
            retries.send(checkout).ok();
        },
    ));
    expect_outcome(&mut events, |outcome| outcome.changes.worktree.is_some()).await?;
    settle(&mut events).await;

    std::fs::remove_file(&object)?;
    settle(&mut events).await;
    let started = Instant::now();
    snapshot(&control, &repo, false)
        .await
        .expect_err("only the status request reads the missing HEAD object");
    std::fs::write(&object, &original)?;
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(10), retry_requested.recv()).await?,
        Some(CheckoutId::Primary),
        "a quiet period still asks the consumer to reload the failed checkout"
    );
    assert!(
        started.elapsed() >= retry_interval,
        "the reload honors the Gix deadline"
    );
    assert!(
        snapshot(&control, &repo, false)
            .await?
            .snapshot()
            .is_clean(),
        "retry recovers after the object returns"
    );

    std::fs::remove_file(&object)?;
    snapshot(&control, &repo, true)
        .await
        .expect_err("the object is missing again");
    std::fs::write(&object, &original)?;
    assert!(snapshot(&control, &repo, true).await?.snapshot().is_clean());
    assert!(
        tokio::time::timeout(retry_interval * 2, retry_requested.recv())
            .await
            .is_err(),
        "a later snapshot supersedes a queued reload"
    );

    std::fs::write(tmp.path().join("file"), "changed")?;
    expect_outcome(&mut events, |outcome| {
        invalidates(&outcome.changes.worktree, "file")
    })
    .await?;
    let recovered = snapshot(&control, &repo, true).await?;
    assert!(
        recovered
            .snapshot()
            .iter()
            .flatten()
            .any(|item| item.location() == "file"),
        "a failed refresh preserves the stream and can recover"
    );
    drop(control);
    task.await??;
    Ok(())
}

#[tokio::test]
async fn repeated_edits_publish_refresh_coverage_without_new_status_deltas() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let repo = repository(tmp.path())?;
    let (control, mut events, task) = start(&repo)?;
    expect_outcome(&mut events, |outcome| outcome.changes.worktree.is_some()).await?;
    snapshot(&control, &repo, false).await?;
    settle(&mut events).await;
    std::fs::write(tmp.path().join("file"), "first change")?;
    expect_outcome(&mut events, |outcome| {
        invalidates(&outcome.changes.worktree, "file")
    })
    .await?;
    let first = snapshot(&control, &repo, false).await?;
    assert!(first.changed(), "the file first becomes modified");
    settle(&mut events).await;
    std::fs::write(tmp.path().join("file"), "other change")?;
    expect_outcome(&mut events, |outcome| {
        invalidates(&outcome.changes.worktree, "file")
    })
    .await?;
    let second = snapshot(&control, &repo, false).await?;
    assert!(
        !second.changed(),
        "the second edit keeps the same status classification"
    );
    assert!(
        second.coverage().covers_worktree_path("file".into()),
        "content coverage still tells consumers to reread the file"
    );
    drop(control);
    task.await??;
    Ok(())
}

#[tokio::test]
async fn pending_selection_blocks_status_and_native_wakes_until_retry() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let outside = tempfile::tempdir()?;
    let repo = repository(tmp.path())?;
    let linked = outside.path().join("linked");
    git(
        tmp.path(),
        &[
            "worktree",
            "add",
            "--detach",
            linked.to_str().expect("fixture path is UTF-8"),
        ],
    );
    let private = repo.git_dir().join("worktrees/linked");
    let fail = Arc::new(AtomicBool::new(false));
    let exclude = Arc::new(AtomicBool::new(false));
    let calls = Arc::new(AtomicUsize::new(0));
    let callbacks = Arc::new(AtomicUsize::new(0));
    let monitor = FileMonitor::new(
        &repo,
        gix::notify::Options {
            retry_interval: Duration::from_secs(1),
            ..Default::default()
        },
        |_| Ok(Default::default()),
        {
            let fail = fail.clone();
            let exclude = exclude.clone();
            let calls = calls.clone();
            let private = private.clone();
            move |_| {
                calls.fetch_add(1, Ordering::SeqCst);
                anyhow::ensure!(!fail.load(Ordering::SeqCst), "injected selector failure");
                Ok(Some(if exclude.load(Ordering::SeqCst) {
                    Vec::new()
                } else {
                    vec![private.clone()]
                }))
            }
        },
    )?;
    let (control, requested) = mpsc::unbounded_channel();
    let (events, mut received) = mpsc::unbounded_channel();
    let task = tokio::spawn(monitor.run(
        requested,
        {
            let callbacks = callbacks.clone();
            move |outcome| {
                callbacks.fetch_add(1, Ordering::SeqCst);
                events.send(outcome).ok();
            }
        },
        |_| {},
    ));
    expect_outcome(&mut received, |outcome| {
        outcome
            .other_worktrees
            .iter()
            .any(|wt| matches!(wt.kind, WorktreeChange::Added))
    })
    .await?;
    settle(&mut received).await;
    exclude.store(true, Ordering::SeqCst);
    fail.store(true, Ordering::SeqCst);
    std::fs::write(private.join("index"), "broken archived index")?;
    control.send(Request::ReconcileSubscriptions)?;
    tokio::time::timeout(Duration::from_secs(10), async {
        while let Some(outcome) = received.recv().await {
            if outcome
                .errors
                .iter()
                .any(|error| error.to_string().contains("injected selector failure"))
            {
                return;
            }
        }
        panic!("selection failure is reported");
    })
    .await?;
    std::fs::write(tmp.path().join("file"), "queued during selection backoff")?;
    let error = snapshot(&control, &repo, false)
        .await
        .expect_err("status waits for selection recovery");
    assert!(
        error.to_string().contains("subscription selection"),
        "an unresolved selection blocks status before the archived index is opened: {error:#}"
    );
    let before_calls = calls.load(Ordering::SeqCst);
    let before_callbacks = callbacks.load(Ordering::SeqCst);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        calls.load(Ordering::SeqCst),
        before_calls,
        "selection retries honor backoff"
    );
    assert_eq!(
        callbacks.load(Ordering::SeqCst),
        before_callbacks,
        "queued native events do not spin while selection blocks service"
    );
    fail.store(false, Ordering::SeqCst);
    control.send(Request::ReconcileSubscriptions)?;
    snapshot(&control, &repo, true).await?;
    drop(control);
    task.await??;
    Ok(())
}

#[tokio::test]
async fn navigator_baseline_survives_clean_transitions_in_an_open_pane() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let repo = repository(tmp.path())?;
    let (control, mut events, task) = start(&repo)?;
    expect_outcome(&mut events, |outcome| outcome.changes.worktree.is_some()).await?;
    let clean = snapshot(&control, &repo, false).await?;
    assert!(
        clean.snapshot().is_clean(),
        "the Uncommitted row can disappear after a clean snapshot"
    );
    assert!(
        snapshot(&control, &repo, false).await?.changed(),
        "a clean checkout without a pane releases its baseline"
    );
    settle(&mut events).await;

    std::fs::write(tmp.path().join("hi"), "new untracked file")?;
    expect_outcome(&mut events, |outcome| {
        invalidates(&outcome.changes.worktree, "hi")
    })
    .await
    .context("a new file must be discovered without a status consumer")?;
    let dirty = snapshot(&control, &repo, false).await?;
    assert!(
        dirty.changed() && !dirty.snapshot().is_empty(),
        "the navigator's first dirty read builds the status baseline"
    );
    control.send(Request::SetCheckouts(vec![CheckoutId::Primary]))?;
    assert!(
        !snapshot(&control, &repo, false).await?.changed(),
        "the pane reuses the navigator's dirty baseline"
    );
    for dirty in [false, true, false, true] {
        settle(&mut events).await;
        if dirty {
            std::fs::write(tmp.path().join("hi"), "new untracked file")?;
        } else {
            std::fs::remove_file(tmp.path().join("hi"))?;
        }
        let outcome = expect_outcome(&mut events, |outcome| {
            invalidates(&outcome.changes.worktree, "hi")
        })
        .await?;
        let refreshed = snapshot(&control, &repo, false).await?;
        assert_eq!(
            !refreshed.snapshot().is_empty(),
            dirty,
            "the retained handle follows each clean and dirty transition"
        );
        assert!(
            !refreshed.coverage().staged() || outcome.statistics.rescans > 0,
            "a file change with a pane open does not collect another full baseline"
        );
    }
    control.send(Request::SetCheckouts(Vec::new()))?;
    assert!(
        snapshot(&control, &repo, false).await?.changed(),
        "closing the last pane releases that checkout's handle"
    );
    drop(control);
    tokio::time::timeout(Duration::from_secs(10), task).await???;
    Ok(())
}

#[tokio::test]
async fn a_clean_checkout_rediscovers_a_submodule_commit_without_a_status_handle() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    let repo = repository(root)?;
    git(
        root,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            "./",
            "child",
        ],
    );
    git(root, &["commit", "-qm", "record submodule"]);
    let (control, mut events, task) = start(&repo)?;
    expect_outcome(&mut events, |outcome| outcome.changes.worktree.is_some()).await?;

    let clean = snapshot(&control, &repo, false).await?;
    assert!(clean.snapshot().is_clean(), "the checkout starts clean");
    assert!(
        snapshot(&control, &repo, false).await?.changed(),
        "the next read builds a baseline because there is no pane"
    );
    settle(&mut events).await;

    git(
        &root.join("child"),
        &["commit", "--allow-empty", "-qm", "advance HEAD"],
    );
    expect_outcome(&mut events, |outcome| {
        matches!(&outcome.changes.worktree, Some(Scope::Paths(paths)) if paths.iter().any(|path| path.path == "child"))
    })
    .await
    .context("the project monitor reports the submodule while the status cache is released")?;
    let dirty = snapshot(&control, &repo, false).await?;
    assert!(
        matches!(&dirty.snapshot()[..], [Ok(item)] if item.location() == "child"),
        "the next navigator read includes the changed gitlink"
    );
    assert!(
        clean.snapshot().is_clean(),
        "the previous snapshot remains immutable"
    );

    drop(control);
    tokio::time::timeout(Duration::from_secs(10), task).await???;
    Ok(())
}

#[tokio::test]
async fn checkout_demand_retains_each_baseline_and_preserves_metadata_watches() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let outside = tempfile::tempdir()?;
    let repo = repository(tmp.path())?;
    let monitor = FileMonitor::new(
        &repo,
        Default::default(),
        |_| Ok(Default::default()),
        |_| Ok(None),
    )?;
    let (control, requested) = mpsc::unbounded_channel();
    let (events, mut received) = mpsc::unbounded_channel();
    let task = tokio::spawn(monitor.run(
        requested,
        move |outcome| {
            events.send(outcome).ok();
        },
        |_| {},
    ));
    expect_outcome(&mut received, |outcome| outcome.changes.worktree.is_some()).await?;
    settle(&mut received).await;
    let linked_path = outside.path().join("linked");
    git(
        tmp.path(),
        &[
            "worktree",
            "add",
            "--detach",
            linked_path.to_str().expect("fixture path is UTF-8"),
        ],
    );
    let linked = gix::open_opts(&linked_path, gix::open::Options::isolated())?;
    expect_outcome(&mut received, |outcome| {
        outcome
            .other_worktrees
            .iter()
            .any(|worktree| matches!(worktree.kind, WorktreeChange::Added))
    })
    .await?;
    settle(&mut received).await;
    std::fs::write(tmp.path().join("main-only"), "main")?;
    expect_outcome(&mut received, |outcome| {
        invalidates(&outcome.changes.worktree, "main-only")
    })
    .await?;
    settle(&mut received).await;
    std::fs::write(linked_path.join("linked-only"), "linked")?;
    expect_outcome(&mut received, |outcome| {
        outcome.other_worktrees.iter().any(|worktree| {
            matches!(&worktree.kind,
                WorktreeChange::Changed(changes) if invalidates(&changes.worktree, "linked-only"))
        })
    })
    .await?;
    settle(&mut received).await;
    control.send(Request::SetCheckouts(vec![
        CheckoutId::Primary,
        CheckoutId::Other(Some("linked".into())),
    ]))?;
    let main = snapshot(&control, &repo, false).await?;
    assert!(
        main.snapshot()
            .iter()
            .flatten()
            .any(|item| item.location() == "main-only"),
        "the main snapshot includes its own new file"
    );
    assert!(
        !main
            .snapshot()
            .iter()
            .flatten()
            .any(|item| item.location() == "linked-only"),
        "the main snapshot cannot inherit linked checkout status"
    );
    let other = snapshot(&control, &linked, false).await?;
    assert!(
        other
            .snapshot()
            .iter()
            .flatten()
            .any(|item| item.location() == "linked-only"),
        "the linked snapshot includes its own new file"
    );
    assert!(
        !other
            .snapshot()
            .iter()
            .flatten()
            .any(|item| item.location() == "main-only"),
        "the linked snapshot cannot inherit main checkout status"
    );
    let again = snapshot(&control, &repo, false).await?;
    assert_eq!(
        again.snapshot().git_dir(),
        main.snapshot().git_dir(),
        "returning to main preserves its target identity"
    );
    assert!(
        again
            .snapshot()
            .iter()
            .flatten()
            .any(|item| item.location() == "main-only"),
        "returning to main still shows its own changes"
    );
    assert!(
        !again.changed() && !snapshot(&control, &linked, false).await?.changed(),
        "alternating requests keeps both previous status baselines"
    );
    settle(&mut received).await;
    control.send(Request::SetCheckouts(vec![CheckoutId::Other(Some(
        "linked".into(),
    ))]))?;
    assert!(
        snapshot(&control, &repo, false).await?.changed(),
        "a navigator read after closing main obtains a fresh baseline"
    );
    assert!(
        !snapshot(&control, &linked, false).await?.changed(),
        "dropping the main consumer leaves the linked baseline in place"
    );
    settle(&mut received).await;
    std::fs::write(tmp.path().join("main-only"), "main again")?;
    expect_outcome(&mut received, |outcome| {
        invalidates(&outcome.changes.worktree, "main-only")
    })
    .await
    .context("the main checkout remains observable with only a linked status consumer")?;
    settle(&mut received).await;
    std::fs::write(linked_path.join("linked-only"), "linked again")?;
    let outcome = expect_outcome(&mut received, |outcome| {
        outcome.other_worktrees.iter().any(|worktree| {
            matches!(&worktree.kind,
            WorktreeChange::Changed(changes) if invalidates(&changes.worktree, "linked-only"))
        })
    })
    .await?;
    assert!(
        outcome
            .other_worktrees
            .iter()
            .all(|worktree| matches!(worktree.kind, WorktreeChange::Changed(_))),
        "a status-consumer change does not invent worktree membership changes"
    );
    control.send(Request::SetCheckouts(Vec::new()))?;
    settle(&mut received).await;
    git(tmp.path(), &["branch", "metadata-only"]);
    expect_outcome(&mut received, |outcome| outcome.changes.references).await?;
    assert!(
        snapshot(&control, &linked, false).await?.changed(),
        "closing the last linked pane releases its baseline as well"
    );
    drop(control);
    tokio::time::timeout(Duration::from_secs(10), task).await???;
    Ok(())
}

#[tokio::test]
async fn status_consumers_preserve_explicit_metadata_only_native_coverage() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let repo = repository(tmp.path())?;
    let monitor = FileMonitor::new(
        &repo,
        gix::notify::Options {
            checkout_filter: Some(Vec::new()),
            ..Default::default()
        },
        |repo| {
            anyhow::ensure!(
                !repo.workdir().unwrap().join("fail-status-options").exists(),
                "injected status options failure"
            );
            Ok(Default::default())
        },
        |_| Ok(None),
    )?;
    let (control, requested) = mpsc::unbounded_channel();
    let (events, mut received) = mpsc::unbounded_channel();
    let task = tokio::spawn(monitor.run(
        requested,
        move |outcome| {
            events.send(outcome).ok();
        },
        |_| {},
    ));
    expect_outcome(&mut received, |_| true).await?;
    settle(&mut received).await;

    control.send(Request::SetCheckouts(vec![CheckoutId::Primary]))?;
    let clean = snapshot(&control, &repo, false).await?;
    assert!(
        clean.snapshot().is_clean(),
        "an explicit status request can read a clean checkout"
    );
    std::fs::write(tmp.path().join("hi"), "not covered by native policy")?;
    std::fs::write(tmp.path().join("other"), "also outside native coverage")?;
    while let Ok(Some(outcome)) =
        tokio::time::timeout(Duration::from_millis(300), received.recv()).await
    {
        assert!(
            outcome.errors.is_empty(),
            "metadata-only service succeeds: {:?}",
            outcome.errors
        );
        assert!(
            outcome.changes.worktree.is_none(),
            "requesting status cannot enable checkout coverage excluded by the original options"
        );
    }
    assert!(
        snapshot(&control, &repo, false)
            .await?
            .snapshot()
            .is_empty(),
        "an uncovered checkout has no native invalidation to refresh its cached status"
    );
    let refreshed = snapshot_with_refresh(
        &control,
        &repo,
        RefreshMode::Scoped(Changes {
            index: true,
            worktree: Some(Scope::Paths(vec![PathChange {
                path: "hi".into(),
                kind: EventKind::Any,
                path_kind: PathKind::Any,
            }])),
            ..Default::default()
        }),
    )
    .await?;
    assert!(
        refreshed.snapshot().len() == 1
            && refreshed
                .snapshot()
                .iter()
                .flatten()
                .any(|item| item.location() == "hi"),
        "explicit scoped refreshes find the reported write outside native checkout coverage"
    );
    assert!(
        !refreshed.coverage().staged()
            && matches!(refreshed.coverage().unstaged(), Some(Scope::Paths(paths)) if paths.len() == 1 && paths[0].path == "hi"),
        "the known write updates just its worktree path"
    );
    let fail_options = tmp.path().join("fail-status-options");
    std::fs::write(&fail_options, "fail before refresh")?;
    let error = snapshot(&control, &repo, true)
        .await
        .expect_err("options are unreadable");
    assert!(
        error
            .to_string()
            .contains("injected status options failure")
    );
    std::fs::remove_file(fail_options)?;
    let refreshed = snapshot(&control, &repo, false).await?;
    assert!(
        refreshed
            .snapshot()
            .iter()
            .flatten()
            .any(|item| item.location() == "other")
            && matches!(refreshed.coverage().unstaged(), Some(Scope::All)),
        "a pending retry honors the full invalidation from the failed request"
    );
    git(tmp.path(), &["branch", "metadata-still-watched"]);
    expect_outcome(&mut received, |outcome| outcome.changes.references).await?;
    drop(control);
    tokio::time::timeout(Duration::from_secs(10), task).await???;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn aborting_an_idle_monitor_releases_its_task() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let repo = repository(tmp.path())?;
    let (control, mut events, task) = start(&repo)?;
    expect_outcome(&mut events, |outcome| outcome.changes.worktree.is_some()).await?;
    settle(&mut events).await;
    task.abort();
    let error = tokio::time::timeout(Duration::from_secs(1), task)
        .await?
        .expect_err("the idle task is cancelled");
    assert!(error.is_cancelled());
    assert!(
        events.is_closed(),
        "cancellation releases the outcome callback"
    );
    drop(control);
    Ok(())
}

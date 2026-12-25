//! Exercise GitButler's policy with synchronous gix outcomes, without starting native watches.
use but_testsupport::{invoke_bash_at_dir, isolated_app_data_dir};
use gix::notify::WorktreeChanges;

use super::*;
use crate::Request;
use but_project_handle::ProjectSignal;

#[test]
fn refresh_updates_active_worktrees_and_distinguishes_external_writes() -> Result<()> {
    isolated_app_data_dir(|| {
        let tmp = tempfile::tempdir()?;
        invoke_bash_at_dir(
            "git init main && cd main && git commit --allow-empty -m init",
            tmp.path(),
        );
        let main = tmp.path().join("main");
        let ctx = Context::open(&main)?;
        let (out, mut events) = mpsc::unbounded_channel();
        let repo = ctx.repo.get()?;
        let mut state = State::new(&repo, out);
        let mut monitor = FileMonitor::new(
            &repo,
            Default::default(),
            |_| Ok(Default::default()),
            active_worktree_filter,
        )?;

        let outcome = |changes| Outcome {
            changes,
            ..Default::default()
        };
        let signal = |id| Outcome {
            additional_invalidations: vec![id],
            ..Default::default()
        };
        invoke_bash_at_dir("git worktree add ../linked", &main);
        let sentinel = ctx
            .project_data_dir
            .join(ProjectSignal::Workspace.file_name());
        fs::write(&sentinel, "external1")?;
        monitor.state.service(
            &mut monitor.repository,
            Some(Request::ReconcileSubscriptions),
        );
        state.publish(&monitor.repository, signal(WORKSPACE));
        let registration = monitor
            .repository
            .layout()
            .common_dir
            .join("worktrees/linked");
        assert_eq!(
            monitor.repository.options().worktree_filter.as_deref(),
            Some([registration].as_slice())
        );
        assert!(matches!(
            events.try_recv()?,
            Event::Git(GitChanges {
                workspace: true,
                ..
            })
        ));

        // Two external writes can have the same length and modification time.
        let modified = sentinel.metadata()?.modified()?;
        fs::write(&sentinel, "external2")?;
        fs::File::options()
            .write(true)
            .open(&sentinel)?
            .set_modified(modified)?;
        state.publish(&monitor.repository, signal(WORKSPACE));
        assert!(matches!(events.try_recv()?, Event::Git(git) if git.workspace));
        for id in [COMMENTS, EDIT_MODE, FORGE] {
            state.publish(&monitor.repository, signal(id));
            assert!(
                matches!(events.try_recv()?, Event::Git(git) if git.workspace && git.forge == (id == FORGE) && git.head == (id == EDIT_MODE)),
                "only edit metadata reloads the mode and only a forge change requests a live review listing"
            );
        }
        state.publish(
            &monitor.repository,
            outcome(Changes {
                configuration: true,
                ..Default::default()
            }),
        );
        assert!(
            matches!(events.try_recv()?, Event::Git(git) if git.workspace),
            "configuration alone invalidates workspace metadata"
        );

        state.publish(
            &monitor.repository,
            outcome(Changes {
                operations: true,
                ..Default::default()
            }),
        );
        assert!(matches!(events.try_recv()?, Event::Git(git) if git.workspace));

        invoke_bash_at_dir(
            "git switch -c next && git commit --allow-empty -m second && git fetch . next",
            &main,
        );
        state.publish(
            &monitor.repository,
            outcome(Changes {
                references: true,
                ..Default::default()
            }),
        );
        let Event::Git(git) = events.try_recv()? else {
            anyhow::bail!("expected a metadata refresh");
        };
        assert!(git.head && git.fetch);
        assert_eq!(git.head_commit, Some(gix::open(&main)?.head_id()?.detach()));

        ctx.set_worktree_archived("linked".into(), true)?;

        monitor.state.service(
            &mut monitor.repository,
            Some(Request::ReconcileSubscriptions),
        );
        state.publish(&monitor.repository, signal(WORKTREES));
        assert_eq!(
            monitor.repository.options().worktree_filter.as_deref(),
            Some([].as_slice())
        );
        assert!(
            events.is_empty(),
            "own sentinel writes only update subscriptions"
        );
        state.publish(
            &monitor.repository,
            Outcome {
                additional_invalidations: vec![WORKSPACE, WORKTREES],
                ..Default::default()
            },
        );
        assert!(
            matches!(events.try_recv()?, Event::Git(git) if git.workspace),
            "an own archive change cannot mask simultaneous external metadata"
        );
        Ok(())
    })
}

#[test]
fn linked_checkout_events_use_the_registration_and_invalidation_scope() -> Result<()> {
    isolated_app_data_dir(|| {
        let tmp = tempfile::tempdir()?;
        invoke_bash_at_dir(
            "git init main && cd main && git commit --allow-empty -m init",
            tmp.path(),
        );
        let main = tmp.path().join("main");
        let ctx = Context::open(&main)?;
        let (out, mut events) = mpsc::unbounded_channel();
        let repo = ctx.repo.get()?;
        let monitor = repo.monitor(Default::default())?;
        let mut state = State::new(&repo, out);
        let mut publish = |kind| {
            let outcome = Outcome {
                other_worktrees: vec![WorktreeChanges {
                    registration: Some("linked".into()),
                    git_dir: main.join(".git/worktrees/linked"),
                    worktree: tmp.path().join("moved"),
                    kind,
                }],
                ..Default::default()
            };
            state.publish(&monitor, outcome);
        };
        for kind in [
            WorktreeChange::Added,
            WorktreeChange::Moved {
                previous_worktree: tmp.path().join("linked"),
            },
        ] {
            publish(kind);
            assert!(matches!(
                events.try_recv()?,
                Event::Git(GitChanges {
                    workspace: true,
                    ..
                })
            ));
            assert!(
                matches!(events.try_recv()?, Event::Worktree(Checkout::Linked(name), paths) if name == "linked" && paths.is_empty())
            );
        }
        publish(WorktreeChange::Changed(Changes::worktree_paths(["file"])));
        assert!(
            matches!(events.try_recv()?, Event::Worktree(Checkout::Linked(name), paths) if name == "linked" && paths == [Path::new("file")])
        );
        for changes in [
            Changes::index(),
            Changes {
                attributes: true,
                ..Default::default()
            },
            Changes {
                ignores: true,
                ..Changes::worktree_paths([".gitignore"])
            },
        ] {
            publish(WorktreeChange::Changed(changes));
            assert!(
                matches!(events.try_recv()?, Event::Worktree(Checkout::Linked(name), paths) if name == "linked" && paths.is_empty()),
                "index and rule changes refresh the whole checkout"
            );
        }
        for kind in [
            WorktreeChange::Changed(Changes {
                references: true,
                ..Default::default()
            }),
            WorktreeChange::Removed,
        ] {
            publish(kind);
            assert!(matches!(
                events.try_recv()?,
                Event::Git(GitChanges {
                    workspace: true,
                    ..
                })
            ));
            assert!(events.is_empty());
        }
        Ok(())
    })
}

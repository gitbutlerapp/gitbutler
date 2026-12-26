use std::sync::mpsc;

use but_ctx::{ProjectHandle, ProjectHandleOrLegacyProjectId};
use but_filemonitor::{Checkout, Event, GitChanges};
use but_settings::AppSettingsWithDiskSync;
use but_testsupport::{invoke_bash_at_dir, isolated_app_data_dir};

use crate::{Change, Handler};

#[test]
fn repository_metadata_reaches_the_frontend() -> anyhow::Result<()> {
    isolated_app_data_dir(|| {
        let tmp = tempfile::tempdir()?;
        invoke_bash_at_dir(
            "git init -b next main && cd main && git commit --allow-empty -m init",
            tmp.path(),
        );
        let main = tmp.path().join("main");
        let id = gix::open(&main)?.head_id()?.detach();
        let (tx, rx) = mpsc::channel();
        let handler = Handler::new(move |change| Ok(tx.send(change)?));
        let project =
            ProjectHandleOrLegacyProjectId::ProjectHandle(ProjectHandle::from_path(main)?);
        let settings =
            AppSettingsWithDiskSync::new_with_customization(tmp.path().join("config"), None)?;
        handler.handle(
            project.clone(),
            Event::Git(GitChanges {
                head: true,
                head_commit: Some(id),
                fetch: true,
                workspace: true,
                forge: false,
            }),
            settings.clone(),
        )?;
        let expected_sha = id.to_string();
        let events = rx.try_iter().collect::<Vec<_>>();
        assert_eq!(events.len(), 4);
        assert!(events.iter().any(|e| matches!(e, Change::GitFetch(_))));
        assert!(events.iter().any(
            |e| matches!(e, Change::GitHead { head: Some(head), .. } if head == "refs/heads/next")
        ));
        assert!(events.iter().any(
            |e| matches!(e, Change::GitActivity { head_sha, .. } if *head_sha == expected_sha)
        ));
        assert!(
            events
                .iter()
                .any(|e| matches!(e, Change::WorkspaceActivity { forge: false, .. })),
            "ordinary workspace activity does not request a forge refresh"
        );

        handler.handle(
            project,
            Event::Git(GitChanges {
                workspace: true,
                forge: true,
                ..Default::default()
            }),
            settings,
        )?;
        assert!(
            matches!(
                rx.try_recv()?,
                Change::WorkspaceActivity { forge: true, .. }
            ),
            "external forge mutations request a live listing refresh with the workspace reload"
        );
        Ok(())
    })
}

#[test]
fn linked_diffs_follow_the_registration_after_a_move() -> anyhow::Result<()> {
    isolated_app_data_dir(|| {
        let tmp = tempfile::tempdir()?;
        invoke_bash_at_dir(
            "git init main && cd main && git commit --allow-empty -m init && git worktree add ../linked && git worktree move ../linked ../moved",
            tmp.path(),
        );
        let project = ProjectHandleOrLegacyProjectId::ProjectHandle(ProjectHandle::from_path(
            tmp.path().join("main"),
        )?);
        let settings =
            AppSettingsWithDiskSync::new_with_customization(tmp.path().join("config"), None)?;
        let (tx, rx) = mpsc::channel();
        let handler = Handler::new(move |change| Ok(tx.send(change)?));
        let moved = tmp.path().join("moved");
        std::fs::write(moved.join("file"), "content")?;
        for paths in [vec!["file".into()], Vec::new()] {
            if paths.is_empty() {
                invoke_bash_at_dir("git add file", &moved);
            }
            handler.handle(
                project.clone(),
                Event::Worktree(Checkout::Linked("linked".into()), paths.clone()),
                settings.clone(),
            )?;
            let Change::LinkedWorktreeChanges {
                worktree,
                changes,
                changed_paths,
                ..
            } = rx.try_recv()?
            else {
                anyhow::bail!("expected a linked checkout diff");
            };
            assert_eq!(worktree, "linked");
            assert_eq!(changed_paths.as_ref(), paths);
            assert!(
                changes
                    .worktree_changes
                    .changes
                    .iter()
                    .any(|change| change.path_bytes == "file")
            );
            assert!(
                changes
                    .assignments
                    .iter()
                    .any(|assignment| assignment.path == "file" && assignment.stack_id.is_none())
            );
        }
        Ok(())
    })
}

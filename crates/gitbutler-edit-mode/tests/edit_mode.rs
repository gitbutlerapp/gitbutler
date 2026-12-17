use anyhow::{Context as _, Result, anyhow};
use bstr::BString;
use but_core::{
    RefMetadata, RepositoryExt,
    ref_metadata::{
        ProjectMeta, StackId, WorkspaceCommitRelation, WorkspaceStack, WorkspaceStackBranch,
    },
};
use but_ctx::Context;
use but_meta::VirtualBranchesMetadata;
use but_testsupport::{gix_testtools, open_repo, visualize_commit_graph};
use gitbutler_edit_mode::commands::{
    abort_and_return_to_workspace, enter_edit_mode, save_and_return_to_workspace,
};
use gitbutler_operating_modes::{
    EditModeMetadata, read_edit_mode_metadata, write_edit_mode_metadata,
};
use gitbutler_oplog::OplogExt as _;
use snapbox::prelude::*;
use tempfile::TempDir;

fn command_ctx(folder: &str) -> Result<(Context, TempDir)> {
    let folder = folder.to_owned();
    let folder_for_post = folder.clone();
    let (tmp, _) = gix_testtools::scripted_fixture_writable_with_args_with_post(
        "edit_mode.sh",
        None::<String>,
        gix_testtools::Creation::Execute,
        3,
        move |fixture| {
            if fixture.is_uninitialized() {
                let repo = open_repo(&fixture.path().join(&folder_for_post))?;
                seed_metadata(&repo)?;
            }
            Ok(())
        },
    )
    .map_err(anyhow::Error::from_boxed)?;
    let repo = open_repo(&gix::path::realpath(tmp.path())?.join(&folder))?;
    let ctx = Context::from_repo_for_testing(repo)?;
    Ok((ctx, tmp))
}

fn seed_metadata(repo: &gix::Repository) -> Result<()> {
    let mut meta = VirtualBranchesMetadata::from_path(repo.gitbutler_storage_path()?)?;
    let mut ws = meta.workspace("refs/heads/gitbutler/workspace".try_into()?)?;
    ws.stacks.clear();
    ws.stacks.push(WorkspaceStack {
        id: StackId::from_number_for_testing(1),
        branches: vec![WorkspaceStackBranch {
            ref_name: "refs/heads/branchy".try_into()?,
            archived: false,
        }],
        workspacecommit_relation: WorkspaceCommitRelation::Merged,
    });
    if repo.try_find_reference("refs/heads/other")?.is_some() {
        let mut other = ws.stacks[0].clone();
        other.id = StackId::from_number_for_testing(2);
        other.branches[0].ref_name = "refs/heads/other".try_into()?;
        ws.stacks.push(other);
    }
    meta.set_workspace(&ws)?;
    meta.set_changed_to_necessitate_write();
    meta.write_unreconciled()?;
    ProjectMeta {
        target_ref: Some(but_core::ref_metadata::LocalRefName::new(
            "refs/heads/main".try_into()?,
        )?),
        target_commit_id: Some(repo.rev_parse_single("refs/remotes/origin/main")?.detach()),
        push_remote: Some("origin".to_owned()),
    }
    .persist(repo)?;
    Ok(())
}

fn stack_id(ws: &but_graph::Workspace) -> Result<StackId> {
    ws.stacks
        .first()
        .context("expected workspace stack")?
        .id
        .context("expected workspace stack id")
}

/// Seed the metadata that [`enter_edit_mode()`] normally writes.
///
/// Some fixtures start directly on `refs/heads/gitbutler/edit` with a hand-crafted
/// conflicted index, so running the normal entry command would replace the state the
/// test is trying to exercise. `save_and_return_to_workspace()` still needs this
/// metadata to know which stack and commit the edit branch belongs to.
///
/// `edit_commit_id` is the Git revision to record as the commit being edited. It is resolved
/// the same way as command input would be, allowing fixtures to name the original
/// edit target without hard-coding an object id.
fn seed_edit_mode_metadata(ctx: &Context, edit_commit_id: &str) -> Result<()> {
    let repo = ctx.repo.get()?;
    let edit_mode_metadata = EditModeMetadata {
        commit_oid: repo.rev_parse_single(edit_commit_id)?.detach(),
        stack_id: StackId::from_number_for_testing(1),
    };
    drop(repo);
    write_edit_mode_metadata(ctx, &edit_mode_metadata)?;
    Ok(())
}

/// Assert that every artifact [`enter_edit_mode`] creates has been removed, so leaving edit
/// mode never leaves a dangling ref or stale metadata behind.
fn assert_edit_mode_cleaned_up(ctx: &Context) -> Result<()> {
    let repo = ctx.repo.get()?;
    for ref_name in [
        "refs/heads/gitbutler/edit",
        "refs/gitbutler/edit-uncommitted-changes",
    ] {
        assert!(
            repo.try_find_reference(ref_name)?.is_none(),
            "{ref_name} should be removed when leaving edit mode"
        );
    }
    drop(repo);
    assert!(
        read_edit_mode_metadata(ctx).is_err(),
        "edit mode metadata should be removed when leaving edit mode"
    );
    Ok(())
}

/// The hunk assignments currently persisted for the workspace, as `(path, assigned)` pairs
/// sorted by path.
///
/// Reading assignments reconciles them with the worktree, which is what the desktop app does
/// on every refresh.
fn assignments(ctx: &Context, perm: &but_ctx::access::RepoShared) -> Result<Vec<(String, bool)>> {
    let context_lines = ctx.settings.context_lines;
    let (repo, ws, mut db) = ctx.workspace_and_db_mut_with_perm(perm)?;
    let (assignments, _) = but_hunk_assignment::assignments_with_fallback(
        db.hunk_assignments_mut()?,
        &repo,
        &ws,
        None::<Vec<but_core::TreeChange>>,
        context_lines,
    )?;
    let mut out = assignments
        .into_iter()
        .map(|assignment| (assignment.path, assignment.stack_id.is_some()))
        .collect::<Vec<_>>();
    out.sort();
    Ok(out)
}

/// Assign every uncommitted change to `stack_id`, like picking a lane for them in the UI.
fn assign_everything_to(
    ctx: &Context,
    perm: &but_ctx::access::RepoShared,
    stack_id: StackId,
) -> Result<()> {
    let context_lines = ctx.settings.context_lines;
    let (repo, ws, mut db) = ctx.workspace_and_db_mut_with_perm(perm)?;
    let (current, _) = but_hunk_assignment::assignments_with_fallback(
        db.hunk_assignments_mut()?,
        &repo,
        &ws,
        None::<Vec<but_core::TreeChange>>,
        context_lines,
    )?;
    let requests = current
        .into_iter()
        .map(|assignment| but_hunk_assignment::HunkAssignmentRequest {
            hunk_header: assignment.hunk_header,
            path_bytes: assignment.path_bytes,
            target: Some(but_hunk_assignment::HunkAssignmentTarget::Stack { stack_id }),
        })
        .collect();
    but_hunk_assignment::assign(
        db.hunk_assignments_mut()?,
        &repo,
        &ws,
        requests,
        context_lines,
    )?;
    Ok(())
}

/// Edit mode parks the uncommitted changes in a ref and checks them out of the worktree, so
/// while it is active the worktree no longer contains the changes the assignments describe.
/// Anything that recomputes assignments in that window - the file monitor does, on every
/// worktree write, via `gitbutler-watcher` - must not persist that view over the real one.
#[test]
fn assignments_survive_edit_mode() -> Result<()> {
    let (mut ctx, _tempdir) = command_ctx("conficted_entries_get_written_when_leaving_edit_mode")?;
    let repo = ctx.repo.get()?;
    let foobar = repo.head_commit()?.decode()?.parents().next().unwrap();
    let worktree_dir = repo.workdir().unwrap().to_owned();
    drop(repo);

    // An uncommitted change that has nothing to do with the commit being edited.
    std::fs::write(worktree_dir.join("assigned.txt"), "assigned to branchy\n")?;

    let mut guard = ctx.exclusive_worktree_access();
    let stack_id = {
        let (_repo, ws, _db) = ctx.workspace_and_db_with_perm(guard.read_permission())?;
        stack_id(&ws)?
    };
    assign_everything_to(&ctx, guard.read_permission(), stack_id)?;
    assert_eq!(
        assignments(&ctx, guard.read_permission())?,
        [("assigned.txt".to_owned(), true)],
        "the change starts out assigned to the stack"
    );

    enter_edit_mode(&mut ctx, foobar, stack_id, guard.write_permission())?;

    // Editing the commit's content is what the report does while in edit mode. Entering it on
    // an unconflicted commit checks that same commit out, so the working tree starts clean and
    // the recompute below would otherwise take the empty-changes early return.
    std::fs::write(worktree_dir.join("file"), "edited during edit mode\n")?;
    // The file monitor recomputes assignments on every worktree write, ignoring failures.
    let _ = assignments(&ctx, guard.read_permission());

    save_and_return_to_workspace(&mut ctx, guard.write_permission())?;

    assert_eq!(
        assignments(&ctx, guard.read_permission())?,
        [("assigned.txt".to_owned(), true)],
        "leaving edit mode restores the change to the worktree with its branch still assigned"
    );
    Ok(())
}

/// Aborting throws the edit away rather than keeping it, but it restores the same parked
/// changes, so their assignments have to survive that exit too.
#[test]
fn assignments_survive_aborting_edit_mode() -> Result<()> {
    let (mut ctx, _tempdir) = command_ctx("conficted_entries_get_written_when_leaving_edit_mode")?;
    let repo = ctx.repo.get()?;
    let foobar = repo.head_commit()?.decode()?.parents().next().unwrap();
    let worktree_dir = repo.workdir().unwrap().to_owned();
    drop(repo);

    std::fs::write(worktree_dir.join("assigned.txt"), "assigned to branchy\n")?;

    let mut guard = ctx.exclusive_worktree_access();
    let stack_id = {
        let (_repo, ws, _db) = ctx.workspace_and_db_with_perm(guard.read_permission())?;
        stack_id(&ws)?
    };
    assign_everything_to(&ctx, guard.read_permission(), stack_id)?;

    enter_edit_mode(&mut ctx, foobar, stack_id, guard.write_permission())?;

    std::fs::write(worktree_dir.join("file"), "edited during edit mode\n")?;
    let _ = assignments(&ctx, guard.read_permission());

    // Those edits are what makes the abort need forcing.
    abort_and_return_to_workspace(&mut ctx, true, guard.write_permission())?;

    assert_eq!(
        assignments(&ctx, guard.read_permission())?,
        [("assigned.txt".to_owned(), true)],
        "aborting edit mode restores the change with its branch still assigned"
    );
    Ok(())
}

#[test]
fn finish_merges_saved_changes_using_workspace_attributes() -> Result<()> {
    let (mut ctx, _tmp) = command_ctx("finish_merge")?;
    let repo = ctx.repo.get()?;
    let commit = repo.rev_parse_single("branchy^")?.detach();
    let dir = repo.workdir().unwrap().to_owned();
    drop(repo);
    let mut guard = ctx.exclusive_worktree_access();
    let stack = StackId::from_number_for_testing(1);
    for name in ["text", "union", "binary"] {
        std::fs::write(dir.join(name), "saved\n")?;
    }
    let shared = std::fs::read_to_string(dir.join("shared"))?.replace("\n8\n", "\nsaved\n");
    std::fs::write(dir.join("shared"), shared)?;
    enter_edit_mode(&mut ctx, commit, stack, guard.write_permission())?;
    for name in ["text", "union", "binary"] {
        std::fs::write(dir.join(name), "edited\n")?;
    }
    save_and_return_to_workspace(&mut ctx, guard.write_permission())?;
    let read = |name| std::fs::read_to_string(dir.join(name));
    let markers = "<<<<<<< ours\nsaved\n||||||| ancestor\nbase\n=======\nedited\n>>>>>>> theirs\n";
    assert_eq!(read("text")?, markers);
    assert_eq!(read("union")?, "saved\nedited\n");
    assert_eq!(
        read("shared")?,
        "branchy\n2\n3\n4\n5\n6\n7\nsaved\n9\n10\n11\n12\n13\n14\nother\n"
    );
    Ok(())
}

#[test]
fn basic_leaving_edit_mode() -> Result<()> {
    let (mut ctx, _tempdir) = command_ctx("conficted_entries_get_written_when_leaving_edit_mode")?;
    let repo = ctx.repo.get()?;

    let foobar = repo.head_commit()?.decode()?.parents().next().unwrap();

    let worktree_dir = repo.workdir().unwrap().to_owned();
    drop(repo);
    let mut guard = ctx.exclusive_worktree_access();
    let stack_id = {
        let (_repo, ws, _db) = ctx.workspace_and_db_with_perm(guard.read_permission())?;
        stack_id(&ws)?
    };
    enter_edit_mode(&mut ctx, foobar, stack_id, guard.write_permission())?;

    std::fs::write(worktree_dir.join("file"), "edited during edit mode\n")?;
    std::fs::write(worktree_dir.join("newfile"), "created during edit mode\n")?;

    save_and_return_to_workspace(&mut ctx, guard.write_permission())?;

    let repo = ctx.repo.get()?;
    let blob = repo.rev_parse_single(b"HEAD^{/foobar}:file")?.object()?;
    snapbox::assert_data_eq!(
        &*blob.data,
        snapbox::str![[r#"
edited during edit mode

"#]]
    );
    let blob = repo.rev_parse_single(b"HEAD^{/foobar}:newfile")?.object()?;
    snapbox::assert_data_eq!(
        &*blob.data,
        snapbox::str![[r#"
created during edit mode

"#]]
    );

    Ok(())
}

#[test]
fn uncommitted_workspace_changes_return_after_leaving_edit_mode() -> Result<()> {
    let (mut ctx, _tempdir) = command_ctx("conficted_entries_get_written_when_leaving_edit_mode")?;
    let repo = ctx.repo.get()?;
    let foobar = repo.head_commit()?.decode()?.parents().next().unwrap();
    let worktree_dir = repo.workdir().unwrap().to_owned();
    drop(repo);

    std::fs::write(worktree_dir.join("file"), "changed in the workspace\n")?;
    std::fs::write(worktree_dir.join("untracked"), "added in the workspace\n")?;
    let mut guard = ctx.exclusive_worktree_access();
    let stack_id = {
        let (_repo, ws, _db) = ctx.workspace_and_db_with_perm(guard.read_permission())?;
        stack_id(&ws)?
    };
    enter_edit_mode(&mut ctx, foobar, stack_id, guard.write_permission())?;
    assert!(
        !worktree_dir.join("untracked").exists(),
        "edit mode checks out the edited commit without the workspace's changes"
    );

    std::fs::write(worktree_dir.join("newfile"), "created during edit mode\n")?;
    save_and_return_to_workspace(&mut ctx, guard.write_permission())?;

    let read = |name: &str| std::fs::read_to_string(worktree_dir.join(name));
    // The workspace's own changes are carried over the rewritten commit.
    snapbox::assert_data_eq!(
        read("file")? + &read("untracked")? + &read("newfile")?,
        snapbox::str![[r#"
changed in the workspace
added in the workspace
created during edit mode

"#]]
    );
    Ok(())
}

#[test]
fn locked_index_rejects_enter_edit_mode_without_changes() -> Result<()> {
    assert_locked_index_rejects_enter_edit_mode(false)
}

#[test]
#[cfg(unix)]
fn locked_symlinked_index_rejects_enter_edit_mode_without_changes() -> Result<()> {
    assert_locked_index_rejects_enter_edit_mode(true)
}

/// Hold the index lock externally and assert that edit-mode entry fails without writing
/// anything, then succeeds once the lock is released. With `symlink_index`, the index is a
/// symlink and the lock is held on its target, where checkout would take it.
fn assert_locked_index_rejects_enter_edit_mode(symlink_index: bool) -> Result<()> {
    let (mut ctx, _tempdir) = command_ctx("conficted_entries_get_written_when_leaving_edit_mode")?;
    let repo = ctx.repo.get()?;
    let commit_to_edit = repo.head_commit()?.decode()?.parents().next().unwrap();
    let worktree_file = repo
        .workdir()
        .context("non-bare test repository")?
        .join("file");
    let worktree_before = std::fs::read(&worktree_file)?;
    let index_path = repo.index_path();
    let locked_index_path = if symlink_index {
        let target = index_path.with_file_name("index-target");
        std::fs::rename(&index_path, &target)?;
        #[cfg(unix)]
        std::os::unix::fs::symlink("index-target", &index_path)?;
        target
    } else {
        index_path.clone()
    };
    #[expect(deprecated)]
    let git2_index_path = ctx
        .git2_repo
        .get()?
        .index()?
        .path()
        .map(std::fs::canonicalize)
        .transpose()?;
    assert_eq!(
        git2_index_path,
        Some(index_path.canonicalize()?),
        "the probe must lock the index that checkout writes"
    );
    let index_before = std::fs::read(&index_path)?;
    let head_name_before = repo.head_name()?.context("symbolic HEAD")?;
    let head_id_before = repo.head_id()?.detach();
    let head_ref_id_before = repo.find_reference(&head_name_before)?.id().detach();
    drop(repo);
    let oplog_head_before = ctx.oplog_head()?;

    let external_lock = gix::lock::File::acquire_to_update_resource(
        &locked_index_path,
        gix::lock::acquire::Fail::Immediately,
        None,
        gix::fs::SharedPermissions::Umask,
    )?;
    let mut guard = ctx.exclusive_worktree_access();
    let stack_id = {
        let (_repo, ws, _db) = ctx.workspace_and_db_with_perm(guard.read_permission())?;
        stack_id(&ws)?
    };
    let error = enter_edit_mode(&mut ctx, commit_to_edit, stack_id, guard.write_permission())
        .expect_err("an external index lock must reject edit-mode entry");
    assert!(
        format!("{error:#}").contains("locked"),
        "the failure names the index lock: {error:#}"
    );

    let repo = ctx.repo.get()?;
    let unchanged = "the probe fails before anything is written";
    assert_eq!(
        std::fs::read(&worktree_file)?,
        worktree_before,
        "{unchanged}"
    );
    assert_eq!(std::fs::read(&index_path)?, index_before, "{unchanged}");
    assert_eq!(
        repo.head_name()?,
        Some(head_name_before.clone()),
        "{unchanged}"
    );
    assert_eq!(repo.head_id()?.detach(), head_id_before, "{unchanged}");
    assert_eq!(
        repo.find_reference(&head_name_before)?.id().detach(),
        head_ref_id_before,
        "{unchanged}"
    );
    assert!(
        external_lock.lock_path().exists(),
        "the external lock must stay in place"
    );
    drop(repo);
    assert_edit_mode_cleaned_up(&ctx)?;
    assert_eq!(
        ctx.oplog_head()?,
        oplog_head_before,
        "no snapshot for a failed entry"
    );

    drop(external_lock);
    enter_edit_mode(&mut ctx, commit_to_edit, stack_id, guard.write_permission())?;
    let repo = ctx.repo.get()?;
    assert_eq!(
        repo.head_name()?.map(|name| name.to_string()),
        Some("refs/heads/gitbutler/edit".to_owned()),
        "the retry enters edit mode once the lock is released"
    );
    assert!(
        repo.try_find_reference("refs/heads/gitbutler/edit")?
            .is_some(),
        "the retry creates the edit branch"
    );
    drop(repo);
    assert_eq!(
        read_edit_mode_metadata(&ctx)?.commit_oid,
        commit_to_edit,
        "the retry records the commit being edited"
    );
    Ok(())
}

#[test]
fn evolution_parents_written() -> Result<()> {
    let (mut ctx, _tempdir) = command_ctx("conficted_entries_get_written_when_leaving_edit_mode")?;
    let repo = ctx.repo.get()?;

    let foobar = repo.rev_parse_single(b"HEAD^{/foobar}")?.detach();

    let worktree_dir = repo.workdir().unwrap().to_owned();
    drop(repo);
    let mut guard = ctx.exclusive_worktree_access();
    let stack_id = {
        let (_repo, ws, _db) = ctx.workspace_and_db_with_perm(guard.read_permission())?;
        stack_id(&ws)?
    };
    enter_edit_mode(&mut ctx, foobar, stack_id, guard.write_permission())?;

    std::fs::write(worktree_dir.join("file"), "edited during edit mode\n")?;

    save_and_return_to_workspace(&mut ctx, guard.write_permission())?;

    let repo = ctx.repo.get()?;
    let session = git_meta_lib::Session::open(repo.path())?;
    let evolution_parent = session
        .target(&git_meta_lib::Target::commit(
            &repo
                .rev_parse_single(b"HEAD^{/foobar}")?
                .to_hex()
                .to_string(),
        )?)
        .get_value("evolution-parent")?;
    snapbox::assert_data_eq!(
        evolution_parent.to_debug(),
        snapbox::str![[r#"
Some(
    Set(
        {
            "26804c33bfc7bf602e778b8dd847283bbf886b6a",
        },
    ),
)

"#]]
    );

    Ok(())
}

#[test]
fn multiple_commits_created_during_edit_mode() -> Result<()> {
    let (mut ctx, _tempdir) = command_ctx("conficted_entries_get_written_when_leaving_edit_mode")?;
    let repo = ctx.repo.get()?;

    let foobar = repo.head_commit()?.decode()?.parents().next().unwrap();

    let worktree_dir = repo.workdir().unwrap().to_owned();
    drop(repo);
    let mut guard = ctx.exclusive_worktree_access();
    let stack_id = {
        let (_repo, ws, _db) = ctx.workspace_and_db_with_perm(guard.read_permission())?;
        stack_id(&ws)?
    };
    enter_edit_mode(&mut ctx, foobar, stack_id, guard.write_permission())?;

    let repo = ctx.repo.get()?;
    let commit = gix::objs::Commit::try_from(repo.find_commit(foobar)?.decode()?)?;
    let first_id = repo.write_object(gix::objs::Commit {
        message: BString::from(b"first commit added"),
        parents: [foobar].into(),
        ..commit.clone()
    })?;
    let second_id = repo.write_object(gix::objs::Commit {
        message: BString::from(b"second commit added"),
        parents: [first_id.detach()].into(),
        ..commit
    })?;
    repo.edit_reference(
        gix::refs::transaction::RefEdit::update(
            "HEAD".try_into().unwrap(),
            second_id.detach(),
            gix::refs::transaction::PreviousValue::Any,
            b"arbitrary message".as_slice(),
        )
        .with_deref(true),
    )?;
    drop(repo);

    std::fs::write(worktree_dir.join("file"), "edited during edit mode\n")?;

    save_and_return_to_workspace(&mut ctx, guard.write_permission())?;

    let repo = &*ctx.repo.get()?;
    snapbox::assert_data_eq!(
        visualize_commit_graph(repo, "refs/heads/gitbutler/workspace")?,
        snapbox::str![[r#"
* 33e3bfc (HEAD -> gitbutler/workspace) GitButler Workspace Commit
* f6d3539 (branchy) second commit added
* d39dd61 first commit added
* 26804c3 foobar
* 7950f06 (origin/main, origin/HEAD, main, gitbutler/target) init

"#]]
    );
    // As usual, any uncommitted changes (to "file" in this test) is applied
    // onto the HEAD commit at the time of exiting edit mode.
    let blob = repo.rev_parse_single(b"HEAD^{/second}:file")?.object()?;
    snapbox::assert_data_eq!(
        &*blob.data,
        snapbox::str![[r#"
edited during edit mode

"#]]
    );
    // Rebase also happens correctly.
    let blob = repo.rev_parse_single(b"HEAD:file")?.object()?;
    snapbox::assert_data_eq!(
        &*blob.data,
        snapbox::str![[r#"
edited during edit mode

"#]]
    );

    Ok(())
}

#[test]
fn apply_commit_on_itself() -> Result<()> {
    let (mut ctx, _tempdir) = command_ctx("conficted_entries_get_written_when_leaving_edit_mode")?;
    let repo = ctx.repo.get()?;

    let foobar = repo.head_commit()?.decode()?.parents().next().unwrap();

    drop(repo);
    let mut guard = ctx.exclusive_worktree_access();
    let stack_id = {
        let (_repo, ws, _db) = ctx.workspace_and_db_with_perm(guard.read_permission())?;
        stack_id(&ws)?
    };
    enter_edit_mode(&mut ctx, foobar, stack_id, guard.write_permission())?;

    let repo = ctx.repo.get()?;
    // Set HEAD to gitbutler/workspace, detached, to see what happens when we
    // try to apply itself on itself.
    let workspace_commit_id = repo
        .find_reference("refs/heads/gitbutler/workspace")?
        .peel_to_commit()?
        .id;
    repo.edit_reference(
        gix::refs::transaction::RefEdit::update(
            "HEAD".try_into().unwrap(),
            workspace_commit_id,
            gix::refs::transaction::PreviousValue::Any,
            b"arbitrary message".as_slice(),
        )
        .with_deref(true),
    )?;
    drop(repo);

    save_and_return_to_workspace(&mut ctx, guard.write_permission())?;

    let repo = &*ctx.repo.get()?;
    // It works, and the gitbutler/edit ref is cleaned up on the way out.
    snapbox::assert_data_eq!(
        visualize_commit_graph(repo, "refs/heads/gitbutler/workspace")?,
        snapbox::str![[r#"
* 16b549b (HEAD -> gitbutler/workspace) GitButler Workspace Commit
* 6eb9642 (branchy) GitButler Workspace Commit
* 26804c3 foobar
* 7950f06 (origin/main, origin/HEAD, main, gitbutler/target) init

"#]]
    );
    assert_edit_mode_cleaned_up(&ctx)?;

    Ok(())
}

// Fixture:
// * xxx (HEAD -> gitbutler/workspace) GitButler Workspace Commit
// * xxx foobar
// | * 1e2a3a8 (right) right
// |/
// | * f3d2634 (left) left
// |/
// * 7950f06 (origin/main, origin/HEAD, main) init
// Where "left" and "right" contain changes which conflict with each other
#[test]
fn conficted_entries_get_written_when_leaving_edit_mode() -> Result<()> {
    let (mut ctx, _tempdir) =
        command_ctx("conficted_entries_get_written_when_leaving_edit_mode_in_edit_mode")?;
    seed_edit_mode_metadata(&ctx, "refs/heads/branchy")?;
    let mut guard = ctx.exclusive_worktree_access();
    save_and_return_to_workspace(&mut ctx, guard.write_permission())?;

    let repo = ctx.repo.get()?;
    snapbox::assert_data_eq!(
        std::fs::read_to_string(repo.workdir().unwrap().join("conflict"))?,
        snapbox::str![[r#"
<<<<<<< ours
left
|||||||
=======
right
>>>>>>> theirs

"#]]
    );
    // Finishing leaves the index at the workspace's tree, without conflict stages.
    snapbox::assert_data_eq!(
        but_testsupport::visualize_index(&*repo.open_index()?),
        snapbox::str![[r#"
100644:4527bbc conflict
100644:6178079 file

"#]]
    );
    assert_eq!(
        but_testsupport::git_status(&repo)?,
        "",
        "the worktree matches the workspace"
    );

    Ok(())
}

#[test]
fn abort_requires_force_when_changes_were_made() -> Result<()> {
    let (mut ctx, _tempdir) = command_ctx("conficted_entries_get_written_when_leaving_edit_mode")?;
    let repo = ctx.repo.get()?;
    let foobar = repo.head_commit()?.decode()?.parents().next().unwrap();
    drop(repo);

    let mut guard = ctx.exclusive_worktree_access();
    let stack_id = {
        let (_repo, ws, _db) = ctx.workspace_and_db_with_perm(guard.read_permission())?;
        stack_id(&ws)?
    };
    enter_edit_mode(&mut ctx, foobar, stack_id, guard.write_permission())?;

    let repo = ctx.repo.get()?;
    snapbox::assert_data_eq!(
        repo.head_name()?.to_debug(),
        snapbox::str![[r#"
Some(
    FullName(
        "refs/heads/gitbutler/edit",
    ),
)

"#]]
    );
    let worktree_dir = repo.workdir().unwrap().to_owned();
    drop(repo);

    std::fs::write(worktree_dir.join("file"), "edited during edit mode\n")?;

    let result = abort_and_return_to_workspace(&mut ctx, false, guard.write_permission());
    snapbox::assert_data_eq!(
        result.as_ref().map(|_| ()).is_err().to_debug(),
        snapbox::str![[r#"
true

"#]]
    );
    let err = result
        .err()
        .ok_or_else(|| anyhow!("expected forced abort to fail without --force"))?;
    snapbox::assert_data_eq!(
        err.to_string(),
        snapbox::str!["The working tree differs from the original commit. A forced abort is necessary.
If you are seeing this message, please report it as a bug. The UI should have prevented this line getting hit."]
    );
    snapbox::assert_data_eq!(
        ctx.repo.get()?.head_name()?.to_debug(),
        snapbox::str![[r#"
Some(
    FullName(
        "refs/heads/gitbutler/edit",
    ),
)

"#]]
    );

    abort_and_return_to_workspace(&mut ctx, true, guard.write_permission())?;
    snapbox::assert_data_eq!(
        ctx.repo.get()?.head_name()?.to_debug(),
        snapbox::str![[r#"
Some(
    FullName(
        "refs/heads/gitbutler/workspace",
    ),
)

"#]]
    );
    // Leaving edit mode cleans up every edit-mode artifact instead of leaving them dangling.
    assert_edit_mode_cleaned_up(&ctx)?;

    Ok(())
}

#[test]
fn enter_edit_mode_checks_out_conflicted_commit() -> Result<()> {
    let (mut ctx, _tempdir) = command_ctx("enter_edit_mode_with_conflicted_commit")?;
    let repo = ctx.repo.get()?;
    let conflicted_commit = repo
        .find_reference("refs/tags/conflicted-target")?
        .peel_to_commit()?
        .id()
        .detach();

    drop(repo);

    let mut guard = ctx.exclusive_worktree_access();
    let stack_id = {
        let (_repo, ws, _db) = ctx.workspace_and_db_with_perm(guard.read_permission())?;
        stack_id(&ws)?
    };
    enter_edit_mode(
        &mut ctx,
        conflicted_commit,
        stack_id,
        guard.write_permission(),
    )?;

    let repo = ctx.repo.get()?;
    snapbox::assert_data_eq!(
        repo.head_name()?.to_debug(),
        snapbox::str![[r#"
Some(
    FullName(
        "refs/heads/gitbutler/edit",
    ),
)

"#]]
    );
    snapbox::assert_data_eq!(
        repo.head_commit()?.message()?.summary().to_debug(),
        snapbox::str![[r#"
"Changes to make millions"

"#]]
    );
    snapbox::assert_data_eq!(
        repo.head_commit()?.decode()?.extra_headers.to_debug(),
        snapbox::str![[r#"
[
    (
        "gitbutler-headers-version",
        "2",
    ),
    (
        "change-id",
        "00000000-0000-0000-0000-000000000001",
    ),
]

"#]]
    );

    snapbox::assert_data_eq!(
        std::fs::read_to_string(repo.path().parent().unwrap().join("conflict"))?,
        snapbox::str![[r#"
<<<<<<< New base: foobar
left
||||||| Common ancestor
base
=======
right
>>>>>>> Current commit: Changes to make millions

"#]]
    );
    drop(repo);

    abort_and_return_to_workspace(&mut ctx, true, guard.write_permission())?;
    snapbox::assert_data_eq!(
        ctx.repo.get()?.head_name()?.to_debug(),
        snapbox::str![[r#"
Some(
    FullName(
        "refs/heads/gitbutler/workspace",
    ),
)

"#]]
    );
    // Leaving edit mode cleans up every edit-mode artifact instead of leaving them dangling.
    assert_edit_mode_cleaned_up(&ctx)?;

    Ok(())
}

/// Like Git's forced checkout, entering edit mode removes untracked files and keeps ignored
/// ones, and records the conflict's stages in the index. Cancelling brings untracked files back.
#[test]
fn enter_and_cancel_keep_ignored_files_and_restore_untracked_ones() -> Result<()> {
    let (mut ctx, _tempdir) = command_ctx("enter_edit_mode_with_conflicted_commit")?;
    let repo = ctx.repo.get()?;
    let conflicted_commit = repo
        .find_reference("refs/tags/conflicted-target")?
        .peel_to_commit()?
        .id()
        .detach();
    let worktree = repo.workdir().context("non-bare")?.to_owned();
    std::fs::write(repo.git_dir().join("info").join("exclude"), "*.log\n")?;
    drop(repo);
    std::fs::write(worktree.join("untracked.txt"), "untracked\n")?;
    std::fs::write(worktree.join("ignored.log"), "ignored\n")?;

    let mut guard = ctx.exclusive_worktree_access();
    let stack_id = {
        let (_repo, ws, _db) = ctx.workspace_and_db_with_perm(guard.read_permission())?;
        stack_id(&ws)?
    };
    enter_edit_mode(
        &mut ctx,
        conflicted_commit,
        stack_id,
        guard.write_permission(),
    )?;

    let repo = ctx.repo.get()?;
    // The conflict is recorded as stages only, like a merge in Git.
    snapbox::assert_data_eq!(
        but_testsupport::visualize_index(&*repo.open_index()?),
        snapbox::str![[r#"
100644:df967b9 conflict:1
100644:45cf141 conflict:2
100644:c376d89 conflict:3

"#]]
    );
    // The untracked file is gone and the ignored one stays.
    snapbox::assert_data_eq!(
        status_with_ignored(&repo)?,
        snapbox::str![[r#"
UU conflict
!! ignored.log

"#]]
    );
    drop(repo);

    abort_and_return_to_workspace(&mut ctx, true, guard.write_permission())?;
    assert_eq!(
        std::fs::read_to_string(worktree.join("untracked.txt"))?,
        "untracked\n",
        "cancelling restores the untracked file"
    );
    assert_eq!(
        std::fs::read_to_string(worktree.join("ignored.log"))?,
        "ignored\n",
        "the ignored file was never touched"
    );
    Ok(())
}

fn status_with_ignored(repo: &gix::Repository) -> Result<String> {
    let out = but_testsupport::git(repo)
        .args(["status", "--porcelain", "--ignored"])
        .output()?;
    anyhow::ensure!(out.status.success(), "git status failed");
    Ok(String::from_utf8(out.stdout)?)
}

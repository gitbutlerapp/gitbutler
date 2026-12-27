use but_core::ref_metadata::{
    ProjectMeta, StackId, Workspace, WorkspaceCommitRelation, WorkspaceStack, WorkspaceStackBranch,
};
use but_db::{DbHandle, VirtualBranchesSnapshot};

#[test]
fn garbage_collect_removes_outside_workspace_stack_at_target() -> anyhow::Result<()> {
    let repo = but_testsupport::read_only_in_memory_scenario("single-branch-three-branch-stack")?;
    let target = repo.head_id()?.detach();
    let mut db = db_with_stacks(&[
        ("kept", target, WorkspaceCommitRelation::Merged),
        ("collected", target, WorkspaceCommitRelation::Outside),
    ])?;
    but_workspace::garbage_collect(&repo, &project_meta(target), &mut db)?;
    assert!(
        db.meta()
            .branch_opt("refs/heads/kept".try_into()?)?
            .is_some(),
        "applied stacks survive garbage collection"
    );
    assert!(
        db.meta()
            .branch_opt("refs/heads/collected".try_into()?)?
            .is_none(),
        "obsolete unapplied stacks are removed"
    );
    Ok(())
}

#[test]
fn garbage_collect_keeps_unrelated_stacks_and_prunes_integrated_ones() -> anyhow::Result<()> {
    let (repo, _tmp) = but_testsupport::writable_scenario("single-branch-three-branch-stack");
    let target = repo.head_id()?.detach();
    let orphan = repo
        .commit(
            "refs/heads/orphan",
            "unrelated root",
            repo.object_hash().empty_tree(),
            std::iter::empty::<gix::ObjectId>(),
        )?
        .detach();
    let mut db = db_with_stacks(&[
        ("orphan", orphan, WorkspaceCommitRelation::Outside),
        ("collected", target, WorkspaceCommitRelation::Outside),
    ])?;

    but_workspace::garbage_collect(&repo, &project_meta(target), &mut db)?;
    assert!(
        db.meta()
            .branch_opt("refs/heads/orphan".try_into()?)?
            .is_some(),
        "an unrelated stack has unintegrated history"
    );
    assert!(
        db.meta()
            .branch_opt("refs/heads/collected".try_into()?)?
            .is_none(),
        "unrelated history doesn't stop collection of another stack"
    );
    Ok(())
}

#[test]
fn garbage_collect_keeps_unintegrated_lower_branch_after_tip_deletion() -> anyhow::Result<()> {
    let (repo, _tmp) = but_testsupport::writable_scenario("single-branch-three-branch-stack");
    let target = repo.rev_parse_single("refs/heads/main")?.detach();
    let lower = repo.rev_parse_single("refs/heads/A")?.detach();
    let mut db = DbHandle::new_at_path(":memory:")?;
    let mut workspace = db.meta().workspace()?;
    workspace.stacks.push(WorkspaceStack {
        id: StackId::generate(),
        branches: vec![
            WorkspaceStackBranch {
                ref_name: "refs/heads/B".try_into()?,
                archived: false,
            },
            WorkspaceStackBranch {
                ref_name: "refs/heads/A".try_into()?,
                archived: false,
            },
        ],
        workspacecommit_relation: WorkspaceCommitRelation::Outside,
    });
    db.meta_mut()?.set_workspace(&workspace)?;
    repo.find_reference("refs/heads/B")?.delete()?;

    but_workspace::garbage_collect(&repo, &project_meta(target), &mut db)?;
    assert_eq!(
        db.meta().workspace()?.stacks,
        workspace.stacks,
        "A still has unintegrated commits even though B is gone and neither head has a stored OID"
    );

    but_workspace::garbage_collect(&repo, &project_meta(lower), &mut db)?;
    assert!(
        db.meta().workspace()?.stacks.is_empty(),
        "once A is integrated the missing tip no longer leaves a useful stack"
    );
    Ok(())
}

#[test]
fn garbage_collect_uses_legacy_oid_only_without_a_ref() -> anyhow::Result<()> {
    let repo = but_testsupport::read_only_in_memory_scenario("single-branch-three-branch-stack")?;
    let target = repo.rev_parse_single("refs/heads/B")?.detach();
    let ahead = repo.head_id()?.detach();
    let mut db = db_with_stacks(&[
        ("B", ahead, WorkspaceCommitRelation::Outside),
        ("deleted", ahead, WorkspaceCommitRelation::Outside),
    ])?;
    but_workspace::garbage_collect(&repo, &project_meta(target), &mut db)?;
    assert!(
        db.meta().branch_opt("refs/heads/B".try_into()?)?.is_none(),
        "the live ref at the target overrides the stale stored commit"
    );
    assert!(
        db.meta()
            .branch_opt("refs/heads/deleted".try_into()?)?
            .is_some(),
        "a historical commit beyond the target still protects a missing ref"
    );
    Ok(())
}

#[test]
fn garbage_collect_removes_outside_workspace_stack_with_missing_head() -> anyhow::Result<()> {
    let repo = but_testsupport::read_only_in_memory_scenario("single-branch-three-branch-stack")?;
    let target = repo.head_id()?.detach();
    let missing_head = gix::ObjectId::from_hex(b"30696678319e0fa3a20e54f22d47fc8cf1ceaade")?;
    let mut db = db_with_stacks(&[("missing", missing_head, WorkspaceCommitRelation::Outside)])?;
    but_workspace::garbage_collect(&repo, &project_meta(target), &mut db)?;
    assert!(
        db.virtual_branches()
            .get_snapshot()?
            .unwrap()
            .stacks
            .is_empty(),
        "unapplied stacks with missing heads are removed"
    );
    Ok(())
}

#[test]
fn garbage_collect_removes_outside_workspace_stack_with_broken_ref() -> anyhow::Result<()> {
    let (mut repo, _tmp) = but_testsupport::writable_scenario("single-branch-three-branch-stack");
    let target = repo.head_id()?.detach();
    let missing_head = gix::ObjectId::from_hex(b"30696678319e0fa3a20e54f22d47fc8cf1ceaade")?;
    repo.reference(
        "refs/heads/missing",
        missing_head,
        gix::refs::transaction::PreviousValue::Any,
        "test",
    )?;
    repo.reload()?;
    let mut db = db_with_stacks(&[("missing", target, WorkspaceCommitRelation::Outside)])?;
    but_workspace::garbage_collect(&repo, &project_meta(target), &mut db)?;
    assert!(
        db.virtual_branches()
            .get_snapshot()?
            .unwrap()
            .stacks
            .is_empty(),
        "unapplied stacks with broken refs are removed"
    );
    Ok(())
}

fn db_with_stacks(
    stacks: &[(&str, gix::ObjectId, WorkspaceCommitRelation)],
) -> anyhow::Result<DbHandle> {
    let mut workspace = Workspace::default();
    for (name, _, relation) in stacks {
        workspace.stacks.push(WorkspaceStack {
            id: StackId::generate(),
            branches: vec![WorkspaceStackBranch {
                ref_name: format!("refs/heads/{name}").try_into()?,
                archived: false,
            }],
            workspacecommit_relation: *relation,
        });
    }
    let mut snapshot = VirtualBranchesSnapshot::default().with_workspace(&workspace)?;
    for (head, (_, id, _)) in snapshot.heads.iter_mut().zip(stacks) {
        head.head_sha = id.to_string();
    }
    let mut db = DbHandle::new_at_path(":memory:")?;
    db.virtual_branches_mut()?.save_workspace(snapshot)?;
    Ok(db)
}

fn project_meta(target_commit_id: gix::ObjectId) -> ProjectMeta {
    ProjectMeta {
        target_commit_id: Some(target_commit_id),
        ..Default::default()
    }
}

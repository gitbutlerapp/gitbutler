use but_db::legacy::{Stack as LegacyStack, StackBranch};

#[test]
fn garbage_collect_removes_outside_workspace_stack_at_target() -> anyhow::Result<()> {
    let repo = but_testsupport::read_only_in_memory_scenario("four-commits")?;
    let target = repo.head_id()?.detach();
    let mut state = but_db::legacy::VirtualBranches::default();

    let workspace_stack = LegacyStack::new_with_just_heads(
        vec![StackBranch {
            head: target,
            name: "kept".into(),
            pr_number: None,
            archived: false,
            review_id: None,
        }],
        0,
        true,
    );
    let outside_stack = LegacyStack::new_with_just_heads(
        vec![StackBranch {
            head: target,
            name: "collected".into(),
            pr_number: None,
            archived: false,
            review_id: None,
        }],
        1,
        false,
    );
    let workspace_stack_id = workspace_stack.id;
    let outside_stack_id = outside_stack.id;
    state.branches.insert(workspace_stack_id, workspace_stack);
    state.branches.insert(outside_stack_id, outside_stack);

    let mut db = but_db::DbHandle::new_at_path(":memory:")?;
    db.virtual_branches_mut()?
        .replace_snapshot(&but_db::legacy::legacy_to_snapshot(&state)?)?;
    but_workspace::garbage_collect(&repo, &project_meta(target), &mut db)?;
    let stored = but_db::legacy::snapshot_to_legacy(
        &db.virtual_branches().get_snapshot()?.unwrap_or_default(),
    )?;

    assert!(
        stored.branches.contains_key(&workspace_stack_id),
        "applied stacks survive garbage collection"
    );
    assert!(
        !stored.branches.contains_key(&outside_stack_id),
        "obsolete unapplied stacks are removed"
    );
    Ok(())
}

#[test]
fn garbage_collect_removes_outside_workspace_stack_with_missing_head() -> anyhow::Result<()> {
    let repo = but_testsupport::read_only_in_memory_scenario("four-commits")?;
    let target = repo.head_id()?.detach();
    let missing_head = gix::ObjectId::from_hex(b"30696678319e0fa3a20e54f22d47fc8cf1ceaade")?;
    let mut state = but_db::legacy::VirtualBranches::default();
    let outside_stack = LegacyStack::new_with_just_heads(
        vec![StackBranch {
            head: missing_head,
            name: "missing".into(),
            pr_number: None,
            archived: false,
            review_id: None,
        }],
        0,
        false,
    );
    let outside_stack_id = outside_stack.id;
    state.branches.insert(outside_stack_id, outside_stack);

    let mut db = but_db::DbHandle::new_at_path(":memory:")?;
    db.virtual_branches_mut()?
        .replace_snapshot(&but_db::legacy::legacy_to_snapshot(&state)?)?;
    but_workspace::garbage_collect(&repo, &project_meta(target), &mut db)?;
    let stored = but_db::legacy::snapshot_to_legacy(
        &db.virtual_branches().get_snapshot()?.unwrap_or_default(),
    )?;

    assert!(
        !stored.branches.contains_key(&outside_stack_id),
        "obsolete unapplied stacks are removed"
    );
    Ok(())
}

#[test]
fn garbage_collect_removes_outside_workspace_stack_with_broken_ref() -> anyhow::Result<()> {
    let (mut repo, _tmp) = but_testsupport::writable_scenario("four-commits");
    let target = repo.head_id()?.detach();
    let missing_head = gix::ObjectId::from_hex(b"30696678319e0fa3a20e54f22d47fc8cf1ceaade")?;
    repo.reference(
        "refs/heads/missing",
        missing_head,
        gix::refs::transaction::PreviousValue::Any,
        "test",
    )?;
    repo.reload()?;
    let mut state = but_db::legacy::VirtualBranches::default();
    let outside_stack = LegacyStack::new_with_just_heads(
        vec![StackBranch {
            head: target,
            name: "missing".into(),
            pr_number: None,
            archived: false,
            review_id: None,
        }],
        0,
        false,
    );
    let outside_stack_id = outside_stack.id;
    state.branches.insert(outside_stack_id, outside_stack);

    let mut db = but_db::DbHandle::new_at_path(":memory:")?;
    db.virtual_branches_mut()?
        .replace_snapshot(&but_db::legacy::legacy_to_snapshot(&state)?)?;
    but_workspace::garbage_collect(&repo, &project_meta(target), &mut db)?;
    let stored = but_db::legacy::snapshot_to_legacy(
        &db.virtual_branches().get_snapshot()?.unwrap_or_default(),
    )?;

    assert!(
        !stored.branches.contains_key(&outside_stack_id),
        "obsolete unapplied stacks are removed"
    );
    Ok(())
}

fn project_meta(target_commit_id: gix::ObjectId) -> but_core::ref_metadata::ProjectMeta {
    but_core::ref_metadata::ProjectMeta {
        target_commit_id: Some(target_commit_id),
        ..Default::default()
    }
}

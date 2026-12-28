use but_core::{
    WORKSPACE_REF_NAME,
    ref_metadata::{StackId, WorkspaceCommitRelation, WorkspaceStack, WorkspaceStackBranch},
};

fn r(name: &str) -> &gix::refs::FullNameRef {
    name.try_into().expect("valid test reference")
}

#[test]
fn saving_a_workspace_supersedes_the_last_imported_toml() -> anyhow::Result<()> {
    let mut db = but_db::DbHandle::new_at_path(":memory:")?;
    db.virtual_branches_mut()?.set_state(&but_db::VbState {
        initialized: true,
        toml_last_seen_mtime_ns: Some(42),
        toml_last_seen_sha256: Some("old-hash".into()),
        ..Default::default()
    })?;
    let workspace = db.meta().workspace()?;
    db.meta_mut()?.set_workspace(&workspace)?;

    let state = db.virtual_branches().state()?.unwrap();
    assert_eq!(
        state.toml_last_seen_mtime_ns,
        Some(i64::MAX),
        "older clients must not re-import a stale TOML file"
    );
    assert_eq!(state.toml_last_seen_sha256, None, "no TOML was written");
    Ok(())
}

#[test]
fn stack_order_requires_a_permutation_and_rolls_back_on_failure() -> anyhow::Result<()> {
    let mut db = but_db::DbHandle::new_at_path(":memory:")?;
    let mut workspace = db.meta().workspace()?;
    let [first, second, unknown] = [1, 2, 3].map(StackId::from_number_for_testing);
    for (id, name) in [(first, "refs/heads/a"), (second, "refs/heads/b")] {
        workspace.stacks.push(WorkspaceStack {
            id,
            branches: vec![WorkspaceStackBranch {
                ref_name: r(name).to_owned(),
                archived: false,
            }],
            workspacecommit_relation: WorkspaceCommitRelation::Outside,
        });
    }
    db.meta_mut()?.set_workspace(&workspace)?;
    let mut before = db.virtual_branches().get_snapshot()?.unwrap();
    before.state.toml_last_seen_mtime_ns = Some(42);
    before.state.toml_last_seen_sha256 = Some("old-hash".into());
    db.virtual_branches_mut()?.set_state(&before.state)?;

    for ids in [vec![second], vec![second, second], vec![second, unknown]] {
        db.meta_mut()?
            .set_workspace_stack_order(ids)
            .expect_err("not a permutation");
        assert_eq!(
            db.virtual_branches().get_snapshot()?.as_ref(),
            Some(&before),
            "a rejected reorder must roll back both positions and the compatibility stamp"
        );
    }
    db.meta_mut()?.set_workspace_stack_order([second, first])?;
    let state = db.virtual_branches().state()?.unwrap();
    assert_eq!(
        state.toml_last_seen_mtime_ns,
        Some(i64::MAX),
        "older clients must honor the reordered stacks"
    );
    assert_eq!(state.toml_last_seen_sha256, None, "no TOML was written");
    Ok(())
}

#[test]
fn an_explicit_empty_workspace_is_distinct_from_initialized_storage() -> anyhow::Result<()> {
    let mut db = but_db::DbHandle::new_at_path(":memory:")?;
    let name = r(WORKSPACE_REF_NAME);
    db.virtual_branches_mut()?.set_state(&but_db::VbState {
        initialized: true,
        ..Default::default()
    })?;
    assert!(
        db.meta().workspace_opt()?.is_none(),
        "storage initialization alone does not create a workspace"
    );
    let workspace = db.meta().workspace()?;
    db.meta_mut()?.set_workspace(&workspace)?;
    let snapshot = db.virtual_branches().get_snapshot()?.unwrap();
    let stored = db
        .meta()
        .workspace_opt()?
        .expect("explicit empty workspace exists");
    assert!(stored.stacks.is_empty(), "no placeholder stack is needed");
    assert!(
        db.meta_mut()?.remove(r(WORKSPACE_REF_NAME))?,
        "an explicit workspace can be removed"
    );
    assert!(
        db.meta().workspace_opt()?.is_none(),
        "removed workspace stays absent"
    );
    assert!(
        !db.meta_mut()?.remove(name)?,
        "there is nothing left to remove"
    );
    db.virtual_branches_mut()?.replace_snapshot(&snapshot)?;
    assert!(
        db.meta().workspace_opt()?.is_some(),
        "restoring the snapshot restores the empty workspace"
    );
    Ok(())
}

#[test]
fn moving_and_renaming_a_branch_preserves_its_metadata() -> anyhow::Result<()> {
    let mut db = but_db::DbHandle::new_at_path(":memory:")?;
    let source = r("refs/heads/topic");
    let destination = r("refs/heads/renamed");
    let mut metadata = db.meta().branch(source)?;
    assert!(
        metadata.stack_id.is_none(),
        "a new branch has no owning stack yet"
    );
    metadata.branch.review.pull_request = Some(42);
    metadata.branch.review.review_id = Some("review-id".into());
    db.meta_mut()?.set_branch(&mut metadata)?;
    assert!(
        metadata.stack_id.is_some(),
        "saving the branch records its new stack for subsequent writes"
    );
    let mut workspace = db.meta().workspace()?;
    workspace.stacks = vec![WorkspaceStack {
        id: StackId::from_number_for_testing(1),
        branches: vec![WorkspaceStackBranch {
            ref_name: source.to_owned(),
            archived: false,
        }],
        workspacecommit_relation: WorkspaceCommitRelation::Merged,
    }];
    db.meta_mut()?.set_workspace(&workspace)?;
    assert_eq!(
        db.meta().branch(source)?.branch,
        metadata.branch,
        "moving branches between stacks keeps metadata"
    );
    db.meta_mut()?.set_branch(&mut metadata).expect_err(
        "a stale write must not follow the branch into another stack just because the name matches",
    );
    db.meta_mut()?.rename(source, destination)?;
    assert!(
        db.meta().branch_opt(source)?.is_none(),
        "rename removes the old metadata key"
    );
    assert_eq!(
        db.meta().branch(destination)?.branch,
        metadata.branch,
        "rename preserves branch data"
    );
    assert!(
        db.meta().workspace()?.stacks[0].branches[0].ref_name == destination,
        "workspace membership follows the renamed ref"
    );
    Ok(())
}

#[test]
fn rename_collision_leaves_metadata_and_order_unchanged() -> anyhow::Result<()> {
    let mut db = but_db::DbHandle::new_at_path(":memory:")?;
    let source = r("refs/heads/topic");
    let destination = r("refs/heads/existing");
    for name in [source, destination] {
        let mut metadata = db.meta().branch(name)?;
        db.meta_mut()?.set_branch(&mut metadata)?;
    }
    db.meta_mut()?
        .set_branch_stack_order(&[source.to_owned(), destination.to_owned()])?;
    let before = db.virtual_branches().get_snapshot()?;
    let order = db.meta().branch_stack_order(source)?;
    assert!(
        db.meta_mut()?.rename(source, destination).is_err(),
        "rename must reject an existing metadata key"
    );
    assert_eq!(
        db.virtual_branches().get_snapshot()?,
        before,
        "failed rename preserves branch data"
    );
    assert_eq!(
        db.meta().branch_stack_order(source)?,
        order,
        "failed rename preserves stack order"
    );

    let mut snapshot = before.expect("both branches were persisted");
    snapshot.heads.retain(|head| head.name != "existing");
    snapshot
        .stacks
        .retain(|stack| snapshot.heads.iter().any(|head| head.stack_id == stack.id));
    db.virtual_branches_mut()?.replace_snapshot(&snapshot)?;
    db.branch_order_mut()?
        .remove_reference("refs/heads/existing")?;
    db.meta_mut()?.rename(source, destination)?;
    assert!(
        db.meta().branch_opt(destination)?.is_some(),
        "removing the destination from both membership and order frees its name"
    );
    Ok(())
}

#[test]
fn remote_ref_names_are_preserved_and_rollback_does_not_write_a_mirror() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let mut db = but_db::DbHandle::new_in_directory(tmp.path())?;
    let signal = tmp
        .path()
        .join(but_project_handle::ProjectSignal::Workspace.file_name());
    let remote = r("refs/remotes/origin/topic");
    {
        let mut tx = db.transaction()?;
        let mut metadata = tx.meta().branch(remote)?;
        metadata.branch.review.pull_request = Some(42);
        tx.meta_mut()?.set_branch(&mut metadata)?;
        assert_eq!(
            tx.meta().branch(remote)?.branch.review.pull_request,
            Some(42),
            "remote refs retain their namespace"
        );
        assert!(
            !tmp.path().join("virtual_branches.toml").exists(),
            "uncommitted metadata must not be mirrored"
        );
        assert!(!signal.try_exists()?, "uncommitted metadata is silent");
        tx.rollback()?;
    }
    assert!(
        db.meta().branch_opt(remote)?.is_none(),
        "outer rollback discards nested metadata writes"
    );
    assert!(
        !tmp.path().join("virtual_branches.toml").exists(),
        "rollback must not create a TOML mirror"
    );
    assert!(!signal.try_exists()?, "rolled-back metadata is silent");
    Ok(())
}

#[test]
fn branch_order_signals_only_committed_changes() -> anyhow::Result<()> {
    use but_project_handle::{ProjectSignal, process_sentinel_token};

    let tmp = tempfile::tempdir()?;
    let mut db = but_db::DbHandle::new_in_directory(tmp.path())?;
    let signal = tmp.path().join(ProjectSignal::Workspace.file_name());
    let refs = ["refs/heads/A", "refs/heads/B", "refs/heads/C"].map(|name| r(name).to_owned());

    let mut tx = db.immediate_transaction()?;
    tx.meta_mut()?.set_branch_stack_order(&refs)?;
    assert!(!signal.try_exists()?, "the outer transaction is still open");
    tx.commit()?;
    assert_eq!(
        std::fs::read_to_string(&signal)?,
        process_sentinel_token(),
        "committed order notifies workspace readers"
    );
    std::fs::remove_file(&signal)?;

    db.meta_mut()?.set_branch_stack_order(&refs)?;
    db.meta_mut()?
        .remove_missing_branch_stack_order_references(&refs)?;
    assert!(!signal.try_exists()?, "an unchanged order is silent");

    db.meta_mut()?
        .remove_missing_branch_stack_order_references(&refs[..2])?;
    assert!(signal.try_exists()?, "pruning the tail changes the order");
    std::fs::remove_file(&signal)?;
    assert!(
        db.meta_mut()?.remove(refs[0].as_ref())?,
        "a branch with only order metadata was removed"
    );
    assert!(signal.try_exists()?, "removing an ordered branch notifies");
    std::fs::remove_file(&signal)?;
    assert!(
        !db.meta_mut()?.remove(refs[0].as_ref())?,
        "the branch is already gone"
    );
    assert!(!signal.try_exists()?, "removing an absent branch is silent");
    Ok(())
}

#[test]
fn local_names_that_look_qualified_do_not_alias_other_refs() -> anyhow::Result<()> {
    let mut db = but_db::DbHandle::new_at_path(":memory:")?;
    let refs = [
        "refs/heads/topic",
        "refs/heads/refs/heads/topic",
        "refs/heads/refs/remotes/origin/topic",
        "refs/remotes/origin/topic",
    ];
    for (i, name) in refs.iter().enumerate() {
        let mut metadata = db.meta().branch(r(name))?;
        metadata.branch.review.pull_request = Some(i);
        db.meta_mut()?.set_branch(&mut metadata)?;
    }
    let workspace = db.meta().workspace()?;
    for (i, name) in refs.iter().enumerate() {
        let metadata = db.meta().branch(r(name))?;
        assert_eq!(
            metadata.branch.review.pull_request,
            Some(i),
            "{name} keeps its own review"
        );
        assert_eq!(
            workspace.stacks[i].branches[0].ref_name.as_ref(),
            r(name),
            "{name} round-trips through workspace membership"
        );
    }
    Ok(())
}

#[test]
fn duplicate_names_keep_each_stacks_own_head_data() -> anyhow::Result<()> {
    for relation in [
        WorkspaceCommitRelation::Merged,
        WorkspaceCommitRelation::Outside,
    ] {
        let mut db = but_db::DbHandle::new_at_path(":memory:")?;
        let mut workspace = db.meta().workspace()?;
        workspace.stacks = [
            (1, "refs/heads/first", WorkspaceCommitRelation::Merged),
            (2, "refs/heads/second", relation),
        ]
        .into_iter()
        .map(|(id, tip, workspacecommit_relation)| WorkspaceStack {
            id: StackId::from_number_for_testing(id),
            branches: [tip, "refs/heads/shared"]
                .into_iter()
                .map(|name| WorkspaceStackBranch {
                    ref_name: r(name).to_owned(),
                    archived: false,
                })
                .collect(),
            workspacecommit_relation,
        })
        .collect();
        db.meta_mut()?.set_workspace(&workspace)?;
        let mut before = db
            .virtual_branches()
            .get_snapshot()?
            .expect("persisted workspace");
        for (index, head) in before.heads.iter_mut().enumerate() {
            head.head_sha = format!("{:040x}", index + 1);
            head.pr_number = Some(index as i64 + 10);
        }

        before.stacks[0].sort_order = 1;
        before.stacks[1].sort_order = 0;
        before.stacks.reverse();
        db.virtual_branches_mut()?.replace_snapshot(&before)?;
        assert_eq!(
            db.meta()
                .branch(r("refs/heads/shared"))?
                .branch
                .review
                .pull_request,
            Some(12),
            "lookup follows stack order instead of stack ID order"
        );
        let mut metadata = db.meta().branch(r("refs/heads/shared"))?;
        metadata.branch.review.pull_request = Some(42);
        db.meta_mut()?.set_branch(&mut metadata)?;
        before.heads[2].pr_number = Some(42);
        assert_eq!(
            db.meta()
                .branch(r("refs/heads/shared"))?
                .branch
                .review
                .pull_request,
            Some(42),
            "updating metadata changes the same stack that was read"
        );
        let workspace = db.meta().workspace()?;
        db.meta_mut()?.set_workspace(&workspace)?;
        assert_eq!(
            db.virtual_branches().get_snapshot()?,
            Some(before),
            "shared applied segments and stale unapplied copies preserve their own hashes and reviews"
        );
    }
    Ok(())
}

#[test]
fn a_stack_cannot_retain_the_same_branch_twice() -> anyhow::Result<()> {
    let mut db = but_db::DbHandle::new_at_path(":memory:")?;
    let mut workspace = db.meta().workspace()?;
    let branch = WorkspaceStackBranch {
        ref_name: r("refs/heads/topic").to_owned(),
        archived: false,
    };
    workspace.stacks.push(WorkspaceStack {
        id: StackId::from_number_for_testing(1),
        branches: vec![branch.clone(), branch],
        workspacecommit_relation: WorkspaceCommitRelation::Merged,
    });
    db.meta_mut()?.set_workspace(&workspace)?;
    assert_eq!(
        db.meta().workspace()?.stacks[0].branches.len(),
        1,
        "stale duplicates within a stack are removed before persisting its order"
    );
    Ok(())
}

#[test]
fn metadata_edits_preserve_targets_of_surviving_stacks() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let mut db = but_db::DbHandle::new_in_directory(tmp.path())?;
    let mut kept = db.meta().branch(r("refs/heads/kept"))?;
    db.meta_mut()?.set_branch(&mut kept)?;
    let conn = rusqlite::Connection::open(but_db::DbHandle::db_file_path(tmp.path()))?;
    conn.execute(
        "INSERT INTO vb_branch_targets (stack_id, remote_name, branch_name, remote_url, sha)
         SELECT id, 'origin', 'main', 'file:///origin', legacy_head_sha FROM vb_stacks",
        [],
    )?;

    let mut other = db.meta().branch(r("refs/heads/other"))?;
    db.meta_mut()?.set_branch(&mut other)?;
    let renamed = r("refs/heads/renamed");
    db.meta_mut()?.rename(other.ref_name.as_ref(), renamed)?;
    db.meta_mut()?.remove(renamed)?;
    let mut workspace = db.meta().workspace()?;
    workspace.stacks[0].workspacecommit_relation = WorkspaceCommitRelation::Merged;
    db.meta_mut()?.set_workspace(&workspace)?;
    assert!(
        conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM vb_branch_targets WHERE stack_id = ?1)",
            [kept.stack_id.expect("persisted branch").to_string()],
            |row| row.get::<_, bool>(0),
        )?,
        "replacing a surviving stack row would cascade-delete its target"
    );
    Ok(())
}

#[test]
fn read_only_metadata_accepts_databases_before_workspace_saved() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let mut db = but_db::DbHandle::new_in_directory(tmp.path())?;
    let name = r("refs/heads/topic");
    let mut metadata = db.meta().branch(name)?;
    metadata.branch.review.pull_request = Some(42);
    db.meta_mut()?.set_branch(&mut metadata)?;
    drop(db);

    // Observers open existing databases without applying new migrations.
    let path = but_db::DbHandle::db_file_path(tmp.path());
    rusqlite::Connection::open(&path)?
        .execute("ALTER TABLE vb_state DROP COLUMN workspace_saved", [])?;
    let db = but_db::DbHandle::open_existing_read_only_at_path(path)?;

    let metadata = db.meta().branch(name)?;
    assert_eq!(
        metadata.branch.review.pull_request,
        Some(42),
        "existing branch metadata remains readable without migrating"
    );
    let workspace = db
        .meta()
        .workspace_opt()?
        .expect("legacy stacks imply a workspace");
    assert_eq!(
        workspace.stacks[0].branches[0].ref_name.as_ref(),
        name,
        "workspace projection still sees the stored branches"
    );
    Ok(())
}

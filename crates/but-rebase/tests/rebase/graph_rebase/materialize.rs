//! Tests for `materialize` vs `materialize_without_checkout` behavior differences
use anyhow::{Context, Result};
use but_graph::Graph;
use but_rebase::graph_rebase::{Editor, Step};
use but_testsupport::{
    StackState, git_status, graph_tree, partial_clone_without, visualize_commit_graph_all,
    visualize_disk_tree_skip_dot_git,
};
use snapbox::IntoData;

use crate::{
    graph_rebase::add_stack_with_segments,
    utils::{fixture_writable, standard_options, target_meta},
};

fn worktree_fixture(
    name: &str,
) -> Result<(
    gix::Repository,
    tempfile::TempDir,
    std::mem::ManuallyDrop<but_meta::VirtualBranchesMetadata>,
    but_db::DbHandle,
)> {
    let (repo, tmp) = but_testsupport::writable_scenario_slow(name);
    let meta = but_meta::VirtualBranchesMetadata::from_path(repo.path().join(".git"))?;
    // Adoption already ran, so the fixture's worktrees count as active.
    let mut db = but_testsupport::project_db(&repo)?;
    db.worktree_meta_mut().mark_adopted()?;
    Ok((repo, tmp, std::mem::ManuallyDrop::new(meta), db))
}

/// Build the graph with all of the fixture's worktrees discovered from `db`.
fn graph_with_worktrees(
    repo: &gix::Repository,
    meta: &impl but_core::RefMetadata,
    db: &mut but_db::DbHandle,
) -> Result<Graph> {
    let options = but_graph::init::Options {
        worktrees: true,
        ..standard_options()
    };
    but_testsupport::graph_from_head(repo, meta, Default::default(), db, options)
}

fn linked_repo(repo: &gix::Repository, name: &str) -> Result<gix::Repository> {
    repo.worktrees()?
        .into_iter()
        .find(|proxy| proxy.id().is_ok_and(|id| id == name))
        .with_context(|| format!("missing worktree {name}"))?
        .into_repo()
        .map_err(Into::into)
}

#[test]
fn materialize_removes_dropped_commit_changes_from_worktree() -> Result<()> {
    let (repo, _tmpdir, mut meta, mut db) = fixture_writable("four-commits")?;
    let worktree = repo.workdir().unwrap();

    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
* 120e3a9 (HEAD -> main) c
* a96434e b
* d591dfe a
* 35b8235 base

"#]]
    );

    snapbox::assert_data_eq!(
        visualize_disk_tree_skip_dot_git(worktree)?.to_string(),
        snapbox::str![[r#"
.
├── .git:40755
├── a:100644
├── b:100644
├── base:100644
└── c:100644

"#]]
    );

    let graph = but_testsupport::graph_from_head(
        &repo,
        &*meta,
        Default::default(),
        &mut db,
        standard_options(),
    )?
    .validated()?;
    let mut ws = graph.into_workspace()?;
    let mut editor = Editor::create(&mut ws, &mut *meta, &repo, &mut db)?;

    // Drop the 'c' commit (HEAD)
    let c = repo.rev_parse_single("HEAD")?;
    let c_sel = editor.select_commit(c.detach())?;
    editor.replace_with_none(c_sel)?;

    let outcome = editor.rebase()?;
    let overlayed = graph_tree(&outcome.overlayed_graph()?).to_string();
    snapbox::assert_data_eq!(
        &overlayed,
        snapbox::str![[r#"

└── 👉►[0]:main[🌳]
    ├── ·a96434e (⌂)
    ├── ·d591dfe (⌂)
    └── 🏁·35b8235 (⌂)

"#]]
    );
    let mut outcome = outcome.materialize(Default::default())?;
    outcome.refresh_workspace(&repo)?;
    assert_eq!(overlayed, graph_tree(&outcome.workspace.graph).to_string());

    // After materialize, file 'c' should be GONE from worktree
    snapbox::assert_data_eq!(
        visualize_disk_tree_skip_dot_git(worktree)?.to_string(),
        snapbox::str![[r#"
.
├── .git:40755
├── a:100644
├── b:100644
└── base:100644

"#]]
    );

    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
* a96434e (HEAD -> main) b
* d591dfe a
* 35b8235 base

"#]]
    );

    Ok(())
}

#[test]
fn materialize_checkout_allows_current_head_to_be_replaced_with_none() -> Result<()> {
    let (repo, _tmpdir, mut meta, mut db) = fixture_writable("four-commits")?;
    let _worktree = repo.workdir().unwrap();

    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
* 120e3a9 (HEAD -> main) c
* a96434e b
* d591dfe a
* 35b8235 base

"#]]
    );

    let graph = but_testsupport::graph_from_head(
        &repo,
        &*meta,
        Default::default(),
        &mut db,
        standard_options(),
    )?
    .validated()?;
    let mut ws = graph.into_workspace()?;
    let mut editor = Editor::create(&mut ws, &mut *meta, &repo, &mut db)?;

    // Drop the 'c' commit (HEAD)
    let c = repo.rev_parse_single("HEAD")?;
    let c_sel = editor.select_commit(c.detach())?;
    editor.replace_with_none(c_sel)?;
    let head_ref_sel = editor.select_reference("refs/heads/main".try_into()?)?;
    editor.replace_with_none(head_ref_sel)?;

    let outcome = editor.rebase()?;
    let overlayed = graph_tree(&outcome.overlayed_graph()?).to_string();
    snapbox::assert_data_eq!(
        &overlayed,
        snapbox::str![[r#"

└── ►[0]:anon:
    ├── 👉·a96434e (⌂)
    ├── ·d591dfe (⌂)
    └── 🏁·35b8235 (⌂)

"#]]
    );

    outcome.materialize(Default::default())?;

    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
* a96434e (HEAD) b
* d591dfe a
* 35b8235 base

"#]]
    );

    Ok(())
}

#[test]
fn materialize_without_checkout_preserves_dropped_commit_changes_in_worktree() -> Result<()> {
    let (repo, _tmpdir, mut meta, mut db) = fixture_writable("four-commits")?;
    let worktree = repo.workdir().unwrap();

    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
* 120e3a9 (HEAD -> main) c
* a96434e b
* d591dfe a
* 35b8235 base

"#]]
    );

    snapbox::assert_data_eq!(
        visualize_disk_tree_skip_dot_git(worktree)?.to_string(),
        snapbox::str![[r#"
.
├── .git:40755
├── a:100644
├── b:100644
├── base:100644
└── c:100644

"#]]
    );

    let graph = but_testsupport::graph_from_head(
        &repo,
        &*meta,
        Default::default(),
        &mut db,
        standard_options(),
    )?
    .validated()?;
    let mut ws = graph.into_workspace()?;
    let mut editor = Editor::create(&mut ws, &mut *meta, &repo, &mut db)?;

    // Drop the 'c' commit (HEAD)
    let c = repo.rev_parse_single("HEAD")?;
    let c_sel = editor.select_commit(c.detach())?;
    editor.replace_with_none(c_sel)?;

    let outcome = editor.rebase()?;
    let overlayed = graph_tree(&outcome.overlayed_graph()?).to_string();
    snapbox::assert_data_eq!(
        &overlayed,
        snapbox::str![[r#"

└── 👉►[0]:main[🌳]
    ├── ·a96434e (⌂)
    ├── ·d591dfe (⌂)
    └── 🏁·35b8235 (⌂)

"#]]
    );
    let mut outcome = outcome.materialize_without_checkout()?;
    outcome.refresh_workspace(&repo)?;
    assert_eq!(overlayed, graph_tree(&outcome.workspace.graph).to_string());

    // After materialize_without_checkout, file 'c' should STILL exist in worktree
    snapbox::assert_data_eq!(
        visualize_disk_tree_skip_dot_git(worktree)?.to_string(),
        snapbox::str![[r#"
.
├── .git:40755
├── a:100644
├── b:100644
├── base:100644
└── c:100644

"#]]
    );

    // But the commit graph should still be updated (refs moved)
    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
* a96434e (HEAD -> main) b
* d591dfe a
* 35b8235 base

"#]]
    );

    Ok(())
}

#[test]
fn both_methods_update_references_identically() -> Result<()> {
    // Test with materialize
    let (ref_after_materialize, overlayed_materialize) = {
        let (repo, _tmpdir, mut meta, mut db) = fixture_writable("four-commits")?;

        let graph = but_testsupport::graph_from_head(
            &repo,
            &*meta,
            Default::default(),
            &mut db,
            standard_options(),
        )?
        .validated()?;
        let mut ws = graph.into_workspace()?;
        let mut editor = Editor::create(&mut ws, &mut *meta, &repo, &mut db)?;

        let c = repo.rev_parse_single("HEAD")?;
        let c_sel = editor.select_commit(c.detach())?;
        editor.replace_with_none(c_sel)?;

        let outcome = editor.rebase()?;
        let overlayed = graph_tree(&outcome.overlayed_graph()?).to_string();
        let mut outcome = outcome.materialize(Default::default())?;
        outcome.refresh_workspace(&repo)?;
        assert_eq!(overlayed, graph_tree(&outcome.workspace.graph).to_string());

        (repo.rev_parse_single("main")?.detach(), overlayed)
    };

    // Test with materialize_without_checkout
    let (ref_after_materialize_without_checkout, overlayed_without_checkout) = {
        let (repo, _tmpdir, mut meta, mut db) = fixture_writable("four-commits")?;

        let graph = but_testsupport::graph_from_head(
            &repo,
            &*meta,
            Default::default(),
            &mut db,
            standard_options(),
        )?
        .validated()?;
        let mut ws = graph.into_workspace()?;
        let mut editor = Editor::create(&mut ws, &mut *meta, &repo, &mut db)?;

        let c = repo.rev_parse_single("HEAD")?;
        let c_sel = editor.select_commit(c.detach())?;
        editor.replace_with_none(c_sel)?;

        let outcome = editor.rebase()?;
        let overlayed = graph_tree(&outcome.overlayed_graph()?).to_string();
        let mut outcome = outcome.materialize_without_checkout()?;
        outcome.refresh_workspace(&repo)?;
        assert_eq!(overlayed, graph_tree(&outcome.workspace.graph).to_string());

        (repo.rev_parse_single("main")?.detach(), overlayed)
    };

    snapbox::assert_data_eq!(
        &overlayed_materialize,
        snapbox::str![[r#"

└── 👉►[0]:main[🌳]
    ├── ·a96434e (⌂)
    ├── ·d591dfe (⌂)
    └── 🏁·35b8235 (⌂)

"#]]
    );
    assert_eq!(overlayed_materialize, overlayed_without_checkout);

    // Both should update 'main' to the same commit
    assert_eq!(
        ref_after_materialize, ref_after_materialize_without_checkout,
        "Both methods should update references identically"
    );

    snapbox::assert_data_eq!(
        ref_after_materialize.to_string(),
        snapbox::str!["a96434e2505c2ea0896cf4f58fec0778e074d3da"]
    );

    Ok(())
}

#[test]
fn materialize_leaves_the_workspace_until_it_is_refreshed() -> Result<()> {
    let (repo, _tmpdir, mut meta, mut db) = fixture_writable("four-commits")?;

    let graph = but_testsupport::graph_from_head(
        &repo,
        &*meta,
        Default::default(),
        &mut db,
        standard_options(),
    )?
    .validated()?;
    let mut ws = graph.into_workspace()?;
    let before = graph_tree(&ws.graph).to_string();
    let mut editor = Editor::create(&mut ws, &mut *meta, &repo, &mut db)?;

    let c = repo.rev_parse_single("HEAD")?;
    let c_sel = editor.select_commit(c.detach())?;
    editor.replace_with_none(c_sel)?;

    let mut outcome = editor.rebase()?.materialize(Default::default())?;
    assert_eq!(
        repo.rev_parse_single("main")?.to_string(),
        "a96434e2505c2ea0896cf4f58fec0778e074d3da",
        "the references move"
    );

    // The workspace still has the dropped commit, as it was before the rebase.
    snapbox::assert_data_eq!(
        graph_tree(&outcome.workspace.graph).to_string(),
        snapbox::str![[r#"

└── 👉►[0]:main[🌳]
    ├── ·120e3a9 (⌂)
    ├── ·a96434e (⌂)
    ├── ·d591dfe (⌂)
    └── 🏁·35b8235 (⌂)

"#]]
    );
    assert_eq!(
        graph_tree(&outcome.workspace.graph).to_string(),
        before,
        "materializing doesn't refresh the workspace"
    );

    outcome.refresh_workspace(&repo)?;
    // Refreshed, it no longer has the dropped commit.
    snapbox::assert_data_eq!(
        graph_tree(&outcome.workspace.graph).to_string(),
        snapbox::str![[r#"

└── 👉►[0]:main[🌳]
    ├── ·a96434e (⌂)
    ├── ·d591dfe (⌂)
    └── 🏁·35b8235 (⌂)

"#]]
    );

    Ok(())
}

#[test]
fn materialize_repoints_head_when_checkout_reference_is_replaced() -> Result<()> {
    let (repo, _tmpdir, mut meta, mut db) = fixture_writable("four-commits")?;
    let replacement_ref = gix::refs::FullName::try_from("refs/heads/replacement")?;
    let head_before = repo.rev_parse_single("HEAD")?.detach();

    let graph = but_testsupport::graph_from_head(
        &repo,
        &*meta,
        Default::default(),
        &mut db,
        standard_options(),
    )?
    .validated()?;
    let mut ws = graph.into_workspace()?;
    let mut editor = Editor::create(&mut ws, &mut *meta, &repo, &mut db)?;

    editor.replace_reference(
        editor.select_reference("refs/heads/main".try_into()?)?,
        replacement_ref.clone(),
    )?;

    let outcome = editor.rebase()?;
    let overlayed = graph_tree(&outcome.overlayed_graph()?).to_string();
    snapbox::assert_data_eq!(
        &overlayed,
        snapbox::str![[r#"

└── 👉►[0]:replacement[🌳]
    ├── ·120e3a9 (⌂)
    ├── ·a96434e (⌂)
    ├── ·d591dfe (⌂)
    └── 🏁·35b8235 (⌂)

"#]]
    );
    assert_eq!(
        repo.head_name()?,
        Some(gix::refs::FullName::try_from("refs/heads/main")?),
        "overlay preview should not repoint HEAD before materialization"
    );

    let mut outcome = outcome.materialize(Default::default())?;

    outcome.refresh_workspace(&repo)?;
    assert_eq!(overlayed, graph_tree(&outcome.workspace.graph).to_string());
    assert_eq!(
        repo.head_name()?,
        Some(replacement_ref.clone()),
        "materialize should keep HEAD attached to the replacement checkout reference"
    );
    assert_eq!(
        repo.find_reference(replacement_ref.as_ref())?.id(),
        head_before,
        "replacement branch should point at the previous checkout commit"
    );
    assert!(
        repo.try_find_reference("refs/heads/main")?.is_none(),
        "replaced checkout branch should be deleted"
    );

    Ok(())
}

#[test]
fn materialize_without_checkout_does_not_repoint_head_when_checkout_reference_is_replaced()
-> Result<()> {
    let (repo, _tmpdir, mut meta, mut db) = fixture_writable("four-commits")?;
    let replacement_ref = gix::refs::FullName::try_from("refs/heads/replacement")?;

    let graph = but_testsupport::graph_from_head(
        &repo,
        &*meta,
        Default::default(),
        &mut db,
        standard_options(),
    )?
    .validated()?;
    let mut ws = graph.into_workspace()?;
    let mut editor = Editor::create(&mut ws, &mut *meta, &repo, &mut db)?;

    editor.replace_reference(
        editor.select_reference("refs/heads/main".try_into()?)?,
        replacement_ref.clone(),
    )?;

    let outcome = editor.rebase()?;
    outcome.materialize_without_checkout()?;

    assert_eq!(
        repo.head_name()?,
        Some(gix::refs::FullName::try_from("refs/heads/main")?),
        "materialize_without_checkout should leave the symbolic HEAD target untouched"
    );
    assert!(
        repo.try_find_reference(replacement_ref.as_ref())?.is_some(),
        "reference edits should still create the replacement branch"
    );
    assert!(
        repo.try_find_reference("refs/heads/main")?.is_none(),
        "reference edits should still delete the replaced branch"
    );

    Ok(())
}

#[test]
fn materialize_keeps_immutable_refs_unchanged_while_updating_local_refs() -> Result<()> {
    let (repo, _tmpdir, mut meta, mut db) = fixture_writable("workspace-with-empty-stack")?;
    add_stack_with_segments(&mut meta, 1, "stack-1", StackState::InWorkspace, &[]);
    add_stack_with_segments(&mut meta, 2, "stack-2", StackState::InWorkspace, &[]);
    let main_before = repo.rev_parse_single("main")?.detach();

    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
*   74bcc92 (HEAD -> gitbutler/workspace) GitButler Workspace Commit
|\  
* | 2169646 (stack-1) Commit D
* | 46ef828 Commit C
|/  
| * a0f2ac5 (origin/main, main) Commit X
|/  
* f555940 (stack-2) Commit A
* d664be0 Commit B
* fafd9d0 init

"#]]
        .raw()
    );

    let graph = but_testsupport::graph_from_head(
        &repo,
        &*meta,
        Default::default(),
        &mut db,
        standard_options(),
    )?
    .validated()?;
    let mut ws = graph.into_workspace()?;
    let mut editor = Editor::create(&mut ws, &mut *meta, &repo, &mut db)?;

    let stack_tip = repo.rev_parse_single("stack-2")?.detach();
    let stack_tip_sel = editor.select_commit(stack_tip)?;
    editor.replace_with_none(stack_tip_sel)?;

    let outcome = editor.rebase()?;
    outcome.materialize(Default::default())?;

    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
*   3cc8b6f (HEAD -> gitbutler/workspace) GitButler Workspace Commit
|\  
* | c869f24 (stack-1) Commit D
* | 07a9b49 Commit C
|/  
| * a0f2ac5 (origin/main, main) Commit X
| * f555940 Commit A
|/  
* d664be0 (stack-2) Commit B
* fafd9d0 init

"#]]
        .raw()
    );

    assert_eq!(repo.rev_parse_single("main")?, main_before);

    Ok(())
}

#[test]
fn materialize_does_not_delete_immutable_refs_removed_from_graph() -> Result<()> {
    let (repo, _tmpdir, mut meta, mut db) = fixture_writable("workspace-with-empty-stack")?;
    add_stack_with_segments(&mut meta, 1, "stack-1", StackState::InWorkspace, &[]);
    add_stack_with_segments(&mut meta, 2, "stack-2", StackState::InWorkspace, &[]);
    let main_ref = gix::refs::FullName::try_from("refs/heads/main")?;
    let main_before = repo.rev_parse_single("main")?.detach();

    let graph = but_testsupport::graph_from_head(
        &repo,
        &*meta,
        target_meta(&repo),
        &mut db,
        standard_options(),
    )?
    .validated()?;
    let mut ws = graph.into_workspace()?;
    let mut editor = Editor::create(&mut ws, &mut *meta, &repo, &mut db)?;

    let main_sel = editor.select_reference(main_ref.as_ref())?;
    editor.replace_with_none(main_sel)?;

    let outcome = editor.rebase()?;
    outcome.materialize(Default::default())?;

    assert_eq!(repo.rev_parse_single("main")?, main_before);

    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
*   74bcc92 (HEAD -> gitbutler/workspace) GitButler Workspace Commit
|\  
* | 2169646 (stack-1) Commit D
* | 46ef828 Commit C
|/  
| * a0f2ac5 (origin/main, main) Commit X
|/  
* f555940 (stack-2) Commit A
* d664be0 Commit B
* fafd9d0 init

"#]]
        .raw()
    );

    Ok(())
}

#[test]
fn visible_attached_and_detached_worktrees_follow_a_rewritten_commit() -> Result<()> {
    let (repo, _tmpdir, mut meta, mut db) = worktree_fixture("worktree-checkout-heads")?;
    let old_middle = repo.rev_parse_single("middle")?.detach();
    let attached_dir = repo.workdir().unwrap().join("wt");
    let detached_dir = repo.workdir().unwrap().join("wt-detached");
    let graph = graph_with_worktrees(&repo, &*meta, &mut db)?.validated()?;
    let mut ws = graph.into_workspace()?;
    let mut editor = Editor::create(&mut ws, &mut *meta, &repo, &mut db)?;

    let mut replacement = but_core::Commit::from_id(repo.rev_parse_single("middle")?)?;
    let a = repo.rev_parse_single("middle:a")?.detach();
    let mut tree = repo.edit_tree(replacement.tree)?;
    tree.remove("a")?;
    tree.upsert("a-renamed", gix::objs::tree::EntryKind::Blob, a)?;
    replacement.tree = tree.write()?.detach();
    replacement.message = "a rewritten".into();
    let replacement = repo.write_object(replacement.inner)?.detach();
    let old_middle_selector = editor.select_commit(old_middle)?;
    editor.amend_pick(old_middle_selector, replacement)?;
    editor.rebase()?.materialize(Default::default())?;

    let new_middle = repo.rev_parse_single("middle")?.detach();
    assert_ne!(new_middle, old_middle);

    let attached = gix::open(&attached_dir)?;
    assert_eq!(
        std::fs::read_to_string(attached.git_dir().join("HEAD"))?,
        "ref: refs/heads/middle\n"
    );
    assert_eq!(
        attached.head_name()?,
        Some("refs/heads/middle".try_into()?),
        "the branch-backed worktree stays attached"
    );
    assert_eq!(attached.head_id()?, new_middle);
    assert!(
        !attached_dir.join("a").exists(),
        "the attached worktree removes the rename source"
    );
    assert_eq!(
        std::fs::read_to_string(attached_dir.join("a-renamed"))?,
        "a\n",
        "the attached worktree writes the rename target"
    );
    // The attached worktree's index and files match its rewritten branch.
    snapbox::assert_data_eq!(git_status(&attached)?, snapbox::str![""]);

    let detached = gix::open(&detached_dir)?;
    assert_eq!(
        detached.head_name()?,
        None,
        "the detached worktree stays detached"
    );
    assert_eq!(detached.head_id()?, new_middle);
    assert_eq!(
        std::fs::read_to_string(detached.git_dir().join("HEAD"))?,
        format!("{new_middle}\n")
    );
    assert!(
        !detached_dir.join("a").exists(),
        "the detached worktree removes the rename source"
    );
    assert_eq!(
        std::fs::read_to_string(detached_dir.join("a-renamed"))?,
        "a\n",
        "the detached worktree writes the rename target"
    );
    // The detached worktree's index and files match its rewritten HEAD.
    snapbox::assert_data_eq!(git_status(&detached)?, snapbox::str![""]);
    Ok(())
}

#[test]
fn a_branch_checked_out_in_a_worktree_the_edit_does_not_move_is_not_deleted() -> Result<()> {
    let (repo, _tmpdir, mut meta, mut db) = worktree_fixture("worktree-checkout-heads")?;
    let middle = repo.rev_parse_single("middle")?.detach();
    repo.reference(
        "refs/heads/doomed",
        middle,
        gix::refs::transaction::PreviousValue::MustNotExist,
        "test setup",
    )?;

    let graph = but_testsupport::graph_from_head(
        &repo,
        &*meta,
        Default::default(),
        &mut db,
        standard_options(),
    )?
    .validated()?;
    let mut ws = graph.into_workspace()?;
    let mut editor = Editor::create(&mut ws, &mut *meta, &repo, &mut db)?;
    for refname in ["refs/heads/middle", "refs/heads/doomed"] {
        let selector = editor.select_reference(refname.try_into()?)?;
        editor.replace_with_none(selector)?;
    }
    let err = editor
        .rebase()?
        .materialize(Default::default())
        .expect_err("the worktree on middle isn't visible, so its HEAD can't move off it");

    assert!(
        err.to_string().contains("checked out"),
        "unexpected error: {err}"
    );
    assert!(
        repo.try_find_reference("middle")?.is_some(),
        "the checked-out branch stays"
    );
    assert!(
        repo.try_find_reference("doomed")?.is_some(),
        "a refused edit deletes nothing"
    );
    Ok(())
}

#[test]
fn changes_consumed_from_a_linked_worktree_cancel_during_its_checkout() -> Result<()> {
    let (repo, _tmpdir, mut meta, mut db) = worktree_fixture("worktree-partial-amend")?;
    let worktree_dir = repo.workdir().unwrap().join("wt");
    let middle = repo.rev_parse_single("middle")?.detach();

    // Stand in for `commit_amend_from_worktree`: bake the worktree's first hunk into
    // its branch and hand the checkout the matching additive merge base.
    let mut amended = but_core::Commit::from_id(repo.rev_parse_single("middle")?)?;
    let blob = repo
        .write_blob("line 1\nline 1.1\nline 2\nline 3\n")?
        .detach();
    let mut tree = repo.edit_tree(amended.tree)?;
    tree.upsert("test.txt", gix::objs::tree::EntryKind::Blob, blob)?;
    let consumed_tree = tree.write()?.detach();
    amended.tree = consumed_tree;
    amended.message = "base, with line 1.1".into();
    let amended = repo.write_object(amended.inner)?.detach();
    let graph = graph_with_worktrees(&repo, &*meta, &mut db)?.validated()?;
    let mut ws = graph.into_workspace()?;
    let mut editor = Editor::create(&mut ws, &mut *meta, &repo, &mut db)?;
    let middle_selector = editor.select_commit(middle)?;
    editor.amend_pick(middle_selector, amended)?;
    editor.set_worktree_merge_base_override(gix::bstr::BStr::new("wt"), consumed_tree)?;
    editor.rebase()?.materialize(Default::default())?;

    assert_eq!(repo.rev_parse_single("middle")?, amended);
    assert_eq!(
        std::fs::read_to_string(worktree_dir.join("test.txt"))?,
        "line 1\nline 1.1\nline 1.2\nline 2\nline 3\n",
        "only the hunk that wasn't consumed is left in the worktree - \
         without the merge-base override the consumed one is duplicated"
    );
    snapbox::assert_data_eq!(
        git_status(&linked_repo(&repo, "wt")?)?,
        snapbox::str![[r#"
 M test.txt

"#]]
    );
    Ok(())
}

#[test]
fn a_worktree_checks_out_what_its_checkout_is_set_to() -> Result<()> {
    let (repo, _tmpdir, mut meta, mut db) = worktree_fixture("worktree-checkout-heads")?;
    let worktree_dir = repo.workdir().unwrap().join("wt");
    let middle = repo.rev_parse_single("middle")?.detach();
    let base = repo.rev_parse_single("middle~1")?.detach();

    for (target, has_a) in [(middle, true), (base, false)] {
        let graph = graph_with_worktrees(&repo, &*meta, &mut db)?.validated()?;
        let mut ws = graph.into_workspace()?;
        let mut editor = Editor::create(&mut ws, &mut *meta, &repo, &mut db)?;
        editor.set_worktree_checkout(gix::bstr::BStr::new("wt"), target)?;
        editor.rebase()?.materialize(Default::default())?;

        let worktree = gix::open(&worktree_dir)?;
        assert_eq!(
            worktree.head_name()?,
            None,
            "a commit detaches the worktree, even the one its branch points to"
        );
        assert_eq!(worktree.head_id()?, target);
        assert_eq!(
            worktree_dir.join("a").exists(),
            has_a,
            "the worktree's files follow its new checkout"
        );
        snapbox::assert_data_eq!(git_status(&worktree)?, snapbox::str![""]);
        assert_eq!(
            repo.rev_parse_single("middle")?.detach(),
            middle,
            "the branch the worktree left stays where it was"
        );
    }
    Ok(())
}

#[test]
fn no_worktree_is_checked_out_if_a_partial_clone_lacks_files_for_one() -> Result<()> {
    let (repo, _tmpdir, mut meta, mut db) = worktree_fixture("worktree-checkout-heads")?;
    let base = repo.rev_parse_single("middle~1")?.detach();
    let tip = repo.rev_parse_single("HEAD")?.detach();
    let repo = partial_clone_without(&repo, "HEAD:b")?;

    let graph = graph_with_worktrees(&repo, &*meta, &mut db)?.validated()?;
    let mut ws = graph.into_workspace()?;
    let mut editor = Editor::create(&mut ws, &mut *meta, &repo, &mut db)?;
    editor.set_worktree_checkout(gix::bstr::BStr::new("wt"), base)?;
    editor.set_worktree_checkout(gix::bstr::BStr::new("wt-detached"), tip)?;
    let err = editor
        .rebase()?
        .materialize(Default::default())
        .expect_err("'wt-detached' needs the missing file");

    assert!(format!("{err:#}").contains(r#""b""#), "{err:#}");
    assert!(
        repo.workdir().unwrap().join("wt/a").exists(),
        "the other worktree is left alone"
    );
    Ok(())
}

#[test]
fn no_worktree_is_checked_out_if_the_index_of_a_later_one_is_not_ready() -> Result<()> {
    let locked = (
        "touch \"$(git rev-parse --git-dir)/index.lock\"",
        "locked by another process",
    );
    let unresolved = (
        "blob=$(git hash-object -w --stdin </dev/null)
        printf \"100644 $blob %s\\tfile\\n\" 1 2 3 | git update-index --index-info",
        "Unresolved conflicts",
    );
    for (linked, (obstacle, expected)) in [
        (None, locked),
        (None, unresolved),
        (Some("wt-detached"), locked),
        (Some("wt-detached"), unresolved),
    ] {
        let (repo, _tmpdir, mut meta, mut db) = worktree_fixture("worktree-checkout-heads")?;
        let not_ready = match linked {
            Some(name) => linked_repo(&repo, name)?,
            None => repo.clone(),
        };
        but_testsupport::invoke_bash(obstacle, &not_ready);
        let base = repo.rev_parse_single("middle~1")?.detach();
        let tip = repo.rev_parse_single("HEAD")?.detach();
        let graph = graph_with_worktrees(&repo, &*meta, &mut db)?.validated()?;
        let mut ws = graph.into_workspace()?;
        let mut editor = Editor::create(&mut ws, &mut *meta, &repo, &mut db)?;
        editor.set_worktree_checkout(gix::bstr::BStr::new("wt"), base)?;
        editor.set_worktree_checkout(gix::bstr::BStr::new("wt-detached"), tip)?;
        editor.switch_head(base)?;
        let err = editor
            .rebase()?
            .materialize(Default::default())
            .expect_err("one of the worktrees can't be checked out");

        assert!(format!("{err:#}").contains(expected), "{err:#}");
        snapbox::assert_data_eq!(git_status(&linked_repo(&repo, "wt")?)?, snapbox::str![""]);
    }
    Ok(())
}

#[test]
fn a_worktree_head_follows_its_checkout() -> Result<()> {
    let (repo, _tmpdir, mut meta, mut db) = worktree_fixture("worktree-checkout-heads")?;
    let base = repo.rev_parse_single("middle~1")?.detach();
    let graph = graph_with_worktrees(&repo, &*meta, &mut db)?.validated()?;
    let mut ws = graph.into_workspace()?;
    let mut editor = Editor::create(&mut ws, &mut *meta, &repo, &mut db)?;
    let wt = gix::bstr::BStr::new("wt");

    editor.set_worktree_checkout(wt, base)?;

    assert_eq!(
        editor.worktree_head(wt),
        Some(editor.select_commit(base)?),
        "the worktree's head is what its checkout was set to"
    );
    assert_eq!(
        editor.worktree_head(gix::bstr::BStr::new("nope")),
        None,
        "an unknown worktree has no head"
    );
    Ok(())
}

#[test]
fn a_merge_base_override_for_an_unknown_worktree_is_rejected() -> Result<()> {
    let (repo, _tmpdir, mut meta, mut db) = worktree_fixture("worktree-partial-amend")?;
    let graph = graph_with_worktrees(&repo, &*meta, &mut db)?.validated()?;
    let mut ws = graph.into_workspace()?;
    let mut editor = Editor::create(&mut ws, &mut *meta, &repo, &mut db)?;
    let tree = repo.rev_parse_single("middle^{tree}")?.detach();

    let err = editor
        .set_worktree_merge_base_override(gix::bstr::BStr::new("nope"), tree)
        .expect_err("callers must be able to bail before mutating the step graph");
    assert!(
        format!("{err:#}").contains("no checkout recorded"),
        "{err:#}"
    );
    Ok(())
}

#[test]
fn materialize_without_checkout_moves_detached_worktree_heads_only() -> Result<()> {
    let (repo, _tmpdir, mut meta, mut db) = worktree_fixture("worktree-checkout-heads")?;
    let detached_dir = repo.workdir().unwrap().join("wt-detached");
    let old_middle = repo.rev_parse_single("middle")?.detach();
    let files_before = visualize_disk_tree_skip_dot_git(&detached_dir)?.to_string();
    let graph = graph_with_worktrees(&repo, &*meta, &mut db)?.validated()?;
    let mut ws = graph.into_workspace()?;
    let mut editor = Editor::create(&mut ws, &mut *meta, &repo, &mut db)?;

    let mut replacement = but_core::Commit::from_id(repo.rev_parse_single("middle")?)?;
    replacement.message = "a rewritten".into();
    let replacement = repo.write_object(replacement.inner)?.detach();
    let selector = editor.select_commit(old_middle)?;
    editor.amend_pick(selector, replacement)?;
    editor.rebase()?.materialize_without_checkout()?;

    let new_middle = repo.rev_parse_single("middle")?.detach();
    assert_ne!(new_middle, old_middle);

    let detached = linked_repo(&repo, "wt-detached")?;
    assert_eq!(
        detached.head_id()?,
        new_middle,
        "the detached worktree's HEAD follows the rewrite through the ref transaction"
    );
    assert_eq!(detached.head_name()?, None, "and stays detached");
    assert_eq!(
        visualize_disk_tree_skip_dot_git(&detached_dir)?.to_string(),
        files_before,
        "while its checkout is left exactly as it was"
    );
    Ok(())
}

#[test]
fn a_detached_worktree_that_moved_since_editor_creation_is_rejected() -> Result<()> {
    let (repo, _tmpdir, mut meta, mut db) = worktree_fixture("worktree-checkout-heads")?;
    let old_middle = repo.rev_parse_single("middle")?.detach();
    let graph = graph_with_worktrees(&repo, &*meta, &mut db)?.validated()?;
    let mut ws = graph.into_workspace()?;
    let mut editor = Editor::create(&mut ws, &mut *meta, &repo, &mut db)?;

    let mut replacement = but_core::Commit::from_id(repo.rev_parse_single("middle")?)?;
    replacement.message = "a rewritten".into();
    let replacement = repo.write_object(replacement.inner)?.detach();
    let selector = editor.select_commit(old_middle)?;
    editor.amend_pick(selector, replacement)?;
    let outcome = editor.rebase()?;

    // Someone checks the detached worktree out somewhere else in the meantime.
    let detached = linked_repo(&repo, "wt-detached")?;
    let elsewhere = repo.rev_parse_single("main")?.detach();
    but_core::worktree::safe_checkout_from_head(elsewhere, &detached, Default::default())?;
    assert_eq!(detached.head_id()?, elsewhere);

    let err = outcome
        .materialize_without_checkout()
        .expect_err("the transaction must not move a HEAD it never looked at");
    assert!(
        format!("{err:#}").contains("worktrees/wt-detached/HEAD"),
        "{err:#}"
    );
    assert_eq!(
        linked_repo(&repo, "wt-detached")?.head_id()?,
        elsewhere,
        "the worktree keeps what someone else put there"
    );
    Ok(())
}

/// Inserting below a worktree-checked-out branch moves only that branch:
/// the lane its commit belongs to is not rebased, because the branch is
/// represented as a fork directly onto the commit it points at.
#[test]
fn insert_below_worktree_ref_moves_only_that_ref() -> Result<()> {
    use but_rebase::graph_rebase::mutate::{InsertSide, RelativeTo};

    let (repo, _tmpdir, mut meta, mut db) = worktree_fixture("worktree-checkout-heads")?;
    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
* a96434e (HEAD -> main) b
* d591dfe (middle) a
* 35b8235 base

"#]]
    );
    let old_main = repo.rev_parse_single("main")?.detach();
    let old_middle = repo.rev_parse_single("middle")?.detach();

    let graph = graph_with_worktrees(&repo, &*meta, &mut db)?.validated()?;
    let mut ws = graph.into_workspace()?;
    let mut editor = Editor::create(&mut ws, &mut *meta, &repo, &mut db)?;

    // A commit to insert, with the same tree the worktree already has.
    let mut template = but_core::Commit::from_id(repo.rev_parse_single("middle")?)?;
    template.message = "only for the worktree branch".into();
    template.parents = vec![].into();
    let new_commit = repo.write_object(template.inner)?.detach();

    editor.insert(
        RelativeTo::Reference("refs/heads/middle".try_into()?),
        Step::new_pick(new_commit),
        InsertSide::Below,
    )?;
    editor.rebase()?.materialize(Default::default())?;

    assert_eq!(
        repo.rev_parse_single("main")?,
        old_main,
        "nothing above the worktree branch is rebased"
    );
    let new_middle = repo.rev_parse_single("middle")?.detach();
    assert_ne!(new_middle, old_middle, "the worktree branch moved");
    assert_eq!(
        repo.find_commit(new_middle)?
            .parent_ids()
            .map(|id| id.detach())
            .collect::<Vec<_>>(),
        [old_middle],
        "the inserted commit sits directly on the commit the branch pointed at"
    );
    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
* a96434e (HEAD -> main) b
| * 3c608ef (middle) only for the worktree branch
|/  
* d591dfe a
* 35b8235 base

"#]]
        .raw()
    );

    // The linked checkout followed its branch and is clean.
    let attached = linked_repo(&repo, "wt")?;
    assert_eq!(
        attached.head_name()?,
        Some("refs/heads/middle".try_into()?),
        "the branch-backed worktree stays attached"
    );
    assert_eq!(
        attached.head_id()?,
        new_middle,
        "the checkout follows the moved branch"
    );
    snapbox::assert_data_eq!(git_status(&attached)?, snapbox::str![""]);
    Ok(())
}

#[test]
fn an_attached_worktree_checks_out_a_reference_inserted_above_its_branch() -> Result<()> {
    use but_rebase::graph_rebase::mutate::InsertSide;

    let (repo, _tmpdir, mut meta, mut db) = worktree_fixture("worktree-checkout-heads")?;
    let middle = repo.rev_parse_single("middle")?.detach();
    let graph = graph_with_worktrees(&repo, &*meta, &mut db)?.validated()?;
    let mut ws = graph.into_workspace()?;
    let mut editor = Editor::create(&mut ws, &mut *meta, &repo, &mut db)?;

    editor.insert(
        editor.select_reference("refs/heads/middle".try_into()?)?,
        Step::new_reference("refs/heads/above-middle".try_into()?),
        InsertSide::Above,
    )?;
    editor.rebase()?.materialize(Default::default())?;

    let attached = linked_repo(&repo, "wt")?;
    assert_eq!(
        attached.head_name()?,
        Some("refs/heads/above-middle".try_into()?),
        "the worktree is on the branch that now sits on top of the one it had"
    );
    assert_eq!(attached.head_id()?, middle, "which adds no commits");
    assert_eq!(
        repo.rev_parse_single("middle")?,
        middle,
        "the branch it left stays where it was"
    );
    snapbox::assert_data_eq!(git_status(&attached)?, snapbox::str![""]);
    Ok(())
}

#[test]
fn a_detached_worktree_stays_detached_when_its_commit_is_dropped() -> Result<()> {
    let (repo, _tmpdir, mut meta, mut db) = worktree_fixture("worktree-checkout-heads")?;
    let middle = repo.rev_parse_single("middle")?.detach();
    let base = repo.rev_parse_single("middle~1")?.detach();
    repo.reference(
        "refs/heads/below",
        base,
        gix::refs::transaction::PreviousValue::MustNotExist,
        "a branch right below the dropped commit",
    )?;
    let graph = graph_with_worktrees(&repo, &*meta, &mut db)?.validated()?;
    let mut ws = graph.into_workspace()?;
    let mut editor = Editor::create(&mut ws, &mut *meta, &repo, &mut db)?;

    editor.replace_with_none(editor.select_commit(middle)?)?;
    editor.rebase()?.materialize(Default::default())?;

    let detached = linked_repo(&repo, "wt-detached")?;
    assert_eq!(
        detached.head_name()?,
        None,
        "it doesn't check out the branch below, which would move with its next commit"
    );
    assert_eq!(
        detached.head_id()?,
        base,
        "the commit below the dropped one takes its place"
    );
    // The worktree's files match that commit.
    snapbox::assert_data_eq!(git_status(&detached)?, snapbox::str![""]);
    Ok(())
}

#[test]
fn a_worktree_on_a_remote_tracking_branch_is_detached() -> Result<()> {
    let (repo, _tmpdir, mut meta, mut db) = worktree_fixture("worktree-checkout-heads")?;
    let middle = repo.rev_parse_single("middle")?.detach();
    repo.reference(
        "refs/remotes/origin/main",
        middle,
        gix::refs::transaction::PreviousValue::MustNotExist,
        "",
    )?;
    std::fs::write(
        linked_repo(&repo, "wt-detached")?.git_dir().join("HEAD"),
        "ref: refs/remotes/origin/main\n",
    )?;
    let graph = graph_with_worktrees(&repo, &*meta, &mut db)?.validated()?;
    let mut ws = graph.into_workspace()?;
    let editor = Editor::create(&mut ws, &mut *meta, &repo, &mut db)?;

    editor.rebase()?.materialize(Default::default())?;

    let worktree = linked_repo(&repo, "wt-detached")?;
    assert_eq!(
        worktree.head_name()?,
        None,
        "Git doesn't fetch into a ref that a worktree has checked out"
    );
    assert_eq!(
        worktree.head_id()?,
        middle,
        "detaching keeps the same commit checked out"
    );
    Ok(())
}

#[test]
fn a_detached_worktree_follows_a_commit_inserted_above_its_head() -> Result<()> {
    use but_rebase::graph_rebase::mutate::InsertSide;

    let (repo, _tmpdir, mut meta, mut db) = worktree_fixture("worktree-checkout-heads")?;
    let middle = repo.rev_parse_single("middle")?.detach();
    let graph = graph_with_worktrees(&repo, &*meta, &mut db)?.validated()?;
    let mut ws = graph.into_workspace()?;
    let mut editor = Editor::create(&mut ws, &mut *meta, &repo, &mut db)?;

    let mut template = but_core::Commit::from_id(repo.rev_parse_single("middle")?)?;
    template.message = "above the detached worktree".into();
    template.parents = vec![].into();
    let new_commit = repo.write_object(template.inner)?.detach();

    editor.insert(
        editor.select_commit(middle)?,
        Step::new_pick(new_commit),
        InsertSide::Above,
    )?;
    editor.rebase()?.materialize(Default::default())?;

    // Everything that sat on the commit sits on the inserted one, the detached worktree included.
    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
* 5dfe041 (HEAD -> main) b
* 105f806 (middle) above the detached worktree
* d591dfe a
* 35b8235 base

"#]]
    );
    let detached = linked_repo(&repo, "wt-detached")?;
    assert_eq!(detached.head_name()?, None, "the worktree stays detached");
    assert_eq!(
        detached.head_id()?,
        repo.rev_parse_single("middle")?,
        "on the inserted commit, which the branch that sat on the same commit also moved to"
    );
    snapbox::assert_data_eq!(git_status(&detached)?, snapbox::str![""]);
    Ok(())
}

#[test]
fn worktrees_on_a_conflicted_commit_check_out_its_padding_commit() -> Result<()> {
    let (repo, _tmpdir, mut meta, mut db) = worktree_fixture("worktree-checkout-heads")?;
    let graph = graph_with_worktrees(&repo, &*meta, &mut db)?.validated()?;
    let mut ws = graph.into_workspace()?;
    let mut editor = Editor::create(&mut ws, &mut *meta, &repo, &mut db)?;

    // A base that already has a different `a` makes the commit adding `a` conflict.
    let mut replacement = but_core::Commit::from_id(repo.rev_parse_single("middle~1")?)?;
    let mut tree = repo.edit_tree(replacement.tree)?;
    tree.upsert(
        "a",
        gix::objs::tree::EntryKind::Blob,
        repo.write_blob("other\n")?,
    )?;
    replacement.tree = tree.write()?.detach();
    let replacement = repo.write_object(replacement.inner)?.detach();
    let base = editor.select_commit(repo.rev_parse_single("middle~1")?.detach())?;
    editor.amend_pick(base, replacement)?;
    editor.rebase()?.materialize(Default::default())?;

    // middle moves to a padding commit on the conflicted a, while b rests on a itself, not on the padding commit.
    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
* f17f1b1 (HEAD -> main) b
| * 5fe3053 (middle) GitButler Padding Commit
|/  
* 57337f7 [conflict] a
* c06f553 base

"#]]
        .raw()
    );

    let attached = linked_repo(&repo, "wt")?;
    assert_eq!(
        std::fs::read_to_string(attached.git_dir().join("HEAD"))?,
        "ref: refs/heads/middle\n",
        "the branch-backed worktree stays attached"
    );
    // The attached worktree is exactly the padding commit.
    snapbox::assert_data_eq!(git_status(&attached)?, snapbox::str![""]);

    let detached = linked_repo(&repo, "wt-detached")?;
    assert_eq!(detached.head_name()?, None, "the worktree stays detached");
    assert_eq!(
        detached.head_id()?,
        repo.rev_parse_single("middle")?,
        "on the same padding commit the attached worktree's branch points at"
    );
    // The detached worktree is exactly the padding commit.
    snapbox::assert_data_eq!(git_status(&detached)?, snapbox::str![""]);
    Ok(())
}

#[test]
fn an_attached_worktree_follows_its_branch_being_replaced_by_another() -> Result<()> {
    let (repo, _tmpdir, mut meta, mut db) = worktree_fixture("worktree-checkout-heads")?;
    let middle = repo.rev_parse_single("middle")?.detach();
    let graph = graph_with_worktrees(&repo, &*meta, &mut db)?.validated()?;
    let mut ws = graph.into_workspace()?;
    let mut editor = Editor::create(&mut ws, &mut *meta, &repo, &mut db)?;

    editor.replace_reference(
        editor.select_reference("refs/heads/middle".try_into()?)?,
        "refs/heads/renamed".try_into()?,
    )?;
    editor.rebase()?.materialize(Default::default())?;

    let attached = linked_repo(&repo, "wt")?;
    assert_eq!(
        std::fs::read_to_string(attached.git_dir().join("HEAD"))?,
        "ref: refs/heads/renamed\n",
        "the worktree is attached to the replacement branch"
    );
    assert_eq!(attached.head_id()?, middle, "which points where middle did");
    assert!(
        repo.try_find_reference("refs/heads/middle")?.is_none(),
        "the replaced branch is deleted once no HEAD is left on it"
    );
    Ok(())
}

fn replace_reference_in_worktree_fixture(
    repo: &gix::Repository,
    meta: &mut but_meta::VirtualBranchesMetadata,
    db: &mut but_db::DbHandle,
    from: &str,
    to: &str,
) -> Result<()> {
    let graph = graph_with_worktrees(repo, &*meta, db)?.validated()?;
    let mut ws = graph.into_workspace()?;
    let mut editor = Editor::create(&mut ws, meta, repo, db)?;
    editor.replace_reference(editor.select_reference(from.try_into()?)?, to.try_into()?)?;
    editor.rebase()?.materialize(Default::default())?;
    Ok(())
}

#[test]
fn an_attached_worktree_follows_its_branch_into_and_out_of_a_nested_name() -> Result<()> {
    let (repo, _tmpdir, mut meta, mut db) = worktree_fixture("worktree-checkout-heads")?;
    let middle = repo.rev_parse_single("middle")?.detach();

    replace_reference_in_worktree_fixture(
        &repo,
        &mut meta,
        &mut db,
        "refs/heads/middle",
        "refs/heads/middle/nested",
    )?;
    let attached = linked_repo(&repo, "wt")?;
    assert_eq!(
        std::fs::read_to_string(attached.git_dir().join("HEAD"))?,
        "ref: refs/heads/middle/nested\n",
        "the worktree follows its branch under the old name"
    );
    assert_eq!(attached.head_id()?, middle);

    replace_reference_in_worktree_fixture(
        &repo,
        &mut meta,
        &mut db,
        "refs/heads/middle/nested",
        "refs/heads/middle",
    )?;
    assert_eq!(
        std::fs::read_to_string(attached.git_dir().join("HEAD"))?,
        "ref: refs/heads/middle\n",
        "and back out to the name that was its directory"
    );
    assert_eq!(attached.head_id()?, middle);
    assert!(
        repo.try_find_reference("refs/heads/middle/nested")?
            .is_none()
    );
    Ok(())
}

#[test]
fn materialize_checks_out_what_head_checkout_is_set_to() -> Result<()> {
    let (repo, _tmpdir, mut meta, mut db) = fixture_writable("four-commits")?;
    let other = gix::refs::FullName::try_from("refs/heads/other")?;
    let parent = repo.rev_parse_single("HEAD~")?.detach();

    let graph = but_testsupport::graph_from_head(
        &repo,
        &*meta,
        Default::default(),
        &mut db,
        standard_options(),
    )?
    .validated()?;
    let mut ws = graph.into_workspace()?;
    let mut editor = Editor::create(&mut ws, &mut *meta, &repo, &mut db)?;

    let reference = editor.add_step(Step::new_reference(other.clone()))?;
    editor.add_edge(reference, parent, 0)?;
    editor.set_head_checkout(reference)?;

    editor.rebase()?.materialize(Default::default())?;
    assert_eq!(repo.head_name()?, Some(other));
    assert_eq!(repo.head_id()?.detach(), parent);

    Ok(())
}

#[test]
fn materialize_refuses_a_switch_that_overwrites_uncommitted_changes() -> Result<()> {
    let (repo, _tmpdir, mut meta, mut db) = fixture_writable("four-commits")?;
    let other = gix::refs::FullName::try_from("refs/heads/other")?;
    let head_name = repo.head_name()?;
    let parent = repo.rev_parse_single("HEAD~")?.detach();
    std::fs::write(
        repo.workdir()
            .context("the fixture has a worktree")?
            .join("c"),
        "changed\n",
    )?;

    let graph = but_testsupport::graph_from_head(
        &repo,
        &*meta,
        Default::default(),
        &mut db,
        standard_options(),
    )?
    .validated()?;
    let mut ws = graph.into_workspace()?;
    let mut editor = Editor::create(&mut ws, &mut *meta, &repo, &mut db)?;

    let reference = editor.add_step(Step::new_reference(other.clone()))?;
    editor.add_edge(reference, parent, 0)?;
    editor.switch_head(reference)?;

    let err = editor
        .rebase()?
        .materialize(Default::default())
        .err()
        .context("the parent has no `c` to keep the change in")?;
    snapbox::assert_data_eq!(
        err.to_string(),
        snapbox::str![[r#"Uncommitted files would be overwritten by checkout: "c""#]]
    );
    assert_eq!(repo.head_name()?, head_name, "HEAD stays where it was");
    assert!(
        repo.try_find_reference(other.as_ref())?.is_none(),
        "nothing is written once the checkout is refused"
    );

    Ok(())
}

#[test]
fn materialize_checks_out_another_branch_on_the_same_commit() -> Result<()> {
    let (repo, _tmpdir, mut meta, mut db) = fixture_writable("four-commits")?;
    let other = gix::refs::FullName::try_from("refs/heads/other")?;
    let head = repo.head_id()?.detach();
    repo.reference(
        other.as_ref(),
        head,
        gix::refs::transaction::PreviousValue::MustNotExist,
        "other branch on HEAD",
    )?;

    let graph = but_testsupport::graph_from_head(
        &repo,
        &*meta,
        Default::default(),
        &mut db,
        standard_options(),
    )?
    .validated()?;
    let mut ws = graph.into_workspace()?;
    let mut editor = Editor::create(&mut ws, &mut *meta, &repo, &mut db)?;
    let other_selector = editor.select_reference(other.as_ref())?;
    editor.set_head_checkout(other_selector)?;

    editor.rebase()?.materialize(Default::default())?;
    assert_eq!(repo.head_name()?, Some(other));
    assert_eq!(repo.head_id()?.detach(), head);

    Ok(())
}

#[test]
fn materialize_moves_a_detached_head_along_with_its_rewritten_commit() -> Result<()> {
    let (repo, _tmpdir, mut meta, mut db) = fixture_writable("four-commits")?;
    let b = repo.rev_parse_single("HEAD~")?.detach();
    repo.reference(
        "HEAD",
        b,
        gix::refs::transaction::PreviousValue::Any,
        "detach at b",
    )?;

    let graph = but_testsupport::graph_from_head(
        &repo,
        &*meta,
        Default::default(),
        &mut db,
        standard_options(),
    )?
    .validated()?;
    let mut ws = graph.into_workspace()?;
    let mut editor = Editor::create(&mut ws, &mut *meta, &repo, &mut db)?;

    let a = repo.rev_parse_single("HEAD~")?;
    let mut reworded = but_core::Commit::from_id(a)?;
    reworded.message = "a reworded".into();
    let reworded = repo.write_object(reworded.inner)?.detach();
    let a_selector = editor.select_commit(a.detach())?;
    editor.amend_pick(a_selector, reworded)?;
    editor.rebase()?.materialize(Default::default())?;

    assert_eq!(repo.head_name()?, None, "HEAD stays detached");
    // HEAD follows b onto the reworded a, while main is out of reach of HEAD and stays.
    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
* 120e3a9 (main) c
* a96434e b
* d591dfe a
| * 95e95fa (HEAD) b
| * 256cb20 a reworded
|/  
* 35b8235 base

"#]]
    );

    Ok(())
}

/// Run `edit` on an editor for the fixture's `HEAD` and materialize it.
fn edit_and_materialize(
    repo: &gix::Repository,
    meta: &mut but_meta::VirtualBranchesMetadata,
    db: &mut but_db::DbHandle,
    edit: impl FnOnce(&mut Editor<'_, '_, but_meta::VirtualBranchesMetadata>) -> Result<()>,
) -> Result<()> {
    let mut ws =
        but_testsupport::graph_from_head(repo, &*meta, Default::default(), db, standard_options())?
            .validated()?
            .into_workspace()?;
    let mut editor = Editor::create(&mut ws, meta, repo, db)?;
    edit(&mut editor)?;
    editor.rebase()?.materialize(Default::default())?;
    Ok(())
}

/// Drop the commit at `HEAD` and materialize that.
fn drop_head_commit(
    repo: &gix::Repository,
    meta: &mut but_meta::VirtualBranchesMetadata,
    db: &mut but_db::DbHandle,
) -> Result<()> {
    edit_and_materialize(repo, meta, db, |editor| {
        let head = editor.select_commit(repo.head_id()?.detach())?;
        editor.replace_with_none(head)?;
        Ok(())
    })
}

#[test]
fn a_locked_branch_leaves_the_worktree_as_it_was() -> Result<()> {
    let (repo, _tmpdir, mut meta, mut db) = fixture_writable("four-commits")?;
    let head = repo.head_id()?.detach();
    std::fs::write(repo.git_dir().join("refs/heads/main.lock"), "")?;

    drop_head_commit(&repo, &mut meta, &mut db)
        .expect_err("the branch can't move while it's locked");

    assert_eq!(repo.head_id()?, head);
    assert!(
        repo.workdir().unwrap().join("c").is_file(),
        "the dropped commit's file"
    );
    assert_eq!(git_status(&repo)?, "");
    Ok(())
}

#[test]
#[cfg(unix)]
fn an_index_that_cannot_be_replaced_leaves_references_as_they_were() -> Result<()> {
    let (repo, _tmpdir, mut meta, mut db) = fixture_writable("four-commits")?;
    // Dropping this commit writes `a` again. The filter that runs for it takes the lock away, so
    // the new index can't be moved into place.
    but_testsupport::invoke_bash(
        r#"git rm -q a && git commit -qm "remove a"
        echo "a filter=unlock" >.git/info/attributes
        git config filter.unlock.smudge 'rm "$GIT_DIR/index.lock"; cat'"#,
        &repo,
    );
    let head = repo.head_id()?.detach();

    drop_head_commit(&repo, &mut meta, &mut db).expect_err("the index lock is gone");

    assert_eq!(repo.head_id()?, head);
    assert_eq!(git_status(&repo)?, "");
    Ok(())
}

#[test]
fn a_head_that_cannot_move_leaves_everything_as_it_was() -> Result<()> {
    let (repo, _tmpdir, mut meta, mut db) = fixture_writable("four-commits")?;
    let head = repo.head_id()?.detach();
    // The reflog is written after everything was prepared, and fails as its place is taken.
    but_testsupport::invoke_bash(
        "echo staged >staged && git add staged
        rm .git/logs/refs/heads/main && mkdir -p .git/logs/refs/heads/main/taken
        touch .git/logs/refs/heads/main/taken/file",
        &repo,
    );
    let index = std::fs::read(repo.index_path())?;

    drop_head_commit(&repo, &mut meta, &mut db).expect_err("the reflog can't be written");

    assert_eq!(repo.head_id()?, head);
    assert_eq!(std::fs::read(repo.index_path())?, index);
    assert_eq!(git_status(&repo)?, "A  staged\n");
    Ok(())
}

#[test]
fn a_branch_that_cannot_be_deleted_after_head_moved_keeps_the_checkout() -> Result<()> {
    let (repo, _tmpdir, mut meta, mut db) = fixture_writable("four-commits")?;
    let other = gix::refs::FullName::try_from("refs/heads/other")?;
    // Branches are deleted after the others moved, and that fails as its reflog is a directory.
    but_testsupport::invoke_bash(
        "git branch other main~1
        rm .git/logs/refs/heads/other && mkdir -p .git/logs/refs/heads/other/taken",
        &repo,
    );
    let parent = repo.rev_parse_single("main~1")?.detach();

    let mut ws = but_testsupport::graph_from_head(
        &repo,
        &*meta,
        Default::default(),
        &mut db,
        standard_options(),
    )?
    .validated()?
    .into_workspace()?;
    let mut editor = Editor::create(&mut ws, &mut *meta, &repo, &mut db)?;
    let head = editor.select_commit(repo.head_id()?.detach())?;
    editor.replace_with_none(head)?;
    let other = editor.select_reference(other.as_ref())?;
    editor.replace_with_none(other)?;
    (editor.rebase()?.materialize(Default::default())).expect_err("the reflog can't be deleted");

    assert_eq!(repo.head_id()?, parent, "it moved before the failure");
    assert_eq!(git_status(&repo)?, "", "the files still match it");
    Ok(())
}

#[test]
fn an_edit_carries_swapped_changes_instead_of_the_worktrees_own() -> Result<()> {
    use but_core::{RepositoryExt as _, worktree::checkout::SwapUncommittedChanges};
    let (repo, _tmpdir, mut meta, mut db) = fixture_writable("four-commits")?;
    let worktree = repo.workdir().unwrap();
    let base = repo.head_tree_id()?.detach();
    let tree_with = |name: &str| -> Result<gix::ObjectId> {
        std::fs::write(worktree.join(name), "uncommitted\n")?;
        #[expect(deprecated)]
        let tree = repo.create_wd_tree(0)?;
        Ok(tree)
    };
    let changed = tree_with("saved")?;
    std::fs::remove_file(worktree.join("saved"))?;
    let swap = SwapUncommittedChanges {
        worktree: Some(tree_with("own")?),
        base,
        changed,
    };

    let err = edit_and_materialize(&repo, &mut meta, &mut db, |editor| {
        editor.set_merge_base_override(swap.base);
        editor.swap_uncommitted_changes(swap)
    })
    .expect_err("there is nothing left to consume in changes that are swapped");
    snapbox::assert_data_eq!(
        err.to_string(),
        snapbox::str!["Changes consumed from the worktree of HEAD can't be swapped as well"]
    );
    assert_eq!(git_status(&repo)?, "?? own\n");

    edit_and_materialize(&repo, &mut meta, &mut db, |editor| {
        editor.swap_uncommitted_changes(swap)
    })?;
    assert_eq!(
        git_status(&repo)?,
        "?? saved\n",
        "they are swapped even though no reference changed"
    );

    let head = repo.head_id()?.detach();
    edit_and_materialize(&repo, &mut meta, &mut db, |editor| {
        let head = editor.select_commit(head)?;
        editor.replace_with_none(head)?;
        editor.swap_uncommitted_changes(SwapUncommittedChanges {
            worktree: Some(changed),
            ..swap
        })
    })?;
    assert_eq!(git_status(&repo)?, "?? saved\n");
    assert!(!worktree.join("c").exists(), "the commit was dropped");
    Ok(())
}

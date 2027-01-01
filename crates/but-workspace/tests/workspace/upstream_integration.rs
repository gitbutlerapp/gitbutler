use anyhow::{Context, Result};
use bstr::ByteSlice;
use but_core::{Commit, RefMetadata, commit::SignCommit, ref_metadata::ProjectMeta};
use but_graph::init::Options;
use but_rebase::graph_rebase::mutate::RelativeTo;
use but_testsupport::{
    CommandExt, InMemoryRefMetadata, git, git_at_dir, graph_workspace, open_repo,
    visualize_commit_graph_all,
};
use but_workspace::{
    BottomUpdate, BottomUpdateKind, ReviewIntegrationHint, fast_forward_local_tracking_branch,
    integrate_upstream, integrate_upstream_with_hints, worktree_conflicts_for_rebase,
};
use gix::prelude::ObjectIdExt;
use gix::refs::transaction::PreviousValue;
use snapbox::IntoData;

use crate::ref_info::with_workspace_commit::utils::{
    StackState, add_stack, add_stack_with_segments, named_writable_scenario_with_description,
};

fn target_project_meta(target_ref: &str, target_commit_id: gix::ObjectId) -> Result<ProjectMeta> {
    Ok(ProjectMeta {
        target_ref: Some(but_core::ref_metadata::LocalRefName::new(
            target_ref.try_into()?,
        )?),
        target_commit_id: Some(target_commit_id),
        push_remote: None,
    })
}

#[test]
fn diamond_partially_historically_integrated_rebase() -> Result<()> {
    let (_tmp, repo, mut meta, _description, mut db) =
        named_writable_scenario_with_description("diamond-partially-historically-integrated")?;
    let o1_id = repo.rev_parse_single("o1")?.detach();

    let project_meta = target_project_meta("refs/heads/master", o1_id)?;
    add_stack(&mut meta, 1, "E", StackState::InWorkspace);
    let graph =
        but_testsupport::graph_from_head(&repo, &meta, project_meta, &mut db, Options::limited())?;

    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
* 61ee5f5 (HEAD -> gitbutler/workspace) GitButler Workspace Commit
* 972cf74 (E) E
*   9e74c75 (C) C
|\  
| * d6a7004 (D) D
| | * 7de2393 (origin/master, master) o4
| | *   7d62953 (o3) o3
| | |\  
| |_|/  
|/| |   
* | | ffb801b (B) B
|/ /  
* | 448b195 (A) A
| * d1b2089 o2
|/  
* 85aa44b (o1) o1

"#]]
        .raw()
    );

    let mut workspace = graph.into_workspace()?;
    let remote_tip_before = repo.rev_parse_single("origin/master")?.detach();
    let project_meta = workspace.graph.project_meta.clone();
    let but_workspace::IntegrateUpstreamOutcome { rebase, .. } = integrate_upstream(
        &mut workspace,
        &mut meta,
        project_meta,
        &repo,
        &mut db,
        vec![BottomUpdate {
            kind: BottomUpdateKind::Rebase,
            selector: RelativeTo::Commit(repo.rev_parse_single("A")?.detach()),
        }],
    )?;

    rebase.materialize(Default::default())?;

    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
* 2eb4a8c (HEAD -> E) E
*   aecdc68 (C) C
|\  
| * 020d090 (D) D
|/  
* 7de2393 (origin/master, master) o4
*   7d62953 (o3) o3
|\  
| * ffb801b B
| * 448b195 A
* | d1b2089 o2
|/  
* 85aa44b (o1) o1

"#]]
        .raw()
    );

    assert_eq!(repo.rev_parse_single("origin/master")?, remote_tip_before);

    Ok(())
}

#[test]
fn diamond_partially_historically_integrated_merge() -> Result<()> {
    let (_tmp, repo, mut meta, _description, mut db) =
        named_writable_scenario_with_description("diamond-partially-historically-integrated")?;
    let o1_id = repo.rev_parse_single("o1")?.detach();

    let project_meta = target_project_meta("refs/heads/master", o1_id)?;
    add_stack(&mut meta, 1, "E", StackState::InWorkspace);
    let graph =
        but_testsupport::graph_from_head(&repo, &meta, project_meta, &mut db, Options::limited())?;

    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
* 61ee5f5 (HEAD -> gitbutler/workspace) GitButler Workspace Commit
* 972cf74 (E) E
*   9e74c75 (C) C
|\  
| * d6a7004 (D) D
| | * 7de2393 (origin/master, master) o4
| | *   7d62953 (o3) o3
| | |\  
| |_|/  
|/| |   
* | | ffb801b (B) B
|/ /  
* | 448b195 (A) A
| * d1b2089 o2
|/  
* 85aa44b (o1) o1

"#]]
        .raw()
    );

    let mut workspace = graph.into_workspace()?;
    let project_meta = workspace.graph.project_meta.clone();
    let but_workspace::IntegrateUpstreamOutcome { rebase, .. } = integrate_upstream(
        &mut workspace,
        &mut meta,
        project_meta,
        &repo,
        &mut db,
        vec![BottomUpdate {
            kind: BottomUpdateKind::Merge,
            selector: RelativeTo::Commit(repo.rev_parse_single("A")?.detach()),
        }],
    )?;

    rebase.materialize(Default::default())?;

    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
*   e9b2f42 (HEAD -> E) Merge refs/remotes/origin/master into merge
|\  
| * 7de2393 (origin/master, master) o4
| *   7d62953 (o3) o3
| |\  
| * | d1b2089 o2
* | | 972cf74 E
* | |   9e74c75 (C) C
|\ \ \  
| |_|/  
|/| |   
| * | d6a7004 (D) D
* | | ffb801b B
|/ /  
* / 448b195 A
|/  
* 85aa44b (o1) o1

"#]]
        .raw()
    );

    Ok(())
}

#[test]
fn diamond_partially_content_integrated_rebase() -> Result<()> {
    let (_tmp, repo, mut meta, _description, mut db) =
        named_writable_scenario_with_description("diamond-partially-content-integrated")?;
    let o1_id = repo.rev_parse_single("o1")?.detach();

    let project_meta = target_project_meta("refs/heads/master", o1_id)?;
    add_stack(&mut meta, 1, "E", StackState::InWorkspace);
    let graph =
        but_testsupport::graph_from_head(&repo, &meta, project_meta, &mut db, Options::limited())?;

    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
* 3e02fbd (HEAD -> gitbutler/workspace) GitButler Workspace Commit
* a6588cf (E) E
*   4827d2f (C) C
|\  
| * d8d0970 (D) D
* | 3d3bfa7 (B) B
|/  
* f5b02d3 (A) A
| * 162b064 (origin/master, master) o4
| * dd87d69 (o3) B
| * 5c0b375 A
| * d1b2089 o2
|/  
* 85aa44b (o1) o1

"#]]
        .raw()
    );

    let mut workspace = graph.into_workspace()?;
    snapbox::assert_data_eq!(
        graph_workspace(&workspace).to_string(),
        snapbox::str![[r#"
📕🏘️:gitbutler/workspace[🌳] <> ✓refs/heads/master⇣4 on 85aa44b
└── ≡📙:E on 85aa44b {1}
    ├── 📙:E
    │   └── ·a6588cf (🏘️)
    ├── :C
    │   └── ·4827d2f (🏘️)
    ├── :B
    │   └── ·3d3bfa7 (🏘️)
    └── :A
        └── ·f5b02d3 (🏘️)

"#]]
    );
    let project_meta = workspace.graph.project_meta.clone();
    let but_workspace::IntegrateUpstreamOutcome {
        rebase,
        project_meta,
        ..
    } = integrate_upstream(
        &mut workspace,
        &mut meta,
        project_meta,
        &repo,
        &mut db,
        vec![BottomUpdate {
            kind: BottomUpdateKind::Rebase,
            selector: RelativeTo::Commit(repo.rev_parse_single("A")?.detach()),
        }],
    )?;

    let mut materialized = rebase.materialize(Default::default())?;
    materialized.refresh_workspace(&repo)?;

    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
* cb866ec (HEAD -> E) E
*   c7b32b8 (C) C
|\  
| * e05e7c1 (D) D
|/  
* 162b064 (origin/master, master) o4
* dd87d69 (o3) B
* 5c0b375 A
* d1b2089 o2
* 85aa44b (o1) o1

"#]]
        .raw()
    );

    // The workspace handed back is what callers render right after the
    // integration: it must sit on the target's new tip, not the old base with
    // the just-integrated target commits folded into the stack.
    let o4_id = repo.rev_parse_single("origin/master")?.detach();
    assert_eq!(project_meta.target_commit_id, Some(o4_id));
    assert_eq!(
        materialized.workspace.graph.project_meta.target_commit_id,
        Some(o4_id)
    );
    snapbox::assert_data_eq!(
        graph_workspace(materialized.workspace).to_string(),
        snapbox::str![[r#"
⌂:E[🌳] <> ✓refs/heads/master on 162b064
└── ≡:E[🌳] on 162b064 {1}
    ├── :E[🌳]
    │   └── ·cb866ec
    └── :C
        └── ·c7b32b8

"#]]
    );
    Ok(())
}

#[test]
fn diamond_partially_content_integrated_merge() -> Result<()> {
    let (_tmp, repo, mut meta, _description, mut db) =
        named_writable_scenario_with_description("diamond-partially-content-integrated")?;
    let o1_id = repo.rev_parse_single("o1")?.detach();

    let project_meta = target_project_meta("refs/heads/master", o1_id)?;
    add_stack(&mut meta, 1, "E", StackState::InWorkspace);
    let graph =
        but_testsupport::graph_from_head(&repo, &meta, project_meta, &mut db, Options::limited())?;

    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
* 3e02fbd (HEAD -> gitbutler/workspace) GitButler Workspace Commit
* a6588cf (E) E
*   4827d2f (C) C
|\  
| * d8d0970 (D) D
* | 3d3bfa7 (B) B
|/  
* f5b02d3 (A) A
| * 162b064 (origin/master, master) o4
| * dd87d69 (o3) B
| * 5c0b375 A
| * d1b2089 o2
|/  
* 85aa44b (o1) o1

"#]]
        .raw()
    );

    let mut workspace = graph.into_workspace()?;
    let project_meta = workspace.graph.project_meta.clone();
    let but_workspace::IntegrateUpstreamOutcome { rebase, .. } = integrate_upstream(
        &mut workspace,
        &mut meta,
        project_meta,
        &repo,
        &mut db,
        vec![BottomUpdate {
            kind: BottomUpdateKind::Merge,
            selector: RelativeTo::Commit(repo.rev_parse_single("A")?.detach()),
        }],
    )?;

    rebase.materialize(Default::default())?;

    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
*   ec29bcc (HEAD -> E) Merge refs/remotes/origin/master into merge
|\  
| * 162b064 (origin/master, master) o4
| * dd87d69 (o3) B
| * 5c0b375 A
| * d1b2089 o2
* | a6588cf E
* |   4827d2f (C) C
|\ \  
| * | d8d0970 (D) D
* | | 3d3bfa7 B
|/ /  
* / f5b02d3 A
|/  
* 85aa44b (o1) o1

"#]]
        .raw()
    );

    Ok(())
}

#[test]
fn integrated_bottom_branch_no_workspace_rebase() -> Result<()> {
    let (_tmp, repo, mut meta, _description, mut db) =
        named_writable_scenario_with_description("integrated-bottom-branch-no-workspace")?;
    let target_sha = repo.rev_parse_single("main")?.detach();

    // No workspace branch, commit, or stack metadata: HEAD is checked out directly on `A`,
    // the top of a two-branch stack whose bottom branch `B` is integrated into the target.
    let project_meta = target_project_meta("refs/heads/main", target_sha)?;
    let graph =
        but_testsupport::graph_from_head(&repo, &meta, project_meta, &mut db, Options::limited())?;

    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
* e792f40 (HEAD -> A) add A1
| * 8c8a843 (origin/main) add X1
|/  
* b38b04b (B) add B1
* 3183e43 (main) M1

"#]]
    );

    let mut workspace = graph.into_workspace()?;
    // The header describes local main; incoming history still comes from its upstream.
    assert_eq!(
        workspace
            .graph
            .project_meta
            .remote_target_ref(&repo)?
            .map(|name| name.to_string()),
        Some("refs/remotes/origin/main".to_owned()),
        "the fixture must configure the target upstream"
    );
    assert_eq!(
        workspace.incoming_target_commit_ids(&repo)?,
        Vec::from([
            repo.rev_parse_single("origin/main")?.detach(),
            repo.rev_parse_single("origin/main^")?.detach()
        ]),
        "incoming upstream commits must remain visible independently of the local target count"
    );
    snapbox::assert_data_eq!(
        graph_workspace(&workspace).to_string(),
        snapbox::str![[r#"
⌂:A[🌳] <> ✓refs/heads/main on 3183e43
└── ≡:A[🌳] on 3183e43 {1}
    ├── :A[🌳]
    │   └── ·e792f40
    └── :B
        └── ·b38b04b (✓)

"#]]
    );
    let project_meta = workspace.graph.project_meta.clone();
    let but_workspace::IntegrateUpstreamOutcome { rebase, .. } = integrate_upstream(
        &mut workspace,
        &mut meta,
        project_meta,
        &repo,
        &mut db,
        vec![BottomUpdate {
            kind: BottomUpdateKind::Rebase,
            selector: RelativeTo::Commit(repo.rev_parse_single("B")?.detach()),
        }],
    )?;

    rebase.materialize(Default::default())?;

    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
* 10e781b (HEAD -> A) add A1
* 8c8a843 (origin/main) add X1
* b38b04b add B1
* 3183e43 (main) M1

"#]]
    );

    assert!(
        repo.try_find_reference("B")?.is_none(),
        "the integrated bottom branch should be removed from the refs after rebase integration"
    );
    assert_eq!(
        repo.rev_parse_single("A^")?,
        repo.rev_parse_single("origin/main")?,
        "the top branch should be reparented directly onto the integrated target tip"
    );

    Ok(())
}

#[test]
fn integrated_bottom_branch_does_not_delete_local_main_or_master() -> Result<()> {
    let (_tmp, repo, mut meta, _description, mut db) =
        named_writable_scenario_with_description("integrated-bottom-branch-no-workspace")?;
    let target_sha = repo.rev_parse_single("main")?.detach();
    let integrated_bottom_commit = repo.rev_parse_single("B")?.detach();

    git(&repo).args(["branch", "-f", "main", "B"]).run();
    git(&repo).args(["branch", "master", "B"]).run();

    let project_meta = target_project_meta("refs/heads/main", target_sha)?;
    let graph =
        but_testsupport::graph_from_head(&repo, &meta, project_meta, &mut db, Options::limited())?;
    let mut workspace = graph.into_workspace()?;
    let project_meta = workspace.graph.project_meta.clone();
    let but_workspace::IntegrateUpstreamOutcome { rebase, .. } = integrate_upstream(
        &mut workspace,
        &mut meta,
        project_meta,
        &repo,
        &mut db,
        vec![BottomUpdate {
            kind: BottomUpdateKind::Rebase,
            selector: RelativeTo::Commit(integrated_bottom_commit),
        }],
    )?;
    rebase.materialize(Default::default())?;

    assert!(
        repo.try_find_reference("B")?.is_none(),
        "ordinary integrated local branches should still be removed",
    );
    assert_eq!(
        repo.rev_parse_single("main")?,
        integrated_bottom_commit,
        "local main should be protected from integrated-branch deletion",
    );
    assert_eq!(
        repo.rev_parse_single("master")?,
        integrated_bottom_commit,
        "local master should be protected from integrated-branch deletion",
    );

    Ok(())
}

#[test]
fn integrated_bottom_branch_no_workspace_merge() -> Result<()> {
    let (_tmp, repo, mut meta, _description, mut db) =
        named_writable_scenario_with_description("integrated-bottom-branch-no-workspace")?;
    let target_sha = repo.rev_parse_single("main")?.detach();

    // No workspace branch, commit, or stack metadata: HEAD is checked out directly on `A`,
    // the top of a two-branch stack whose bottom branch `B` is integrated into the target.
    let project_meta = target_project_meta("refs/heads/main", target_sha)?;
    let graph =
        but_testsupport::graph_from_head(&repo, &meta, project_meta, &mut db, Options::limited())?;

    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
* e792f40 (HEAD -> A) add A1
| * 8c8a843 (origin/main) add X1
|/  
* b38b04b (B) add B1
* 3183e43 (main) M1

"#]]
    );

    let mut workspace = graph.into_workspace()?;
    // The header describes local main; incoming history still comes from its upstream.
    assert_eq!(
        workspace
            .graph
            .project_meta
            .remote_target_ref(&repo)?
            .map(|name| name.to_string()),
        Some("refs/remotes/origin/main".to_owned()),
        "the fixture must configure the target upstream"
    );
    assert_eq!(
        workspace.incoming_target_commit_ids(&repo)?,
        Vec::from([
            repo.rev_parse_single("origin/main")?.detach(),
            repo.rev_parse_single("origin/main^")?.detach()
        ]),
        "incoming upstream commits must remain visible independently of the local target count"
    );
    snapbox::assert_data_eq!(
        graph_workspace(&workspace).to_string(),
        snapbox::str![[r#"
⌂:A[🌳] <> ✓refs/heads/main on 3183e43
└── ≡:A[🌳] on 3183e43 {1}
    ├── :A[🌳]
    │   └── ·e792f40
    └── :B
        └── ·b38b04b (✓)

"#]]
    );
    let project_meta = workspace.graph.project_meta.clone();
    let but_workspace::IntegrateUpstreamOutcome { rebase, .. } = integrate_upstream(
        &mut workspace,
        &mut meta,
        project_meta,
        &repo,
        &mut db,
        vec![BottomUpdate {
            kind: BottomUpdateKind::Merge,
            selector: RelativeTo::Commit(repo.rev_parse_single("B")?.detach()),
        }],
    )?;

    rebase.materialize(Default::default())?;

    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
*   0428fd0 (HEAD -> A) Merge refs/remotes/origin/main into merge
|\  
| * 8c8a843 (origin/main) add X1
* | e792f40 add A1
|/  
* b38b04b add B1
* 3183e43 (main) M1

"#]]
        .raw()
    );

    assert!(
        repo.try_find_reference("B")?.is_none(),
        "the integrated bottom branch should be removed from the refs after merge integration"
    );

    let branch_tip = repo.find_commit(repo.rev_parse_single("A")?)?;
    let parents = branch_tip.parent_ids().collect::<Vec<_>>();
    assert_eq!(
        parents.len(),
        2,
        "merge integration should create a merge commit at the top of the stack"
    );
    assert_eq!(
        parents[1],
        repo.rev_parse_single("origin/main")?,
        "merge integration should keep the integrated target tip as the second parent"
    );

    Ok(())
}

#[test]
fn merge_upstream_with_conflicting_target_materializes_conflicted_merge_commit() -> Result<()> {
    let (_tmp, repo, mut meta, _description, mut db) =
        named_writable_scenario_with_description("remote-diverged-with-workspace-conflicting")?;
    let target_sha = repo.rev_parse_single("main")?.detach();

    let project_meta = target_project_meta("refs/heads/A", target_sha)?;
    add_stack(&mut meta, 1, "A", StackState::InWorkspace);
    let graph =
        but_testsupport::graph_from_head(&repo, &meta, project_meta, &mut db, Options::limited())?;

    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
* 8fd8fb6 (HEAD -> gitbutler/workspace) GitButler Workspace Commit
* 61c4a24 (A) local change in A 1
| * f03fc2c (origin/A, new-origin) remote change in A 1
|/  
* 2b73dee (origin/main, main) init-integration

"#]]
    );

    let mut workspace = graph.into_workspace()?;
    let project_meta = workspace.graph.project_meta.clone();
    let but_workspace::IntegrateUpstreamOutcome { rebase, .. } = integrate_upstream(
        &mut workspace,
        &mut meta,
        project_meta,
        &repo,
        &mut db,
        vec![BottomUpdate {
            kind: BottomUpdateKind::Merge,
            selector: RelativeTo::Commit(repo.rev_parse_single("A")?.detach()),
        }],
    )?;

    rebase.materialize(Default::default())?;

    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
* ad8e361 (HEAD -> gitbutler/workspace) GitButler Workspace Commit
*   9046a0c (A) [conflict] Merge refs/remotes/origin/A into merge
|\  
| * f03fc2c (origin/A, new-origin) remote change in A 1
* | 61c4a24 local change in A 1
|/  
* 2b73dee (origin/main, main) init-integration

"#]]
        .raw()
    );

    let branch_tip = repo.find_commit(repo.rev_parse_single("A")?)?;
    assert!(
        Commit::from_id(branch_tip.id.attach(&repo))?.is_conflicted(),
        "upstream integration merge should materialize a conflicted commit when target and stack changes conflict",
    );

    let parents = branch_tip.parent_ids().collect::<Vec<_>>();
    assert_eq!(
        parents.len(),
        2,
        "upstream integration merge should preserve merge ancestry in conflicted cases",
    );
    assert_eq!(
        parents[1],
        repo.rev_parse_single("origin/A")?,
        "upstream integration merge should keep the target branch tip as second parent",
    );

    snapbox::assert_data_eq!(
        branch_tip.message_raw()?.to_string(),
        snapbox::str![[r#"
[conflict] Merge refs/remotes/origin/A into merge

GitButler-Conflict: This is a GitButler-managed conflicted commit. Files are auto-resolved
   using the "ours" side. The commit tree contains additional directories:
     .conflict-side-0  — our tree
     .conflict-side-1  — their tree
     .conflict-base-0  — the merge base tree
     .auto-resolution  — the auto-resolved tree
     .conflict-files   — metadata about conflicted files
   To manually resolve, check out this commit, remove the directories
   listed above, resolve the conflicts, and amend the commit.

"#]]
    );

    Ok(())
}

#[test]
fn fully_historically_integrated_branch_leaves_workspace_shape() -> Result<()> {
    let (_tmp, repo, mut meta, _description, mut db) =
        named_writable_scenario_with_description("fully-integrated-branch")?;
    let target_sha = repo.rev_parse_single("main")?.detach();

    let project_meta = target_project_meta("refs/heads/main", target_sha)?;
    add_stack(&mut meta, 1, "A", StackState::InWorkspace);
    add_stack(&mut meta, 2, "B", StackState::InWorkspace);
    let graph =
        but_testsupport::graph_from_head(&repo, &meta, project_meta, &mut db, Options::limited())?;

    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
*   9d7da88 (HEAD -> gitbutler/workspace) GitButler Workspace Commit
|\  
| * 905d6e5 (origin/main, A) add A1
* | b38b04b (B) add B1
|/  
* 3183e43 (main) M1

"#]]
        .raw()
    );

    let mut workspace = graph.into_workspace()?;
    snapbox::assert_data_eq!(
        graph_workspace(&workspace).to_string(),
        snapbox::str![[r#"
📕🏘️:gitbutler/workspace[🌳] <> ✓refs/heads/main on 3183e43
├── ≡📙:A on 3183e43 {1}
│   └── 📙:A
│       └── ·905d6e5 (🏘️|✓)
└── ≡📙:B on 3183e43 {2}
    └── 📙:B
        └── ·b38b04b (🏘️)

"#]]
    );

    let project_meta = integrate_and_materialize(
        &mut workspace,
        &mut meta,
        &repo,
        &mut db,
        vec![
            BottomUpdate {
                kind: BottomUpdateKind::Rebase,
                selector: RelativeTo::Commit(repo.rev_parse_single("A")?.detach()),
            },
            BottomUpdate {
                kind: BottomUpdateKind::Rebase,
                selector: RelativeTo::Commit(repo.rev_parse_single("B")?.detach()),
            },
        ],
    )?;

    let graph =
        but_testsupport::graph_from_head(&repo, &meta, project_meta, &mut db, Options::limited())?;
    let workspace = graph.into_workspace()?;
    snapbox::assert_data_eq!(
        graph_workspace(&workspace).to_string(),
        snapbox::str![[r#"
⌂:B[🌳] <> ✓refs/heads/main on 905d6e5
└── ≡:B[🌳] on 905d6e5 {1}
    └── :B[🌳]
        └── ·c932222

"#]]
    );
    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
* c932222 (HEAD -> B) add B1
* 905d6e5 (origin/main) add A1
* 3183e43 (main) M1

"#]]
    );

    Ok(())
}

#[test]
fn fully_integrated_single_branch_checks_out_local_target() -> Result<()> {
    let (_tmp, repo, mut meta, _description, mut db) =
        named_writable_scenario_with_description("fully-integrated-single-branch")?;
    let target_sha = repo.rev_parse_single("main")?.detach();

    let project_meta = target_project_meta("refs/heads/main", target_sha)?;
    add_stack(&mut meta, 1, "A", StackState::InWorkspace);
    let graph =
        but_testsupport::graph_from_head(&repo, &meta, project_meta, &mut db, Options::limited())?;

    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
* f88e9ce (HEAD -> gitbutler/workspace) GitButler Workspace Commit
* 905d6e5 (origin/main, A) add A1
* 3183e43 (main) M1

"#]]
    );

    let mut workspace = graph.into_workspace()?;
    snapbox::assert_data_eq!(
        graph_workspace(&workspace).to_string(),
        snapbox::str![[r#"
📕🏘️:gitbutler/workspace[🌳] <> ✓refs/heads/main on 3183e43
└── ≡📙:A on 3183e43 {1}
    └── 📙:A
        └── ·905d6e5 (🏘️|✓)

"#]]
    );

    let project_meta = integrate_and_materialize(
        &mut workspace,
        &mut meta,
        &repo,
        &mut db,
        vec![BottomUpdate {
            kind: BottomUpdateKind::Rebase,
            selector: RelativeTo::Commit(repo.rev_parse_single("A")?.detach()),
        }],
    )?;

    let meta = empty_managed_workspace_metadata(&meta)?;
    let graph =
        but_testsupport::graph_from_head(&repo, &meta, project_meta, &mut db, Options::limited())?;
    let workspace = graph.into_workspace()?;
    snapbox::assert_data_eq!(
        graph_workspace(&workspace).to_string(),
        snapbox::str![[r#"
⌂:main[🌳] <> ✓refs/heads/main on 905d6e5

"#]]
    );
    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
* 905d6e5 (HEAD -> main, origin/main) add A1
* 3183e43 M1

"#]]
    );

    Ok(())
}

#[test]
fn fully_integrated_single_branch_checks_out_advanced_target() -> Result<()> {
    let (_tmp, repo, mut meta, _description, mut db) =
        named_writable_scenario_with_description("fully-integrated-single-branch-target-advanced")?;
    let target_sha = repo.rev_parse_single("main")?.detach();

    let project_meta = target_project_meta("refs/heads/main", target_sha)?;
    add_stack(&mut meta, 1, "A", StackState::InWorkspace);
    let graph =
        but_testsupport::graph_from_head(&repo, &meta, project_meta, &mut db, Options::limited())?;

    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
* 9de7db5 (HEAD -> gitbutler/workspace) GitButler Workspace Commit
| * 6b20716 (origin/main) add X
|/  
* ffde79e (A) add A
* 86b55e6 add B
* 8d5739f (main) add C

"#]]
    );

    let mut workspace = graph.into_workspace()?;
    // The header describes local main; incoming history still comes from its upstream.
    assert_eq!(
        workspace
            .graph
            .project_meta
            .remote_target_ref(&repo)?
            .map(|name| name.to_string()),
        Some("refs/remotes/origin/main".to_owned()),
        "the fixture must configure the target upstream"
    );
    assert_eq!(
        workspace.incoming_target_commit_ids(&repo)?,
        Vec::from([repo.rev_parse_single("origin/main")?.detach()]),
        "incoming upstream commits must remain visible independently of the local target count"
    );
    snapbox::assert_data_eq!(
        graph_workspace(&workspace).to_string(),
        snapbox::str![[r#"
📕🏘️:gitbutler/workspace[🌳] <> ✓refs/heads/main on 8d5739f
└── ≡📙:A on 8d5739f {1}
    └── 📙:A
        ├── ·ffde79e (🏘️|✓)
        └── ·86b55e6 (🏘️|✓)

"#]]
    );

    let project_meta = integrate_and_materialize(
        &mut workspace,
        &mut meta,
        &repo,
        &mut db,
        vec![BottomUpdate {
            kind: BottomUpdateKind::Rebase,
            selector: RelativeTo::Commit(repo.rev_parse_single("A^")?.detach()),
        }],
    )?;

    let meta = empty_managed_workspace_metadata(&meta)?;
    let graph =
        but_testsupport::graph_from_head(&repo, &meta, project_meta, &mut db, Options::limited())?;
    let workspace = graph.into_workspace()?;
    snapbox::assert_data_eq!(
        graph_workspace(&workspace).to_string(),
        snapbox::str![[r#"
⌂:main[🌳] <> ✓refs/heads/main on 6b20716

"#]]
    );
    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
* 6b20716 (HEAD -> main, origin/main) add X
* ffde79e add A
* 86b55e6 add B
* 8d5739f add C

"#]]
    );

    Ok(())
}

#[test]
fn squash_merged_multi_commit_branch_is_pruned() -> Result<()> {
    let (_tmp, repo, mut meta, _description, mut db) =
        named_writable_scenario_with_description("squash-merged-branch")?;
    let target_sha = repo.rev_parse_single("main")?.detach();

    let project_meta = target_project_meta("refs/heads/main", target_sha)?;
    add_stack(&mut meta, 1, "A", StackState::InWorkspace);
    let graph =
        but_testsupport::graph_from_head(&repo, &meta, project_meta, &mut db, Options::limited())?;

    // Branch A holds two commits whose squashed sum is the target's new base commit.
    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
* 2d37747 (HEAD -> gitbutler/workspace) GitButler Workspace Commit
* 860210a (A) add A2
* 5434680 add A1
| * 6204bf3 (origin/main) add X
| * 039050a A1 + A2 (#1)
|/  
* 9bede57 (main) add M1

"#]]
    );

    let mut workspace = graph.into_workspace()?;
    // Neither commit is marked integrated up front - per-commit matching cannot see the squash.
    // The header describes local main; incoming history still comes from its upstream.
    assert_eq!(
        workspace
            .graph
            .project_meta
            .remote_target_ref(&repo)?
            .map(|name| name.to_string()),
        Some("refs/remotes/origin/main".to_owned()),
        "the fixture must configure the target upstream"
    );
    assert_eq!(
        workspace.incoming_target_commit_ids(&repo)?,
        Vec::from([
            repo.rev_parse_single("origin/main")?.detach(),
            repo.rev_parse_single("origin/main^")?.detach()
        ]),
        "incoming upstream commits must remain visible independently of the local target count"
    );
    snapbox::assert_data_eq!(
        graph_workspace(&workspace).to_string(),
        snapbox::str![[r#"
📕🏘️:gitbutler/workspace[🌳] <> ✓refs/heads/main on 9bede57
└── ≡📙:A on 9bede57 {1}
    └── 📙:A
        ├── ·860210a (🏘️)
        └── ·5434680 (🏘️)

"#]]
    );

    let project_meta = integrate_and_materialize(
        &mut workspace,
        &mut meta,
        &repo,
        &mut db,
        vec![BottomUpdate {
            kind: BottomUpdateKind::Rebase,
            selector: RelativeTo::Commit(repo.rev_parse_single("A~1")?.detach()),
        }],
    )?;

    let meta = empty_managed_workspace_metadata(&meta)?;
    let graph =
        but_testsupport::graph_from_head(&repo, &meta, project_meta, &mut db, Options::limited())?;
    let workspace = graph.into_workspace()?;
    // Neither commit matches the squash commit one-to-one, but their cumulative changeset
    // does - the branch must be recognized as integrated and leave the workspace.
    snapbox::assert_data_eq!(
        graph_workspace(&workspace).to_string(),
        snapbox::str![[r#"
⌂:main[🌳] <> ✓refs/heads/main on 6204bf3

"#]]
    );
    // A's commits are dropped rather than rebased into empty copies above the target tip.
    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
* 6204bf3 (HEAD -> main, origin/main) add X
* 039050a A1 + A2 (#1)
* 9bede57 add M1

"#]]
    );

    Ok(())
}

#[test]
fn squash_merged_multi_commit_lane_is_pruned_without_a_local_branch_on_top() -> Result<()> {
    for setup in [
        // An update of the branch `HEAD` is on starts from its commit.
        &["checkout A"][..],
        // Merging a PR with `gh pr merge --squash --delete-branch` deletes the local branch too.
        &["branch -D A"],
        &["update-ref refs/remotes/origin/A A", "branch -D A"],
    ] {
        let (_tmp, repo, mut meta, _description, mut db) =
            named_writable_scenario_with_description("squash-merged-branch")?;
        let bottom = repo.rev_parse_single("A~1")?.detach();
        for args in setup {
            git(&repo).args(args.split(' ')).run();
        }

        let project_meta =
            target_project_meta("refs/heads/main", repo.rev_parse_single("main")?.detach())?;
        let graph = but_testsupport::graph_from_head(
            &repo,
            &meta,
            project_meta,
            &mut db,
            Options::limited(),
        )?;
        let mut workspace = graph.into_workspace()?;
        integrate_and_materialize(
            &mut workspace,
            &mut meta,
            &repo,
            &mut db,
            vec![BottomUpdate {
                kind: BottomUpdateKind::Rebase,
                selector: RelativeTo::Commit(bottom),
            }],
        )?;

        // Its commits are upstream, so they go away instead of staying as empty ones.
        assert_eq!(
            repo.head_name()?.map(|name| name.to_string()).as_deref(),
            Some("refs/heads/main"),
            "{setup:?}"
        );
        assert_eq!(
            repo.head_id()?,
            repo.rev_parse_single("origin/main")?,
            "{setup:?}"
        );
    }
    Ok(())
}

#[test]
fn squash_merged_branch_below_stacked_work_is_pruned() -> Result<()> {
    let (_tmp, repo, mut meta, _description, mut db) =
        named_writable_scenario_with_description("squash-merged-branch-below-stacked-work")?;
    let target_sha = repo.rev_parse_single("main")?.detach();

    let project_meta = target_project_meta("refs/heads/main", target_sha)?;
    add_stack_with_segments(&mut meta, 1, "B", StackState::InWorkspace, &["A"]);
    let graph =
        but_testsupport::graph_from_head(&repo, &meta, project_meta, &mut db, Options::limited())?;

    // Branch B with unmerged work sits on branch A, whose commits were squash-merged.
    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
* ee705c0 (HEAD -> gitbutler/workspace) GitButler Workspace Commit
* d96a0bd (B) add B1
* 860210a (A) add A2
* 5434680 add A1
| * 6204bf3 (origin/main) add X
| * 039050a A1 + A2 (#1)
|/  
* 9bede57 (main) add M1

"#]]
    );

    let mut workspace = graph.into_workspace()?;
    // One stack, two segments: B's commit on top of A's two squash-merged ones.
    // The header describes local main; incoming history still comes from its upstream.
    assert_eq!(
        workspace
            .graph
            .project_meta
            .remote_target_ref(&repo)?
            .map(|name| name.to_string()),
        Some("refs/remotes/origin/main".to_owned()),
        "the fixture must configure the target upstream"
    );
    assert_eq!(
        workspace.incoming_target_commit_ids(&repo)?,
        Vec::from([
            repo.rev_parse_single("origin/main")?.detach(),
            repo.rev_parse_single("origin/main^")?.detach()
        ]),
        "incoming upstream commits must remain visible independently of the local target count"
    );
    snapbox::assert_data_eq!(
        graph_workspace(&workspace).to_string(),
        snapbox::str![[r#"
📕🏘️:gitbutler/workspace[🌳] <> ✓refs/heads/main on 9bede57
└── ≡📙:B on 9bede57 {1}
    ├── 📙:B
    │   └── ·d96a0bd (🏘️)
    └── 📙:A
        ├── ·860210a (🏘️)
        └── ·5434680 (🏘️)

"#]]
    );

    let project_meta = integrate_and_materialize(
        &mut workspace,
        &mut meta,
        &repo,
        &mut db,
        vec![BottomUpdate {
            kind: BottomUpdateKind::Rebase,
            selector: RelativeTo::Commit(repo.rev_parse_single("A~1")?.detach()),
        }],
    )?;

    let meta = empty_managed_workspace_metadata(&meta)?;
    let graph =
        but_testsupport::graph_from_head(&repo, &meta, project_meta, &mut db, Options::limited())?;
    let workspace = graph.into_workspace()?;
    // The trial at B's boundary misses (B carries unmerged work), but the retry at A's
    // boundary matches the squash commit: A is pruned while B is rebased onto the new
    // target and keeps its commit.
    snapbox::assert_data_eq!(
        graph_workspace(&workspace).to_string(),
        snapbox::str![[r#"
⌂:B[🌳] <> ✓refs/heads/main on 6204bf3
└── ≡:B[🌳] on 6204bf3 {1}
    └── :B[🌳]
        └── ·3f21b99

"#]]
    );
    // A's refs and commits are gone; B1 was rewritten on top of the target tip.
    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
* 3f21b99 (HEAD -> B) add B1
* 6204bf3 (origin/main) add X
* 039050a A1 + A2 (#1)
* 9bede57 (main) add M1

"#]]
    );

    Ok(())
}

#[test]
fn canceling_segments_above_squash_merged_bottom_are_not_swept_up() -> Result<()> {
    let (_tmp, repo, mut meta, _description, mut db) =
        named_writable_scenario_with_description("squash-merged-bottom-below-canceling-segments")?;
    let target_sha = repo.rev_parse_single("main")?.detach();

    let project_meta = target_project_meta("refs/heads/main", target_sha)?;
    add_stack_with_segments(&mut meta, 1, "C", StackState::InWorkspace, &["B", "A"]);
    let graph =
        but_testsupport::graph_from_head(&repo, &meta, project_meta, &mut db, Options::limited())?;

    // C's tip tree equals A's tip tree (B adds Y, C deletes it), and only A's changes
    // were squash-merged upstream.
    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
* c98519c (HEAD -> gitbutler/workspace) GitButler Workspace Commit
* c63394f (C) delete Y
* de9274b (B) add Y
* 860210a (A) add A2
* 5434680 add A1
| * cfc7fef (origin/main) add X
| * 80a3c61 A1 + A2 (#1)
|/  
* 9bede57 (main) add M1

"#]]
    );

    let mut workspace = graph.into_workspace()?;
    // One stack, three segments; nothing is detected as integrated up front.
    // The header describes local main; incoming history still comes from its upstream.
    assert_eq!(
        workspace
            .graph
            .project_meta
            .remote_target_ref(&repo)?
            .map(|name| name.to_string()),
        Some("refs/remotes/origin/main".to_owned()),
        "the fixture must configure the target upstream"
    );
    assert_eq!(
        workspace.incoming_target_commit_ids(&repo)?,
        Vec::from([
            repo.rev_parse_single("origin/main")?.detach(),
            repo.rev_parse_single("origin/main^")?.detach()
        ]),
        "incoming upstream commits must remain visible independently of the local target count"
    );
    snapbox::assert_data_eq!(
        graph_workspace(&workspace).to_string(),
        snapbox::str![[r#"
📕🏘️:gitbutler/workspace[🌳] <> ✓refs/heads/main on 9bede57
└── ≡📙:C on 9bede57 {1}
    ├── 📙:C
    │   └── ·c63394f (🏘️)
    ├── 📙:B
    │   └── ·de9274b (🏘️)
    └── 📙:A
        ├── ·860210a (🏘️)
        └── ·5434680 (🏘️)

"#]]
    );

    let project_meta = integrate_and_materialize(
        &mut workspace,
        &mut meta,
        &repo,
        &mut db,
        vec![BottomUpdate {
            kind: BottomUpdateKind::Rebase,
            selector: RelativeTo::Commit(repo.rev_parse_single("A~1")?.detach()),
        }],
    )?;

    let meta = empty_managed_workspace_metadata(&meta)?;
    let graph =
        but_testsupport::graph_from_head(&repo, &meta, project_meta, &mut db, Options::limited())?;
    let workspace = graph.into_workspace()?;
    // The cumulative diff at C's boundary equals the squash commit's changeset, but that
    // must only prune A: B's and C's changes cancel out and never landed individually.
    snapbox::assert_data_eq!(
        graph_workspace(&workspace).to_string(),
        snapbox::str![[r#"
⌂:C[🌳] <> ✓refs/heads/main on cfc7fef
└── ≡:C[🌳] on cfc7fef {1}
    ├── :C[🌳]
    │   └── ·1b83941
    └── :B
        └── ·30c179e

"#]]
    );
    // A's ref and commits are gone while B's and C's commits were rewritten onto the
    // target tip, keeping the never-landed add/delete pair.
    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
* 1b83941 (HEAD -> C) delete Y
* 30c179e (B) add Y
* cfc7fef (origin/main) add X
* 80a3c61 A1 + A2 (#1)
* 9bede57 (main) add M1

"#]]
    );

    Ok(())
}

#[test]
fn fully_integrated_single_branch_with_stale_target_parent_reparents_workspace_commit() -> Result<()>
{
    let (_tmp, repo, mut meta, _description, mut db) = named_writable_scenario_with_description(
        "fully-integrated-branch-with-stale-target-parent",
    )?;
    let target_sha = repo.rev_parse_single("main")?.detach();

    let project_meta = target_project_meta("refs/heads/main", target_sha)?;
    add_stack(&mut meta, 1, "A", StackState::InWorkspace);
    let graph =
        but_testsupport::graph_from_head(&repo, &meta, project_meta, &mut db, Options::limited())?;
    let mut workspace = graph.into_workspace()?;

    integrate_and_materialize(
        &mut workspace,
        &mut meta,
        &repo,
        &mut db,
        vec![BottomUpdate {
            kind: BottomUpdateKind::Rebase,
            selector: RelativeTo::Commit(repo.rev_parse_single("A")?.detach()),
        }],
    )?;

    // This is the `but merge` reconcile shape: the workspace commit merges the landed stack and
    // the stale target directly (an unnamed empty lane at the base). Removing the integrated
    // stack must not leave the workspace commit parented on the stale base — that would
    // materialize the old target's tree over the worktree.
    assert_eq!(
        workspace_parent_ids(&repo)?,
        vec![repo.rev_parse_single("origin/main")?.detach()],
        "workspace commit moves off the stale target parent onto the advanced target tip"
    );

    Ok(())
}

#[test]
fn fully_integrated_branch_with_selected_empty_sibling_keeps_following_it() -> Result<()> {
    let (_tmp, repo, mut meta, _description, mut db) = named_writable_scenario_with_description(
        "fully-integrated-branch-with-empty-sibling-at-stale-target",
    )?;
    let target_sha = repo.rev_parse_single("main")?.detach();

    let project_meta = target_project_meta("refs/heads/main", target_sha)?;
    add_stack(&mut meta, 1, "A", StackState::InWorkspace);
    add_stack(&mut meta, 2, "B", StackState::InWorkspace);
    let graph =
        but_testsupport::graph_from_head(&repo, &meta, project_meta, &mut db, Options::limited())?;
    let mut workspace = graph.into_workspace()?;

    integrate_and_materialize(
        &mut workspace,
        &mut meta,
        &repo,
        &mut db,
        vec![
            BottomUpdate {
                kind: BottomUpdateKind::Rebase,
                selector: RelativeTo::Commit(repo.rev_parse_single("A")?.detach()),
            },
            BottomUpdate {
                kind: BottomUpdateKind::Rebase,
                selector: RelativeTo::Reference(gix::refs::FullName::try_from("refs/heads/B")?),
            },
        ],
    )?;

    // Same shape as the stale-target-parent test, except the second lane is a named empty
    // branch B, selected for update like every named stack is by real callers. B has its own
    // rebase onto the target, and as the only lane left it's what `HEAD` is on.
    assert_eq!(
        repo.rev_parse_single("B")?,
        repo.rev_parse_single("origin/main")?,
        "the selected empty branch survives and rebases onto the advanced target tip"
    );
    assert_eq!(
        repo.head_name()?,
        Some(gix::refs::FullName::try_from("refs/heads/B")?),
        "the workspace is left for the empty branch, the only lane that remains"
    );

    Ok(())
}

#[test]
fn integrated_branch_in_a_stack_left_out_of_the_update_is_removed() -> Result<()> {
    let (_tmp, repo, mut meta, _description, mut db) =
        named_writable_scenario_with_description("fully-integrated-single-branch-target-advanced")?;
    let target_sha = repo.rev_parse_single("main")?.detach();

    let project_meta = target_project_meta("refs/heads/main", target_sha)?;
    add_stack(&mut meta, 1, "A", StackState::InWorkspace);
    let graph = but_testsupport::graph_from_head(
        &repo,
        &meta,
        project_meta.clone(),
        &mut db,
        Options::limited(),
    )?;

    let mut workspace = graph.into_workspace()?;
    let out = integrate_upstream(
        &mut workspace,
        &mut meta,
        project_meta.clone(),
        &repo,
        &mut db,
        vec![BottomUpdate {
            kind: BottomUpdateKind::Rebase,
            selector: RelativeTo::Commit(repo.rev_parse_single("A")?.detach()),
        }],
    )?;
    out.rebase.materialize(Default::default())?;

    assert!(
        repo.try_find_reference("A")?.is_none(),
        "an integrated branch goes even when its stack isn't rebased, as the selector isn't its bottom"
    );
    let graph =
        but_testsupport::graph_from_head(&repo, &meta, project_meta, &mut db, Options::limited())?;
    let workspace = graph.into_workspace()?;
    // The header describes local main; incoming history still comes from its upstream.
    assert_eq!(
        workspace
            .graph
            .project_meta
            .remote_target_ref(&repo)?
            .map(|name| name.to_string()),
        Some("refs/remotes/origin/main".to_owned()),
        "the fixture must configure the target upstream"
    );
    assert_eq!(
        workspace.incoming_target_commit_ids(&repo)?,
        Vec::from([repo.rev_parse_single("origin/main")?.detach()]),
        "incoming upstream commits must remain visible independently of the local target count"
    );
    snapbox::assert_data_eq!(
        graph_workspace(&workspace).to_string(),
        snapbox::str![[r#"
📕🏘️:gitbutler/workspace[🌳] <> ✓refs/heads/main on 8d5739f
└── ≡:anon: on 8d5739f
    └── :anon:
        ├── ·ffde79e (🏘️|✓)
        └── ·86b55e6 (🏘️|✓)

"#]]
    );

    Ok(())
}

#[test]
fn fully_integrated_single_branch_checks_out_advanced_merge_target() -> Result<()> {
    let (_tmp, repo, mut meta, _description, mut db) = named_writable_scenario_with_description(
        "fully-integrated-single-branch-target-advanced-through-merge",
    )?;
    let target_sha = repo.rev_parse_single("main")?.detach();

    let project_meta = target_project_meta("refs/heads/main", target_sha)?;
    add_stack(&mut meta, 1, "A", StackState::InWorkspace);
    let graph =
        but_testsupport::graph_from_head(&repo, &meta, project_meta, &mut db, Options::limited())?;

    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
* 9de7db5 (HEAD -> gitbutler/workspace) GitButler Workspace Commit
| * f27db86 (origin/main) add X
| *   4f5589a D
| |\  
| |/  
|/|   
* | ffde79e (A) add A
* | 86b55e6 add B
|/  
* 8d5739f (main) add C

"#]]
        .raw()
    );

    let mut workspace = graph.into_workspace()?;
    // The header describes local main; incoming history still comes from its upstream.
    assert_eq!(
        workspace
            .graph
            .project_meta
            .remote_target_ref(&repo)?
            .map(|name| name.to_string()),
        Some("refs/remotes/origin/main".to_owned()),
        "the fixture must configure the target upstream"
    );
    assert_eq!(
        workspace.incoming_target_commit_ids(&repo)?,
        Vec::from([
            repo.rev_parse_single("origin/main")?.detach(),
            repo.rev_parse_single("origin/main^")?.detach()
        ]),
        "incoming upstream commits must remain visible independently of the local target count"
    );
    snapbox::assert_data_eq!(
        graph_workspace(&workspace).to_string(),
        snapbox::str![[r#"
📕🏘️:gitbutler/workspace[🌳] <> ✓refs/heads/main on 8d5739f
└── ≡📙:A on 8d5739f {1}
    └── 📙:A
        ├── ·ffde79e (🏘️|✓)
        └── ·86b55e6 (🏘️|✓)

"#]]
    );

    let project_meta = integrate_and_materialize(
        &mut workspace,
        &mut meta,
        &repo,
        &mut db,
        vec![BottomUpdate {
            kind: BottomUpdateKind::Rebase,
            selector: RelativeTo::Commit(repo.rev_parse_single("A^")?.detach()),
        }],
    )?;

    let meta = empty_managed_workspace_metadata(&meta)?;
    let graph =
        but_testsupport::graph_from_head(&repo, &meta, project_meta, &mut db, Options::limited())?;
    let workspace = graph.into_workspace()?;
    snapbox::assert_data_eq!(
        graph_workspace(&workspace).to_string(),
        snapbox::str![[r#"
⌂:main[🌳] <> ✓refs/heads/main on f27db86

"#]]
    );
    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
* f27db86 (HEAD -> main, origin/main) add X
*   4f5589a D
|\  
| * ffde79e add A
| * 86b55e6 add B
|/  
* 8d5739f add C

"#]]
        .raw()
    );

    Ok(())
}

#[test]
fn direct_checkout_with_deleted_local_target_rejects_integration() -> Result<()> {
    let (_tmp, repo, mut meta, _description, mut db) =
        named_writable_scenario_with_description("fully-integrated-single-branch-target-advanced")?;
    git(&repo).args(["checkout", "A"]).run();
    remove_managed_workspace_ref(&repo)?;
    let target_sha = repo.rev_parse_single("main")?.detach();
    git(&repo).args(["branch", "-D", "main"]).run();
    // Git also removes branch.main's tracking configuration. Reopen to observe that change.
    let repo = gix::open(repo.path())?;
    let project_meta = target_project_meta("refs/heads/main", target_sha)?;
    assert!(
        project_meta.remote_target_ref(&repo)?.is_none(),
        "deleting main removes its upstream mapping"
    );
    assert!(
        repo.try_find_reference("refs/remotes/origin/main")?
            .is_some(),
        "the remote-tracking ref remains, but must not be guessed as an upstream"
    );
    let refs_before = git(&repo).args(["show-ref"]).output()?.stdout;
    let status_before = git(&repo)
        .args(["status", "--porcelain=v1"])
        .output()?
        .stdout;
    let config_before = git(&repo)
        .args(["config", "--local", "--list"])
        .output()?
        .stdout;
    let head_before = repo.head_name()?;
    let mut workspace = but_testsupport::graph_from_head(
        &repo,
        &meta,
        project_meta.clone(),
        &mut db,
        Options::limited(),
    )?
    .into_workspace()?;
    let error = integrate_upstream(
        &mut workspace,
        &mut meta,
        project_meta,
        &repo,
        &mut db,
        vec![BottomUpdate {
            kind: BottomUpdateKind::Rebase,
            selector: RelativeTo::Commit(repo.rev_parse_single("A^")?.detach()),
        }],
    )
    .err()
    .expect("pull must reject a deleted local target");
    assert_eq!(
        error.to_string(),
        "The configured target branch 'refs/heads/main' is missing. Restore it or configure another target before pulling.",
        "report the missing local target before attempting upstream integration"
    );
    assert_eq!(
        repo.head_name()?,
        head_before,
        "rejection keeps A checked out"
    );
    assert_eq!(
        git(&repo).args(["show-ref"]).output()?.stdout,
        refs_before,
        "rejection neither removes A nor creates replacement branches"
    );
    assert_eq!(
        git(&repo)
            .args(["status", "--porcelain=v1"])
            .output()?
            .stdout,
        status_before,
        "rejection leaves index and worktree state unchanged"
    );
    assert_eq!(
        git(&repo)
            .args(["config", "--local", "--list"])
            .output()?
            .stdout,
        config_before,
        "rejection leaves target configuration unchanged"
    );
    Ok(())
}

#[test]
fn fully_integrated_direct_checkout_with_diverged_local_target_creates_unique_canned_branch()
-> Result<()> {
    let (_tmp, mut repo, mut meta, _description, mut db) =
        named_writable_scenario_with_description("fully-integrated-single-branch-target-advanced")?;
    git(&repo).args(["checkout", "A"]).run();
    remove_managed_workspace_ref(&repo)?;
    let target_sha = repo.rev_parse_single("main")?.detach();
    let target_tip = repo.rev_parse_single("origin/main")?.detach();
    // A diverged local target must stay untouched, so checkout needs a collision-free fallback.
    let local_tip = repo
        .commit(
            "refs/heads/main",
            "local target divergence",
            repo.find_commit(target_sha)?.tree_id()?,
            [target_sha],
        )?
        .detach();
    force_prefixless_canned_branch_name(&mut repo)?;
    let branch_1: gix::refs::FullName = "refs/heads/branch-1".try_into()?;
    let branch_2: gix::refs::FullName = "refs/heads/branch-2".try_into()?;

    repo.reference(
        branch_1.as_ref(),
        target_tip,
        PreviousValue::MustNotExist,
        "reserve first canned branch name",
    )?;
    let project_meta = target_project_meta("refs/heads/main", target_sha)?;
    let graph =
        but_testsupport::graph_from_head(&repo, &meta, project_meta, &mut db, Options::limited())?;
    let mut workspace = graph.into_workspace()?;
    let project_meta = workspace.graph.project_meta.clone();
    let but_workspace::IntegrateUpstreamOutcome { rebase, .. } = integrate_upstream(
        &mut workspace,
        &mut meta,
        project_meta,
        &repo,
        &mut db,
        vec![BottomUpdate {
            kind: BottomUpdateKind::Rebase,
            selector: RelativeTo::Commit(repo.rev_parse_single("A^")?.detach()),
        }],
    )?;

    let preview = rebase.overlayed_graph()?.into_workspace()?;
    assert_eq!(
        preview.ref_name(),
        Some(branch_2.as_ref()),
        "dry-run overlay should show the replacement canned branch as the checked-out branch"
    );
    assert!(
        repo.try_find_reference(branch_2.as_ref())?.is_none(),
        "dry-run preview should not create the replacement branch on disk"
    );
    drop(preview);

    rebase.materialize(Default::default())?;

    assert!(
        repo.try_find_reference("A")?.is_none(),
        "fully integrated checked-out branch should be removed"
    );
    assert_eq!(
        repo.find_reference(branch_1.as_ref())?.id(),
        target_tip,
        "the pre-existing canned branch collision should be left untouched"
    );
    assert_eq!(
        repo.rev_parse_single("main")?.detach(),
        local_tip,
        "integration must preserve the diverged local target"
    );
    assert_eq!(
        repo.find_reference(branch_2.as_ref())?.id(),
        target_tip,
        "replacement canned branch should point at the latest target tip"
    );
    assert_eq!(
        repo.head_name()?,
        Some(branch_2),
        "HEAD should stay attached to the replacement canned branch"
    );

    Ok(())
}

#[test]
fn empty_integrated_direct_checkout_is_replaced() -> Result<()> {
    let (_tmp, mut repo, mut meta, _description, mut db) =
        named_writable_scenario_with_description("empty-integrated-branch-direct-checkout")?;
    force_prefixless_canned_branch_name(&mut repo)?;
    remove_managed_workspace_ref(&repo)?;
    let target_sha = repo.rev_parse_single("main")?.detach();
    let target_tip = repo.rev_parse_single("origin/main")?.detach();
    let topic_tip = repo.rev_parse_single("topic")?.detach();
    let remote_topic_tip = repo.rev_parse_single("origin/topic")?.detach();

    assert_eq!(
        topic_tip, remote_topic_tip,
        "the empty local branch should be classified through its tracking tip"
    );
    assert_eq!(
        repo.merge_base(remote_topic_tip, target_tip)?
            .map(gix::Id::detach),
        Some(remote_topic_tip),
        "the tracking tip should be reachable from the target"
    );

    let project_meta = target_project_meta("refs/heads/main", target_sha)?;
    let graph =
        but_testsupport::graph_from_head(&repo, &meta, project_meta, &mut db, Options::limited())?;
    let mut workspace = graph.into_workspace()?;
    assert!(
        workspace
            .stacks
            .first()
            .and_then(|stack| stack.segments.first())
            .is_some_and(|segment| segment.commits.is_empty()),
        "the checked-out branch should be empty in the workspace projection"
    );

    let project_meta = workspace.graph.project_meta.clone();
    let but_workspace::IntegrateUpstreamOutcome { rebase, .. } = integrate_upstream(
        &mut workspace,
        &mut meta,
        project_meta,
        &repo,
        &mut db,
        vec![BottomUpdate {
            kind: BottomUpdateKind::Rebase,
            selector: RelativeTo::Reference(gix::refs::FullName::try_from("refs/heads/topic")?),
        }],
    )?;
    rebase.materialize(Default::default())?;

    assert!(
        repo.try_find_reference("topic")?.is_none(),
        "an empty checked-out branch should be removed when its tracking tip is integrated"
    );
    assert_eq!(
        repo.head_id()?,
        target_tip,
        "replacement checkout should land at the latest target tip"
    );

    Ok(())
}

#[test]
fn local_only_empty_direct_checkout_is_preserved() -> Result<()> {
    let (_tmp, mut repo, mut meta, _description, mut db) =
        named_writable_scenario_with_description("empty-integrated-branch-direct-checkout")?;
    remove_managed_workspace_ref(&repo)?;
    repo.config_snapshot_mut()
        .set_raw_value("branch.topic.merge", "refs/heads/pushed-topic")?;
    git(&repo)
        .args(["update-ref", "-d", "refs/remotes/origin/topic"])
        .run();
    let target_sha = repo.rev_parse_single("main")?.detach();
    let target_tip = repo.rev_parse_single("origin/main")?.detach();

    let project_meta = target_project_meta("refs/heads/main", target_sha)?;
    let graph =
        but_testsupport::graph_from_head(&repo, &meta, project_meta, &mut db, Options::limited())?;
    let mut workspace = graph.into_workspace()?;
    let project_meta = workspace.graph.project_meta.clone();
    let but_workspace::IntegrateUpstreamOutcome { rebase, .. } = integrate_upstream_with_hints(
        &mut workspace,
        &mut meta,
        project_meta,
        &repo,
        &mut db,
        vec![BottomUpdate {
            kind: BottomUpdateKind::Rebase,
            selector: RelativeTo::Reference(gix::refs::FullName::try_from("refs/heads/topic")?),
        }],
        &[ReviewIntegrationHint {
            head_commit_at_merge: repo.rev_parse_single("topic")?.detach(),
            source_branch: "topic".into(),
        }],
        SignCommit::IfSignCommitsEnabled,
        true,
    )?;
    rebase.materialize(Default::default())?;

    assert_eq!(
        repo.find_reference("topic")?.id(),
        target_tip,
        "an empty local-only branch should ignore a review matching only its local name"
    );
    assert_eq!(
        repo.head_name()?,
        Some(gix::refs::FullName::try_from("refs/heads/topic")?),
        "the preserved local-only branch should remain checked out"
    );

    Ok(())
}

/// The target's own local branch, checked out with no commits of its own, as in a project
/// working directly on `main`, with the target one commit ahead.
fn checked_out_local_target_workspace() -> Result<(
    tempfile::TempDir,
    gix::Repository,
    but_meta::VirtualBranchesMetadata,
    but_db::DbHandle,
    but_graph::Workspace,
)> {
    let (tmp, repo, meta, _description, mut db) =
        named_writable_scenario_with_description("checked-out-local-target-behind")?;
    remove_managed_workspace_ref(&repo)?;
    let target_sha = repo.rev_parse_single("main")?.detach();
    let project_meta = target_project_meta("refs/heads/main", target_sha)?;
    let graph =
        but_testsupport::graph_from_head(&repo, &meta, project_meta, &mut db, Options::limited())?;
    let workspace = graph.into_workspace()?;
    assert!(
        workspace.stacks.is_empty(),
        "the target's own local branch is in no stack, so callers have no update to pass for it"
    );
    Ok((tmp, repo, meta, db, workspace))
}

#[test]
fn checked_out_local_target_follows_the_target() -> Result<()> {
    let (tmp, repo, mut meta, mut db, mut workspace) = checked_out_local_target_workspace()?;
    let target_tip = repo.rev_parse_single("origin/main")?.detach();

    let project_meta = workspace.graph.project_meta.clone();
    let but_workspace::IntegrateUpstreamOutcome { rebase, .. } = integrate_upstream(
        &mut workspace,
        &mut meta,
        project_meta,
        &repo,
        &mut db,
        vec![],
    )?;
    rebase.materialize(Default::default())?;

    assert_eq!(
        repo.find_reference("main")?.id(),
        target_tip,
        "the checked-out target branch moves to the target"
    );
    assert_eq!(
        repo.head_name()?,
        Some(gix::refs::FullName::try_from("refs/heads/main")?),
        "and stays checked out"
    );
    assert_eq!(
        std::fs::read_to_string(tmp.path().join("file.txt"))?,
        "two\n",
        "with the target's changes in the worktree"
    );
    Ok(())
}

/// Fetching doesn't wait for an update, so it can move the upstream once the graph is built.
#[test]
fn commits_fetched_during_an_update_are_left_for_the_next_one() -> Result<()> {
    let (_tmp, repo, mut meta, mut db, mut workspace) = checked_out_local_target_workspace()?;
    let target_tip = repo.rev_parse_single("origin/main")?.detach();
    let fetched = repo
        .commit(
            "refs/remotes/origin/main",
            "three",
            repo.find_commit(target_tip)?.tree_id()?,
            [target_tip],
        )?
        .detach();

    let project_meta =
        integrate_and_materialize(&mut workspace, &mut meta, &repo, &mut db, vec![])?;

    assert_eq!(
        (project_meta.target_commit_id, repo.head_id()?.detach()),
        (Some(target_tip), target_tip),
        "the update goes to where the target was when it started"
    );
    assert_eq!(
        repo.rev_parse_single("origin/main")?,
        fetched,
        "and what was fetched stays"
    );
    Ok(())
}

/// Going by where the target was would move the local branch back.
#[test]
fn local_target_moving_during_an_update_stops_it() -> Result<()> {
    for has_upstream in [true, false] {
        let (_tmp, mut repo, mut meta, mut db, mut workspace) =
            checked_out_local_target_workspace()?;
        // As `git pull` does, which moves both.
        let target_tip = repo.rev_parse_single("origin/main")?.detach();
        let pulled = repo
            .commit(
                "refs/remotes/origin/main",
                "three",
                repo.find_commit(target_tip)?.tree_id()?,
                [target_tip],
            )?
            .detach();
        repo.reference("refs/heads/main", pulled, PreviousValue::Any, "")?;
        if !has_upstream {
            repo.config_snapshot_mut()
                .remove_section("branch", Some("main".into()));
        }

        let result = integrate_and_materialize(&mut workspace, &mut meta, &repo, &mut db, vec![]);

        assert_eq!(
            result.unwrap_err().to_string(),
            format!("Failed to find commit {pulled} in rebase editor"),
            "going on would move the target back, has_upstream: {has_upstream}"
        );
        assert_eq!(
            repo.head_id()?,
            pulled,
            "the target keeps its new commit, has_upstream: {has_upstream}"
        );
    }
    Ok(())
}

#[test]
fn worktree_is_rebased_when_the_checked_out_local_target_is_already_up_to_date() -> Result<()> {
    let (tmp, repo, mut meta, mut db, _) = checked_out_local_target_workspace()?;
    let old_target = repo.rev_parse_single("main")?.detach();
    let target_tip = repo.rev_parse_single("origin/main")?.detach();
    let worktree = tmp.path().join("wt");
    git(&repo)
        .args(["worktree", "add", "-b", "feature"])
        .arg(&worktree)
        .run();
    let worktree = open_repo(&worktree)?;
    git(&worktree)
        .args(["commit", "--allow-empty", "-m", "feature work"])
        .run();
    // As with a plain `git pull`, which leaves the stored target commit behind.
    git(&repo).args(["merge", "--ff-only", "origin/main"]).run();
    db.worktree_meta_mut().mark_adopted()?;

    let project_meta = target_project_meta("refs/heads/main", old_target)?;
    let mut workspace = but_testsupport::graph_from_head(
        &repo,
        &meta,
        project_meta.clone(),
        &mut db,
        Options {
            worktrees: true,
            ..Options::limited()
        },
    )?
    .into_workspace()?;
    let but_workspace::IntegrateUpstreamOutcome { rebase, .. } = integrate_upstream(
        &mut workspace,
        &mut meta,
        project_meta,
        &repo,
        &mut db,
        // `main`'s new commit is above the old target, so callers pass an update for it too.
        // Without that one `main` isn't moved, and the worktree keeps its history anyway.
        [target_tip, worktree.head_id()?.detach()]
            .map(|bottom| BottomUpdate {
                kind: BottomUpdateKind::Rebase,
                selector: RelativeTo::Commit(bottom),
            })
            .into(),
    )?;
    rebase.materialize(Default::default())?;

    assert_eq!(
        repo.find_reference("main")?.id(),
        target_tip,
        "the checked-out target branch is already where it belongs"
    );
    assert_eq!(
        repo.rev_parse_single("feature~1")?,
        target_tip,
        "the worktree's commit sits on the target, rather than on nothing"
    );
    Ok(())
}

fn commit_file(repo: &gix::Repository, name: &str) {
    let file = repo.workdir().expect("non-bare").join(name);
    std::fs::write(file, name).expect("can write");
    git(repo).args(["add", name]).run();
    git(repo).args(["commit", "-m", name]).run();
}

/// Rebase everything on top of `bottoms`, in the checkout and in linked worktrees, onto the target.
fn rebase_with_worktrees(
    repo: &gix::Repository,
    meta: &mut but_meta::VirtualBranchesMetadata,
    db: &mut but_db::DbHandle,
    old_target: gix::ObjectId,
    bottoms: [&str; 2],
) -> Result<String> {
    db.worktree_meta_mut().mark_adopted()?;
    let project_meta = target_project_meta("refs/heads/main", old_target)?;
    let mut workspace = but_testsupport::graph_from_head(
        repo,
        meta,
        project_meta.clone(),
        db,
        Options {
            worktrees: true,
            ..Options::limited()
        },
    )?
    .into_workspace()?;
    let updates = bottoms
        .into_iter()
        .map(|bottom| {
            Ok(BottomUpdate {
                kind: BottomUpdateKind::Rebase,
                selector: RelativeTo::Commit(repo.rev_parse_single(bottom)?.detach()),
            })
        })
        .collect::<Result<_>>()?;
    let but_workspace::IntegrateUpstreamOutcome { rebase, .. } =
        integrate_upstream(&mut workspace, meta, project_meta, repo, db, updates)?;
    rebase.materialize(Default::default())?;
    Ok(visualize_commit_graph_all(repo)?)
}

#[test]
fn branch_that_merged_the_local_target_is_rebased_while_a_worktree_builds_on_it() -> Result<()> {
    let (tmp, repo, mut meta, mut db, _) = checked_out_local_target_workspace()?;
    let old_target = repo.rev_parse_single("main")?.detach();
    git(&repo).args(["checkout", "-b", "topic"]).run();
    commit_file(&repo, "topic");

    // `main` follows the target for a while, and gets merged.
    git(&repo).args(["checkout", "main"]).run();
    git(&repo).args(["merge", "--ff-only", "origin/main"]).run();
    commit_file(&repo, "three");
    let worktree = tmp.path().join("wt");
    git(&repo)
        .args(["worktree", "add", "-b", "feature"])
        .arg(&worktree)
        .run();
    let worktree = open_repo(&worktree)?;
    commit_file(&worktree, "feature");
    git(&repo).args(["checkout", "--detach"]).run();
    commit_file(&repo, "four");
    git(&repo)
        .args(["update-ref", "refs/remotes/origin/main", "HEAD"])
        .run();
    git(&repo).args(["checkout", "topic"]).run();
    git(&repo).args(["merge", "-m", "merge main", "main"]).run();

    // The lowest commits above the old target, the second one through `feature` and `main`.
    let graph = rebase_with_worktrees(
        &repo,
        &mut meta,
        &mut db,
        old_target,
        ["topic^", "feature~2"],
    )?;
    snapbox::assert_data_eq!(
        graph,
        snapbox::str![[r#"
* 0d925af (feature) feature
| *   cb2ac1b (HEAD -> topic) merge main
| |\  
| |/  
|/|   
| * cd54d8b topic
|/  
* 690e074 (origin/main) four
* 0b7a327 (main) three
* 7f27508 add two
* b0898fa add one

"#]]
        .raw()
    );
    Ok(())
}

#[test]
fn checkouts_on_a_padding_commit_are_rebased() -> Result<()> {
    let (tmp, repo, mut meta, mut db, _) = checked_out_local_target_workspace()?;
    let old_target = repo.rev_parse_single("main")?.detach();
    let worktree = tmp.path().join("wt");
    git(&repo)
        .args(["worktree", "add", "--detach"])
        .arg(&worktree)
        .run();
    let worktree = open_repo(&worktree)?;
    git(&repo).args(["checkout", "-b", "topic"]).run();
    for (repo, name) in [(&repo, "topic"), (&worktree, "detached")] {
        commit_file(repo, name);
        git(repo)
            .args(["commit", "--allow-empty", "-m"])
            .arg(but_core::commit::padding::TITLE)
            .run();
    }

    let detached = format!("{}^", worktree.head_id()?);
    let bottoms = ["topic^", &detached];
    let graph = rebase_with_worktrees(&repo, &mut meta, &mut db, old_target, bottoms)?;
    // Both commits sit on the target, without padding commits, as neither is conflicted.
    snapbox::assert_data_eq!(
        graph,
        snapbox::str![[r#"
* bd404c9 (HEAD -> topic) topic
| * 33beb9f detached
|/  
* 7f27508 (origin/main) add two
* b0898fa (main) add one

"#]]
        .raw()
    );
    Ok(())
}

#[test]
fn changes_amended_into_a_padding_commit_stop_the_update() -> Result<()> {
    for amend_in_worktree in [false, true] {
        let (tmp, repo, mut meta, mut db, _) = checked_out_local_target_workspace()?;
        let old_target = repo.rev_parse_single("main")?.detach();
        let worktree = tmp.path().join("wt");
        git(&repo)
            .args(["worktree", "add", "--detach"])
            .arg(&worktree)
            .run();
        let worktree = open_repo(&worktree)?;
        git(&repo).args(["checkout", "-b", "topic"]).run();
        commit_file(&repo, "topic");
        commit_file(&worktree, "detached");
        let bottoms = [repo.head_id()?.to_string(), worktree.head_id()?.to_string()];

        let checkout = if amend_in_worktree { &worktree } else { &repo };
        commit_file(checkout, "amended");
        git(checkout)
            .args(["commit", "--amend", "-m"])
            .arg(but_core::commit::padding::TITLE)
            .run();
        let head = checkout.head_id()?.detach();

        let bottoms = bottoms.each_ref().map(String::as_str);
        let err = rebase_with_worktrees(&repo, &mut meta, &mut db, old_target, bottoms)
            .expect_err("the rebase editor leaves out the commit and would drop its changes");
        assert!(
            err.to_string().contains("in rebase editor"),
            "the amended commit is what stops the update: {err}"
        );
        assert_eq!(
            checkout.head_id()?,
            head,
            "the amended commit stays checked out, so its changes are kept"
        );
    }
    Ok(())
}

#[test]
fn worktree_that_merged_a_landed_branch_is_rebased_while_another_builds_on_that_branch()
-> Result<()> {
    let (tmp, repo, mut meta, mut db, _) = checked_out_local_target_workspace()?;
    let old_target = repo.rev_parse_single("main")?.detach();
    git(&repo).args(["checkout", "-b", "side"]).run();
    commit_file(&repo, "side");
    git(&repo)
        .args(["checkout", "--detach", "origin/main"])
        .run();
    git(&repo).args(["merge", "-m", "merge side", "side"]).run();
    git(&repo)
        .args(["update-ref", "refs/remotes/origin/main", "HEAD"])
        .run();
    git(&repo).args(["checkout", "main"]).run();

    // The worktrees are in name order, so `side` is in the lane of `a`, and `b` forks off below it.
    let add_worktree = |name: &str, start: &str| -> Result<gix::Repository> {
        let dir = tmp.path().join(name);
        git(&repo)
            .args(["worktree", "add", "-b", name])
            .arg(&dir)
            .arg(start)
            .run();
        open_repo(&dir)
    };
    // The merge has a change of its own, or it would be dropped along with `side`.
    let a = add_worktree("a", "main")?;
    git(&a)
        .args(["merge", "--no-ff", "--no-commit", "side"])
        .run();
    commit_file(&a, "merge side into a");
    let b = add_worktree("b", "side")?;
    commit_file(&b, "one-b");

    let graph = rebase_with_worktrees(&repo, &mut meta, &mut db, old_target, ["a", "side"])?;
    snapbox::assert_data_eq!(
        graph,
        snapbox::str![[r#"
* 3707a28 (a) merge side into a
|\
| * 5dd0e8b (b) one-b
|/  
*   81f44d5 (HEAD -> main, origin/main) merge side
|\  
| * 04218d0 side
* | 7f27508 add two
|/  
* b0898fa add one

"#]]
        .raw()
    );
    Ok(())
}

/// Check out a new branch `topic`, let `make_commits` commit files there by name, put the commits
/// in `upstream` on the target as a single commit each, and rebase `topic` onto that target.
fn graph_of_partially_integrated_topic(
    make_commits: impl FnOnce(&gix::Repository, &dyn Fn(&str)),
    upstream: &[&str],
    bottom: &str,
) -> Result<String> {
    let (tmp, repo, mut meta, mut db, _) = checked_out_local_target_workspace()?;
    let old_target = repo.rev_parse_single("main")?.detach();
    git(&repo).args(["checkout", "-b", "topic"]).run();
    make_commits(&repo, &|name| {
        std::fs::write(tmp.path().join(name), name).expect("can write");
        git(&repo).args(["add", name]).run();
        git(&repo).args(["commit", "-m", name]).run();
    });
    git(&repo)
        .args(["checkout", "--detach", "origin/main"])
        .run();
    for commits in upstream {
        git(&repo).args(["cherry-pick", "-n", commits]).run();
        git(&repo).args(["commit", "-m", "upstream"]).run();
    }
    git(&repo)
        .args(["update-ref", "refs/remotes/origin/main", "HEAD"])
        .run();
    git(&repo).args(["checkout", "topic"]).run();

    let project_meta = target_project_meta("refs/heads/main", old_target)?;
    let mut workspace = but_testsupport::graph_from_head(
        &repo,
        &meta,
        project_meta.clone(),
        &mut db,
        Options::limited(),
    )?
    .into_workspace()?;
    let bottom = repo.rev_parse_single(bottom)?.detach();
    let but_workspace::IntegrateUpstreamOutcome { rebase, .. } = integrate_upstream(
        &mut workspace,
        &mut meta,
        project_meta,
        &repo,
        &mut db,
        vec![BottomUpdate {
            kind: BottomUpdateKind::Rebase,
            selector: RelativeTo::Commit(bottom),
        }],
    )?;
    rebase.materialize(Default::default())?;
    Ok(visualize_commit_graph_all(&repo)?)
}

/// Merge a side branch with `commits` that starts at `start` into `topic`.
fn merge_side(repo: &gix::Repository, commit: &dyn Fn(&str), start: &str, commits: &[&str]) {
    git(repo).args(["checkout", "-b", "side", start]).run();
    for name in commits {
        commit(name);
    }
    git(repo).args(["checkout", "topic"]).run();
    git(repo)
        .args(["merge", "--no-ff", "-m", "merge side", "side"])
        .run();
    git(repo).args(["branch", "-D", "side"]).run();
}

#[test]
fn commits_below_integrated_ones_are_kept() -> Result<()> {
    let graph = graph_of_partially_integrated_topic(
        |repo, commit| {
            commit("first");
            // This brings in a single commit, so the merge has the same changes as that one.
            git(repo)
                .args(["merge", "--no-ff", "-m", "merge the target", "origin/main"])
                .run();
            commit("second");
        },
        &["topic"],
        ":/first",
    )?;
    snapbox::assert_data_eq!(
        graph,
        snapbox::str![[r#"
* 5f04225 (HEAD -> topic) first
* afc81ea (origin/main) upstream
* 7f27508 add two
* b0898fa (main) add one

"#]]
        .raw()
    );
    Ok(())
}

#[test]
fn integrated_merge_is_dropped_with_the_side_it_merged() -> Result<()> {
    let graph = graph_of_partially_integrated_topic(
        |repo, commit| {
            commit("first");
            merge_side(repo, commit, "main", &["side 1", "side 2"]);
            commit("last");
        },
        // Squashed, so it matches the merge rather than the commits on the side.
        &["main..topic^^2"],
        ":/first",
    )?;
    snapbox::assert_data_eq!(
        graph,
        snapbox::str![[r#"
* e295cde (HEAD -> topic) last
* dbc0d75 first
* cfbfd8f (origin/main) upstream
* 7f27508 add two
* b0898fa (main) add one

"#]]
        .raw()
    );
    Ok(())
}

#[test]
fn integrated_merge_brings_in_the_target_if_its_first_parent_is_not_rebased() -> Result<()> {
    let graph = graph_of_partially_integrated_topic(
        |repo, commit| {
            commit("first");
            merge_side(repo, commit, "main", &["side 1", "side 2"]);
            commit("last");
        },
        &["main..topic^^2"],
        ":/side 1",
    )?;
    snapbox::assert_data_eq!(
        graph,
        snapbox::str![[r#"
* 7fa6979 (HEAD -> topic) last
*   49d1311 merge side
|\  
| * cfbfd8f (origin/main) upstream
| * 7f27508 add two
* | 40a2fac first
|/  
* b0898fa (main) add one

"#]]
        .raw()
    );
    Ok(())
}

#[test]
fn branch_starting_with_a_merge_is_rebased() -> Result<()> {
    let graph = graph_of_partially_integrated_topic(
        |repo, commit| {
            merge_side(repo, commit, "main", &["side"]);
            commit("last");
        },
        &[],
        ":/merge side",
    )?;
    // The update names the merge, so it moves onto the target and `last` follows. `side` isn't named.
    snapbox::assert_data_eq!(
        graph,
        snapbox::str![[r#"
* afccd93 (HEAD -> topic) last
*   dbad582 merge side
|\  
| * 04218d0 side
* | 7f27508 (origin/main) add two
|/  
* b0898fa (main) add one

"#]]
        .raw()
    );
    Ok(())
}

#[test]
fn merge_with_integrated_side_keeps_distinct_parents() -> Result<()> {
    let graph = graph_of_partially_integrated_topic(
        |repo, commit| {
            commit("first");
            merge_side(repo, commit, "topic", &["side 1", "side 2"]);
            commit("last");
        },
        &["topic^^2^", "topic^^2"],
        ":/first",
    )?;
    snapbox::assert_data_eq!(
        graph,
        snapbox::str![[r#"
* fa24130 (HEAD -> topic) last
*   592209b merge side
|\  
* | 3cd8c32 first
|/  
* d265d11 (origin/main) upstream
* 92abcbd upstream
* 7f27508 add two
* b0898fa (main) add one

"#]]
        .raw()
    );
    Ok(())
}

#[test]
fn merge_is_dropped_once_all_commits_are_integrated() -> Result<()> {
    let graph = graph_of_partially_integrated_topic(
        |repo, commit| {
            commit("first");
            merge_side(repo, commit, "topic", &["side 1", "side 2"]);
            commit("last");
            // With another branch on the same commit, `topic` is rebased by name, as the branches
            // of worktrees always are.
            git(repo).args(["branch", "other"]).run();
        },
        &["topic~2", "topic^^2^", "topic^^2", "topic"],
        ":/first",
    )?;
    snapbox::assert_data_eq!(
        graph,
        snapbox::str![[r#"
* 7987e4c (HEAD -> topic, origin/main, other) upstream
* 0f48076 upstream
* aa2c1ce upstream
* ebdfe44 upstream
* 7f27508 add two
* b0898fa (main) add one

"#]]
        .raw()
    );
    Ok(())
}

#[test]
fn checked_out_local_target_reports_dirty_worktree_conflicts() -> Result<()> {
    let (tmp, repo, mut meta, mut db, mut workspace) = checked_out_local_target_workspace()?;
    let main = repo.find_reference("main")?.id().detach();
    std::fs::write(tmp.path().join("file.txt"), "dirty\n")?;

    let project_meta = workspace.graph.project_meta.clone();
    let but_workspace::IntegrateUpstreamOutcome { rebase, .. } = integrate_upstream(
        &mut workspace,
        &mut meta,
        project_meta,
        &repo,
        &mut db,
        vec![],
    )?;

    assert_eq!(
        worktree_conflicts_for_rebase(&rebase)?,
        vec![but_serde::BStringForFrontend::from("file.txt")],
        "the target changed the same lines as the uncommitted change"
    );
    assert_eq!(
        repo.find_reference("main")?.id(),
        main,
        "the preview leaves the branch where it is"
    );
    Ok(())
}

#[test]
fn empty_direct_checkout_with_merged_review_for_pushed_branch_is_replaced() -> Result<()> {
    let (_tmp, mut repo, mut meta, _description, mut db) =
        named_writable_scenario_with_description("empty-integrated-branch-direct-checkout")?;
    force_prefixless_canned_branch_name(&mut repo)?;
    remove_managed_workspace_ref(&repo)?;
    repo.config_snapshot_mut()
        .set_raw_value("branch.topic.merge", "refs/heads/pushed-topic")?;
    git(&repo)
        .args(["update-ref", "-d", "refs/remotes/origin/topic"])
        .run();
    let target_sha = repo.rev_parse_single("main")?.detach();
    let target_tip = repo.rev_parse_single("origin/main")?.detach();
    let review_head = repo.rev_parse_single("topic")?.detach();

    let project_meta = target_project_meta("refs/heads/main", target_sha)?;
    let graph =
        but_testsupport::graph_from_head(&repo, &meta, project_meta, &mut db, Options::limited())?;
    let mut workspace = graph.into_workspace()?;
    let project_meta = workspace.graph.project_meta.clone();
    let out = integrate_upstream_with_hints(
        &mut workspace,
        &mut meta,
        project_meta,
        &repo,
        &mut db,
        vec![BottomUpdate {
            kind: BottomUpdateKind::Rebase,
            selector: RelativeTo::Reference(gix::refs::FullName::try_from("refs/heads/topic")?),
        }],
        &[ReviewIntegrationHint {
            head_commit_at_merge: review_head,
            source_branch: "pushed-topic".into(),
        }],
        SignCommit::IfSignCommitsEnabled,
        true,
    )?;
    out.rebase.materialize(Default::default())?;

    assert!(
        repo.try_find_reference("topic")?.is_none(),
        "an empty checked-out branch should be removed when its associated review is merged"
    );
    assert_eq!(
        repo.head_id()?,
        target_tip,
        "replacement checkout should land at the latest target tip"
    );

    Ok(())
}

#[test]
fn empty_direct_checkout_ignores_same_named_review_for_different_head() -> Result<()> {
    let (_tmp, mut repo, mut meta, _description, mut db) =
        named_writable_scenario_with_description("empty-integrated-branch-direct-checkout")?;
    remove_managed_workspace_ref(&repo)?;
    repo.config_snapshot_mut()
        .set_raw_value("branch.topic.merge", "refs/heads/pushed-topic")?;
    git(&repo)
        .args(["update-ref", "-d", "refs/remotes/origin/topic"])
        .run();
    let target_sha = repo.rev_parse_single("main")?.detach();
    let target_tip = repo.rev_parse_single("origin/main")?.detach();
    let topic_tip = repo.rev_parse_single("topic")?.detach();
    assert_ne!(
        topic_tip, target_tip,
        "the colliding review head must differ from the checked-out branch tip"
    );

    let project_meta = target_project_meta("refs/heads/main", target_sha)?;
    let graph =
        but_testsupport::graph_from_head(&repo, &meta, project_meta, &mut db, Options::limited())?;
    let mut workspace = graph.into_workspace()?;
    let project_meta = workspace.graph.project_meta.clone();
    let out = integrate_upstream_with_hints(
        &mut workspace,
        &mut meta,
        project_meta,
        &repo,
        &mut db,
        vec![BottomUpdate {
            kind: BottomUpdateKind::Rebase,
            selector: RelativeTo::Reference(gix::refs::FullName::try_from("refs/heads/topic")?),
        }],
        &[ReviewIntegrationHint {
            head_commit_at_merge: target_tip,
            source_branch: "pushed-topic".into(),
        }],
        SignCommit::IfSignCommitsEnabled,
        true,
    )?;
    out.rebase.materialize(Default::default())?;

    assert_eq!(
        repo.find_reference("topic")?.id(),
        target_tip,
        "a same-named review for another head must not delete the local branch"
    );
    assert_eq!(
        repo.head_name()?,
        Some(gix::refs::FullName::try_from("refs/heads/topic")?),
        "the preserved branch should remain checked out"
    );

    Ok(())
}

#[test]
fn empty_workspace_reparents_workspace_commit_to_advanced_target() -> Result<()> {
    let (_tmp, repo, meta, _description, mut db) =
        named_writable_scenario_with_description("empty-workspace-target-advanced")?;
    let target_sha = repo.rev_parse_single("main^")?.detach();

    let project_meta = target_project_meta("refs/heads/main", target_sha)?;
    let mut meta = empty_managed_workspace_metadata(&meta)?;
    let graph =
        but_testsupport::graph_from_head(&repo, &meta, project_meta, &mut db, Options::limited())?;
    let mut workspace = graph.into_workspace()?;
    integrate_and_materialize(&mut workspace, &mut meta, &repo, &mut db, vec![])?;

    assert_eq!(
        repo.rev_parse_single("gitbutler/workspace^")?,
        repo.rev_parse_single("origin/main")?,
        "empty workspace commit should move from stored target commit to current target ref tip"
    );

    Ok(())
}

#[test]
fn empty_workspace_reparents_workspace_commit_to_merge_advanced_target() -> Result<()> {
    let (_tmp, repo, meta, _description, mut db) =
        named_writable_scenario_with_description("empty-workspace-target-advanced-through-merge")?;
    let target_sha = repo.rev_parse_single("main~2")?.detach();

    let project_meta = target_project_meta("refs/heads/main", target_sha)?;
    let mut meta = empty_managed_workspace_metadata(&meta)?;
    let graph =
        but_testsupport::graph_from_head(&repo, &meta, project_meta, &mut db, Options::limited())?;
    let mut workspace = graph.into_workspace()?;
    integrate_and_materialize(&mut workspace, &mut meta, &repo, &mut db, vec![])?;

    assert_eq!(
        workspace_first_parent(&repo)?,
        repo.rev_parse_single("origin/main")?,
        "empty workspace commit should move to the target tip when the target advanced through a merge"
    );

    Ok(())
}

#[test]
fn workspace_target_parent_updates_while_stack_parent_remains_anonymous_segment_remains()
-> Result<()> {
    let (_tmp, repo, mut meta, _description, mut db) = named_writable_scenario_with_description(
        "workspace-target-parent-and-stack-target-advanced",
    )?;
    let target_sha = repo.rev_parse_single("target-sha")?.detach();
    let anonymous_commit_c2 = repo.rev_parse_single("gitbutler/workspace^")?.detach();

    let project_meta = target_project_meta("refs/heads/main", target_sha)?;
    add_stack(&mut meta, 1, "A", StackState::InWorkspace);
    let graph =
        but_testsupport::graph_from_head(&repo, &meta, project_meta, &mut db, Options::limited())?;
    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
*   e854d6a (HEAD -> gitbutler/workspace) GitButler Workspace Commit
|\  
| * 90d25da (A) add A
* | 0d97cc1 add C2
|/  
| * 20a5ffc (origin/main, main) add X
|/  
* fe9ae6e (target-sha) add C1

"#]]
        .raw()
    );

    let mut workspace = graph.into_workspace()?;
    snapbox::assert_data_eq!(
        graph_workspace(&workspace).to_string(),
        snapbox::str![[r#"
📕🏘️:gitbutler/workspace[🌳] <> ✓refs/heads/main⇣1 on fe9ae6e
├── ≡:anon: on fe9ae6e
│   └── :anon:
│       └── ·0d97cc1 (🏘️)
└── ≡📙:A on fe9ae6e {1}
    └── 📙:A
        └── ·90d25da (🏘️)

"#]]
    );
    let project_meta = integrate_and_materialize(
        &mut workspace,
        &mut meta,
        &repo,
        &mut db,
        vec![BottomUpdate {
            kind: BottomUpdateKind::Rebase,
            selector: RelativeTo::Commit(repo.rev_parse_single("A")?.detach()),
        }],
    )?;

    let graph =
        but_testsupport::graph_from_head(&repo, &meta, project_meta, &mut db, Options::limited())?;
    let workspace = graph.into_workspace()?;
    snapbox::assert_data_eq!(
        graph_workspace(&workspace).to_string(),
        snapbox::str![[r#"
📕🏘️:gitbutler/workspace[🌳] <> ✓refs/heads/main on fe9ae6e
├── ≡:anon: on fe9ae6e
│   └── :anon:
│       └── ·0d97cc1 (🏘️)
├── ≡📙:target-sha on fe9ae6e {[..]}
│   └── 📙:target-sha
└── ≡📙:A on 20a5ffc {1}
    └── 📙:A
        └── ·c529875 (🏘️)

"#]]
    );
    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
*   06beb96 (HEAD -> gitbutler/workspace) GitButler Workspace Commit
|\  
| * c529875 (A) add A
| * 20a5ffc (origin/main, main) add X
* | 0d97cc1 add C2
|/  
* fe9ae6e (target-sha) add C1

"#]]
        .raw()
    );
    assert_eq!(
        workspace_parent_ids(&repo)?,
        vec![anonymous_commit_c2, repo.rev_parse_single("A")?.detach(),],
        "workspace commit should keep the remaining stack parent and anonymous commit"
    );

    Ok(())
}

#[test]
fn dry_run_reports_dirty_worktree_conflicts_against_resulting_workspace_head() -> Result<()> {
    let (tmp, repo, mut meta, _description, mut db) =
        named_writable_scenario_with_description("upstream-integration-worktree-conflict")?;
    let target_sha = repo.rev_parse_single("main^")?.detach();

    let project_meta = target_project_meta("refs/heads/main", target_sha)?;
    add_stack(&mut meta, 1, "A", StackState::InWorkspace);
    let graph = but_testsupport::graph_from_head(
        &repo,
        &meta,
        project_meta.clone(),
        &mut db,
        Options::limited(),
    )?;
    let mut workspace = graph.into_workspace()?;

    std::fs::write(tmp.path().join("shared.txt"), "dirty\n")?;
    let but_workspace::IntegrateUpstreamOutcome { rebase, .. } = integrate_upstream(
        &mut workspace,
        &mut meta,
        project_meta,
        &repo,
        &mut db,
        vec![BottomUpdate {
            kind: BottomUpdateKind::Rebase,
            selector: RelativeTo::Commit(repo.rev_parse_single("A")?.detach()),
        }],
    )?;

    let conflicts = worktree_conflicts_for_rebase(&rebase)?;
    assert_eq!(
        conflicts,
        vec![but_serde::BStringForFrontend::from("shared.txt")],
        "dirty worktree conflict preview should report paths that would conflict on the resulting workspace head"
    );
    assert_eq!(
        repo.head()?
            .id()
            .context("HEAD should point to gitbutler/workspace")?,
        repo.rev_parse_single("gitbutler/workspace")?,
        "dry-run conflict preview must not materialize the rebase"
    );

    Ok(())
}

#[test]
fn dry_run_reports_index_only_conflicts_against_resulting_workspace_head() -> Result<()> {
    let (tmp, repo, mut meta, _description, mut db) =
        named_writable_scenario_with_description("upstream-integration-worktree-conflict")?;
    let target_sha = repo.rev_parse_single("main^")?.detach();

    let project_meta = target_project_meta("refs/heads/main", target_sha)?;
    add_stack(&mut meta, 1, "A", StackState::InWorkspace);
    let graph = but_testsupport::graph_from_head(
        &repo,
        &meta,
        project_meta.clone(),
        &mut db,
        Options::limited(),
    )?;
    let mut workspace = graph.into_workspace()?;

    std::fs::write(tmp.path().join("shared.txt"), "dirty\n")?;
    git(&repo).args(["add", "shared.txt"]).run();
    std::fs::write(tmp.path().join("shared.txt"), "base\n")?;
    let but_workspace::IntegrateUpstreamOutcome { rebase, .. } = integrate_upstream(
        &mut workspace,
        &mut meta,
        project_meta,
        &repo,
        &mut db,
        vec![BottomUpdate {
            kind: BottomUpdateKind::Rebase,
            selector: RelativeTo::Commit(repo.rev_parse_single("A")?.detach()),
        }],
    )?;

    let conflicts = worktree_conflicts_for_rebase(&rebase)?;
    assert_eq!(
        conflicts,
        vec![but_serde::BStringForFrontend::from("shared.txt")],
        "index-only conflict preview should report staged paths that would conflict on the resulting workspace head"
    );

    Ok(())
}

#[test]
fn partially_integrated_branch_leaves_multi_branch_stack() -> Result<()> {
    let (_tmp, repo, mut meta, _description, mut db) =
        named_writable_scenario_with_description("partially-integrated-multi-branch-stack")?;
    let target_sha = repo.rev_parse_single("main")?.detach();

    let project_meta = target_project_meta("refs/heads/main", target_sha)?;
    add_stack_with_segments(&mut meta, 1, "A", StackState::InWorkspace, &["C"]);
    add_stack(&mut meta, 2, "B", StackState::InWorkspace);
    let graph =
        but_testsupport::graph_from_head(&repo, &meta, project_meta, &mut db, Options::limited())?;

    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
*   cf53402 (HEAD -> gitbutler/workspace) GitButler Workspace Commit
|\  
| * 44c9428 (A) add A1
| * f1e7451 (origin/main, C) add C1
* | b38b04b (B) add B1
|/  
* 3183e43 (main) M1

"#]]
        .raw()
    );

    let mut workspace = graph.into_workspace()?;
    snapbox::assert_data_eq!(
        graph_workspace(&workspace).to_string(),
        snapbox::str![[r#"
📕🏘️:gitbutler/workspace[🌳] <> ✓refs/heads/main on 3183e43
├── ≡📙:A on 3183e43 {1}
│   ├── 📙:A
│   │   └── ·44c9428 (🏘️)
│   └── 📙:C
│       └── ·f1e7451 (🏘️|✓)
└── ≡📙:B on 3183e43 {2}
    └── 📙:B
        └── ·b38b04b (🏘️)

"#]]
    );

    let project_meta = integrate_and_materialize(
        &mut workspace,
        &mut meta,
        &repo,
        &mut db,
        vec![
            BottomUpdate {
                kind: BottomUpdateKind::Rebase,
                selector: RelativeTo::Commit(repo.rev_parse_single("C")?.detach()),
            },
            BottomUpdate {
                kind: BottomUpdateKind::Rebase,
                selector: RelativeTo::Commit(repo.rev_parse_single("B")?.detach()),
            },
        ],
    )?;

    let graph =
        but_testsupport::graph_from_head(&repo, &meta, project_meta, &mut db, Options::limited())?;
    let workspace = graph.into_workspace()?;
    snapbox::assert_data_eq!(
        graph_workspace(&workspace).to_string(),
        snapbox::str![[r#"
📕🏘️:gitbutler/workspace[🌳] <> ✓refs/heads/main on f1e7451
├── ≡📙:A on f1e7451 {1}
│   └── 📙:A
│       └── ·44c9428 (🏘️)
└── ≡📙:B on f1e7451 {2}
    └── 📙:B
        └── ·a27415e (🏘️)

"#]]
    );
    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
*   e5b11e7 (HEAD -> gitbutler/workspace) GitButler Workspace Commit
|\  
| * a27415e (B) add B1
* | 44c9428 (A) add A1
|/  
* f1e7451 (origin/main) add C1
* 3183e43 (main) M1

"#]]
        .raw()
    );

    Ok(())
}

#[test]
fn fully_integrated_multi_branch_stack_leaves_workspace_shape() -> Result<()> {
    let (_tmp, repo, mut meta, _description, mut db) =
        named_writable_scenario_with_description("fully-integrated-multi-branch-stack")?;
    let target_sha = repo.rev_parse_single("main")?.detach();

    let project_meta = target_project_meta("refs/heads/main", target_sha)?;
    add_stack_with_segments(&mut meta, 1, "A", StackState::InWorkspace, &["C"]);
    add_stack(&mut meta, 2, "B", StackState::InWorkspace);
    let graph =
        but_testsupport::graph_from_head(&repo, &meta, project_meta, &mut db, Options::limited())?;

    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
*   cf53402 (HEAD -> gitbutler/workspace) GitButler Workspace Commit
|\  
| * 44c9428 (origin/main, A) add A1
| * f1e7451 (C) add C1
* | b38b04b (B) add B1
|/  
* 3183e43 (main) M1

"#]]
        .raw()
    );

    let mut workspace = graph.into_workspace()?;
    snapbox::assert_data_eq!(
        graph_workspace(&workspace).to_string(),
        snapbox::str![[r#"
📕🏘️:gitbutler/workspace[🌳] <> ✓refs/heads/main on 3183e43
├── ≡📙:A on 3183e43 {1}
│   ├── 📙:A
│   │   └── ·44c9428 (🏘️|✓)
│   └── 📙:C
│       └── ·f1e7451 (🏘️|✓)
└── ≡📙:B on 3183e43 {2}
    └── 📙:B
        └── ·b38b04b (🏘️)

"#]]
    );

    let project_meta = integrate_and_materialize(
        &mut workspace,
        &mut meta,
        &repo,
        &mut db,
        vec![
            BottomUpdate {
                kind: BottomUpdateKind::Rebase,
                selector: RelativeTo::Commit(repo.rev_parse_single("C")?.detach()),
            },
            BottomUpdate {
                kind: BottomUpdateKind::Rebase,
                selector: RelativeTo::Commit(repo.rev_parse_single("B")?.detach()),
            },
        ],
    )?;

    let graph =
        but_testsupport::graph_from_head(&repo, &meta, project_meta, &mut db, Options::limited())?;
    let workspace = graph.into_workspace()?;
    snapbox::assert_data_eq!(
        graph_workspace(&workspace).to_string(),
        snapbox::str![[r#"
⌂:B[🌳] <> ✓refs/heads/main on 44c9428
└── ≡:B[🌳] on 44c9428 {1}
    └── :B[🌳]
        └── ·f59d71f

"#]]
    );
    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
* f59d71f (HEAD -> B) add B1
* 44c9428 (origin/main) add A1
* f1e7451 add C1
* 3183e43 (main) M1

"#]]
    );

    Ok(())
}

#[test]
fn fully_integrated_two_stacks_checkout_local_target_at_target_tip() -> Result<()> {
    let (_tmp, repo, mut meta, _description, mut db) =
        named_writable_scenario_with_description("fully-integrated-two-stacks")?;
    let target_sha = repo.rev_parse_single("main~2")?.detach();
    let target_tip = repo.rev_parse_single("origin/main")?.detach();
    let local_target_ref: gix::refs::FullName = "refs/heads/main".try_into()?;

    let project_meta = target_project_meta("refs/heads/main", target_sha)?;
    add_stack(&mut meta, 1, "A", StackState::InWorkspace);
    add_stack(&mut meta, 2, "B", StackState::InWorkspace);
    let graph = but_testsupport::graph_from_head(
        &repo,
        &meta,
        project_meta.clone(),
        &mut db,
        Options::limited(),
    )?;

    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
*   9d7da88 (HEAD -> gitbutler/workspace) GitButler Workspace Commit
|\  
| | *   5f7d45e (origin/main, main) Merging B into base
| | |\  
| |_|/  
|/| |   
* | | b38b04b (B) add B1
| | * 1f7670a Merging A into base
| |/| 
|/|/  
| * 905d6e5 (A) add A1
|/  
* 3183e43 M1

"#]]
        .raw()
    );

    let mut workspace = graph.into_workspace()?;
    snapbox::assert_data_eq!(
        graph_workspace(&workspace).to_string(),
        snapbox::str![[r#"
📕🏘️:gitbutler/workspace[🌳] <> ✓refs/heads/main⇣2 on 3183e43
├── ≡📙:A on 3183e43 {1}
│   └── 📙:A
│       └── ·905d6e5 (🏘️|✓)
└── ≡📙:B on 3183e43 {2}
    └── 📙:B
        └── ·b38b04b (🏘️|✓)

"#]]
    );

    let mut db = but_testsupport::in_memory_db();
    let out = integrate_upstream_with_hints(
        &mut workspace,
        &mut meta,
        project_meta,
        &repo,
        &mut db,
        vec![
            BottomUpdate {
                kind: BottomUpdateKind::Rebase,
                selector: RelativeTo::Commit(repo.rev_parse_single("A")?.detach()),
            },
            BottomUpdate {
                kind: BottomUpdateKind::Rebase,
                selector: RelativeTo::Commit(repo.rev_parse_single("B")?.detach()),
            },
        ],
        &[],
        SignCommit::IfSignCommitsEnabled,
        true,
    )?;

    let preview = out.rebase.overlayed_graph()?.into_workspace()?;
    assert_eq!(
        preview.ref_name(),
        Some(local_target_ref.as_ref()),
        "dry-run overlay should show the local target as the checkout"
    );
    assert_eq!(
        repo.head_name()?,
        Some(but_core::WORKSPACE_REF_NAME.try_into()?),
        "dry-run preview should not change the checkout on disk"
    );
    drop(preview);

    out.rebase.materialize(Default::default())?;

    assert!(repo.try_find_reference("A")?.is_none());
    assert!(repo.try_find_reference("B")?.is_none());
    assert!(
        repo.try_find_reference(but_core::WORKSPACE_REF_NAME)?
            .is_none(),
        "the empty managed workspace reference should be removed"
    );
    assert_eq!(
        repo.find_reference(local_target_ref.as_ref())?.id(),
        target_tip,
        "the local target should point at the latest target tip"
    );
    assert_eq!(
        repo.head_name()?,
        Some(local_target_ref),
        "HEAD should be attached to the local target"
    );

    Ok(())
}

#[test]
fn content_integrated_single_branch_checks_out_target_tip() -> Result<()> {
    let (_tmp, repo, mut meta, _description, mut db) = named_writable_scenario_with_description(
        "fully-content-integrated-single-branch-target-advanced",
    )?;
    let target_sha = repo.rev_parse_single("main~3")?.detach();

    let project_meta = target_project_meta("refs/heads/main", target_sha)?;
    add_stack(&mut meta, 1, "A", StackState::InWorkspace);
    let graph =
        but_testsupport::graph_from_head(&repo, &meta, project_meta, &mut db, Options::limited())?;
    let mut workspace = graph.into_workspace()?;

    integrate_and_materialize(
        &mut workspace,
        &mut meta,
        &repo,
        &mut db,
        vec![BottomUpdate {
            kind: BottomUpdateKind::Rebase,
            selector: RelativeTo::Commit(repo.rev_parse_single("A^")?.detach()),
        }],
    )?;

    assert_eq!(
        repo.head_name()?.as_ref().map(|name| name.as_bstr()),
        Some("refs/heads/main".into()),
        "the last stack being content integrated should leave the workspace for the local target"
    );
    assert_eq!(
        repo.head_id()?,
        repo.rev_parse_single("origin/main")?,
        "the local target should have moved to the target tip"
    );
    assert!(
        repo.try_find_reference(but_core::WORKSPACE_REF_NAME)?
            .is_none(),
        "the empty managed workspace reference should be gone"
    );

    Ok(())
}

#[test]
fn content_integrated_stack_does_not_reparent_while_stack_parent_remains() -> Result<()> {
    let (_tmp, repo, mut meta, _description, mut db) = named_writable_scenario_with_description(
        "content-integrated-stack-with-remaining-stack-target-advanced",
    )?;
    let target_sha = repo.rev_parse_single("main~2")?.detach();

    let project_meta = target_project_meta("refs/heads/main", target_sha)?;
    add_stack(&mut meta, 1, "A", StackState::InWorkspace);
    add_stack(&mut meta, 2, "B", StackState::InWorkspace);
    let graph =
        but_testsupport::graph_from_head(&repo, &meta, project_meta, &mut db, Options::limited())?;
    let mut workspace = graph.into_workspace()?;

    integrate_and_materialize(
        &mut workspace,
        &mut meta,
        &repo,
        &mut db,
        vec![BottomUpdate {
            kind: BottomUpdateKind::Rebase,
            selector: RelativeTo::Commit(repo.rev_parse_single("A")?.detach()),
        }],
    )?;

    assert_eq!(
        repo.head_name()?,
        Some(gix::refs::FullName::try_from("refs/heads/B")?),
        "the workspace is left for the remaining stack"
    );

    Ok(())
}

#[test]
fn merged_lane_without_a_branch_stays_when_no_lane_is_updated() -> Result<()> {
    let (_tmp, repo, mut meta, _description, mut db) =
        named_writable_scenario_with_description("fully-integrated-branch")?;
    let merged = repo.rev_parse_single("A")?.detach();
    let project_meta = target_project_meta("refs/heads/main", merged)?;
    add_stack(&mut meta, 2, "B", StackState::InWorkspace);
    git(&repo).args(["branch", "-D", "A"]).run();
    let graph =
        but_testsupport::graph_from_head(&repo, &meta, project_meta, &mut db, Options::limited())?;
    let mut workspace = graph.into_workspace()?;

    integrate_and_materialize(&mut workspace, &mut meta, &repo, &mut db, vec![])?;

    let workdir = repo.workdir().context("BUG: scenario has a worktree")?;
    assert!(
        workdir.join("A.txt").exists(),
        "B doesn't have the merged file yet, so the lane that has it stays"
    );
    Ok(())
}

#[test]
fn orphan_reparent_does_not_run_when_parent_remains() -> Result<()> {
    let (_tmp, repo, mut meta, _description, mut db) =
        named_writable_scenario_with_description("fully-integrated-branch")?;
    let target_sha = repo.rev_parse_single("main")?.detach();

    let project_meta = target_project_meta("refs/heads/main", target_sha)?;
    add_stack(&mut meta, 1, "A", StackState::InWorkspace);
    add_stack(&mut meta, 2, "B", StackState::InWorkspace);
    let graph =
        but_testsupport::graph_from_head(&repo, &meta, project_meta, &mut db, Options::limited())?;
    let mut workspace = graph.into_workspace()?;

    integrate_and_materialize(
        &mut workspace,
        &mut meta,
        &repo,
        &mut db,
        vec![BottomUpdate {
            kind: BottomUpdateKind::Rebase,
            selector: RelativeTo::Commit(repo.rev_parse_single("A")?.detach()),
        }],
    )?;

    assert_eq!(
        repo.head_name()?,
        Some(gix::refs::FullName::try_from("refs/heads/B")?),
        "the workspace is left for the remaining stack"
    );
    assert_ne!(
        repo.head_id()?,
        repo.rev_parse_single("origin/main")?,
        "the remaining stack keeps its commit rather than being taken to the target"
    );

    Ok(())
}

#[test]
fn integrating_an_empty_stack_checks_it_out_at_the_target_tip() -> Result<()> {
    let (_tmp, repo, mut meta, _description, mut db) =
        named_writable_scenario_with_description("fully-integrated-empty-stack-target-advanced")?;
    let target_sha = repo.rev_parse_single("main^")?.detach();

    let project_meta = target_project_meta("refs/heads/main", target_sha)?;
    add_stack(&mut meta, 1, "B", StackState::InWorkspace);
    let graph =
        but_testsupport::graph_from_head(&repo, &meta, project_meta, &mut db, Options::limited())?;
    let mut workspace = graph.into_workspace()?;

    integrate_and_materialize(
        &mut workspace,
        &mut meta,
        &repo,
        &mut db,
        vec![BottomUpdate {
            kind: BottomUpdateKind::Rebase,
            selector: RelativeTo::Reference(gix::refs::FullName::try_from("refs/heads/B")?),
        }],
    )?;

    // The workspace is left for what remains of the stack, at the target tip rather than orphaned.
    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
* 2eb11a7 (HEAD -> B, origin/main, main) add X
* 8d5739f add C

"#]]
    );

    Ok(())
}

#[test]
fn empty_branch_with_integrated_remote_tip_is_removed() -> Result<()> {
    let (_tmp, repo, mut meta, _description, mut db) =
        named_writable_scenario_with_description("empty-branch-remote-tip-integrated")?;
    let target_sha = repo.rev_parse_single("main^")?.detach();

    let project_meta = target_project_meta("refs/heads/main", target_sha)?;
    add_stack(&mut meta, 1, "topic", StackState::InWorkspace);
    let graph = but_testsupport::graph_from_head(
        &repo,
        &meta,
        project_meta.clone(),
        &mut db,
        Options::limited(),
    )?;
    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
* 6b2e0ef (HEAD -> gitbutler/workspace) GitButler Workspace Commit
| *   364a08f (origin/main, main) merge topic
| |\  
| |/  
|/|   
* | 6ba217e (origin/topic, topic) add topic
|/  
* 563a7fc add base

"#]]
        .raw()
    );

    let mut workspace = graph.into_workspace()?;
    snapbox::assert_data_eq!(
        graph_workspace(&workspace).to_string(),
        snapbox::str![[r#"
📕🏘️:gitbutler/workspace[🌳] <> ✓refs/heads/main⇣1 on 563a7fc
└── ≡📙:topic <> origin/topic on 563a7fc {1}
    └── 📙:topic <> origin/topic
        └── ❄️6ba217e (🏘️|✓)

"#]]
    );

    let topic_bottom_commit = repo.rev_parse_single("topic")?.object()?.id;
    let out = integrate_upstream(
        &mut workspace,
        &mut meta,
        project_meta.clone(),
        &repo,
        &mut db,
        vec![BottomUpdate {
            kind: BottomUpdateKind::Rebase,
            selector: RelativeTo::Commit(topic_bottom_commit),
        }],
    )?;
    out.rebase.materialize(Default::default())?;
    let graph =
        but_testsupport::graph_from_head(&repo, &meta, project_meta, &mut db, Options::limited())?;
    let workspace = graph.into_workspace()?;
    snapbox::assert_data_eq!(
        graph_workspace(&workspace).to_string(),
        snapbox::str![[r#"
⌂:main[🌳] <> ✓refs/heads/main⇣2 on 563a7fc
└── ≡:main[🌳] <> origin/main on 563a7fc {1}
    └── :main[🌳] <> origin/main
        └── ❄️364a08f (✓)

"#]]
    );
    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
*   364a08f (HEAD -> main, origin/main) merge topic
|\  
| * 6ba217e (origin/topic) add topic
|/  
* 563a7fc add base

"#]]
        .raw()
    );

    Ok(())
}

#[test]
fn non_empty_branch_with_integrated_remote_tip_keeps_local_work() -> Result<()> {
    let (_tmp, repo, mut meta, _description, mut db) =
        named_writable_scenario_with_description("non-empty-branch-remote-tip-integrated")?;
    let target_sha = repo.rev_parse_single("main^")?.detach();

    let project_meta = target_project_meta("refs/heads/main", target_sha)?;
    add_stack(&mut meta, 1, "topic", StackState::InWorkspace);
    let graph = but_testsupport::graph_from_head(
        &repo,
        &meta,
        project_meta.clone(),
        &mut db,
        Options::limited(),
    )?;

    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
* bb8f85a (HEAD -> gitbutler/workspace) GitButler Workspace Commit
* f1a3cba (topic) add local
| *   364a08f (origin/main, main) merge topic
| |\  
| |/  
|/|   
* | 6ba217e (origin/topic) add topic
|/  
* 563a7fc add base

"#]]
        .raw()
    );

    let mut workspace = graph.into_workspace()?;
    snapbox::assert_data_eq!(
        graph_workspace(&workspace).to_string(),
        snapbox::str![[r#"
📕🏘️:gitbutler/workspace[🌳] <> ✓refs/heads/main⇣1 on 563a7fc
└── ≡📙:topic <> origin/topic⇡1 on 563a7fc {1}
    └── 📙:topic <> origin/topic⇡1
        ├── ·f1a3cba (🏘️)
        └── ❄️6ba217e (🏘️|✓)

"#]]
    );
    let topic_base = repo.rev_parse_single("topic~")?.object()?.id;
    integrate_and_materialize(
        &mut workspace,
        &mut meta,
        &repo,
        &mut db,
        vec![BottomUpdate {
            kind: BottomUpdateKind::Rebase,
            selector: RelativeTo::Commit(topic_base),
        }],
    )?;

    assert!(
        repo.try_find_reference("topic")?.is_some(),
        "branch should remain because it still has local work above its integrated tracking tip",
    );
    assert_eq!(
        repo.find_commit(repo.rev_parse_single("topic")?)?
            .message_raw()?
            .to_str()?
            .trim_end(),
        "add local",
    );
    let graph =
        but_testsupport::graph_from_head(&repo, &meta, project_meta, &mut db, Options::limited())?;
    let workspace = graph.into_workspace()?;
    snapbox::assert_data_eq!(
        graph_workspace(&workspace).to_string(),
        snapbox::str![[r#"
⌂:topic[🌳] <> ✓refs/heads/main on 364a08f
└── ≡:topic[🌳] <> origin/topic⇡1 on 364a08f {1}
    └── :topic[🌳] <> origin/topic⇡1
        └── ·f3ceb3d

"#]]
    );
    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
* f3ceb3d (HEAD -> topic) add local
*   364a08f (origin/main, main) merge topic
|\  
| * 6ba217e (origin/topic) add topic
|/  
* 563a7fc add base

"#]]
        .raw()
    );

    Ok(())
}

#[test]
fn empty_branch_above_integrated_branch_is_preserved() -> Result<()> {
    let (_tmp, repo, mut meta, _description, mut db) =
        named_writable_scenario_with_description("merged-branch-below-empty-branch")?;
    let target_sha = repo.rev_parse_single("main^")?.detach();

    let project_meta = target_project_meta("refs/heads/main", target_sha)?;
    add_stack_with_segments(&mut meta, 1, "top", StackState::InWorkspace, &["bottom"]);
    let graph = but_testsupport::graph_from_head(
        &repo,
        &meta,
        project_meta.clone(),
        &mut db,
        Options::limited(),
    )?;
    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
* 07e525c (HEAD -> gitbutler/workspace) GitButler Workspace Commit
| *   334227d (origin/main, main) merge bottom
| |\  
| |/  
|/|   
* | 141de4f (origin/top, origin/bottom, top, bottom) add bottom
|/  
* 563a7fc add base

"#]]
        .raw()
    );

    let mut workspace = graph.into_workspace()?;
    snapbox::assert_data_eq!(
        graph_workspace(&workspace).to_string(),
        snapbox::str![[r#"
📕🏘️:gitbutler/workspace[🌳] <> ✓refs/heads/main⇣1 on 563a7fc
└── ≡📙:top <> origin/top on 563a7fc {1}
    ├── 📙:top <> origin/top
    └── 📙:bottom <> origin/bottom
        └── ❄️141de4f (🏘️|✓)

"#]]
    );

    let bottom_bottom_commit = repo.rev_parse_single("bottom")?.object()?.id;
    let out = integrate_upstream(
        &mut workspace,
        &mut meta,
        project_meta.clone(),
        &repo,
        &mut db,
        vec![BottomUpdate {
            kind: BottomUpdateKind::Rebase,
            selector: RelativeTo::Commit(bottom_bottom_commit),
        }],
    )?;

    out.rebase.materialize(Default::default())?;
    let graph =
        but_testsupport::graph_from_head(&repo, &meta, project_meta, &mut db, Options::limited())?;
    let workspace = graph.into_workspace()?;
    snapbox::assert_data_eq!(
        graph_workspace(&workspace).to_string(),
        snapbox::str![[r#"
⌂:top[🌳] <> ✓refs/heads/main on 334227d
└── ≡:top[🌳] <> origin/top on 334227d {1}
    └── :top[🌳] <> origin/top

"#]]
    );
    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
*   334227d (HEAD -> top, origin/main, main) merge bottom
|\  
| * 141de4f (origin/top, origin/bottom) add bottom
|/  
* 563a7fc add base

"#]]
        .raw()
    );

    Ok(())
}

#[test]
fn integrated_bottom_under_empty_direct_checkout_is_removed_and_top_is_preserved() -> Result<()> {
    let (_tmp, repo, mut meta, _description, mut db) = named_writable_scenario_with_description(
        "merged-branch-below-empty-branch-direct-checkout",
    )?;
    let target_sha = repo.rev_parse_single("main^")?.detach();
    let target_tip = repo.rev_parse_single("origin/main")?.detach();
    let bottom_tip = repo.rev_parse_single("bottom")?.detach();
    let top_tip = repo.rev_parse_single("top")?.detach();
    assert_eq!(
        top_tip, bottom_tip,
        "the checked-out top branch should initially be empty above bottom"
    );

    let project_meta = target_project_meta("refs/heads/main", target_sha)?;
    let graph = but_testsupport::graph_from_head(
        &repo,
        &meta,
        project_meta.clone(),
        &mut db,
        Options::limited(),
    )?;
    let mut workspace = graph.into_workspace()?;
    let out = integrate_upstream(
        &mut workspace,
        &mut meta,
        project_meta,
        &repo,
        &mut db,
        vec![BottomUpdate {
            kind: BottomUpdateKind::Rebase,
            selector: RelativeTo::Commit(bottom_tip),
        }],
    )?;
    out.rebase.materialize(Default::default())?;

    assert!(
        repo.try_find_reference("bottom")?.is_none(),
        "the integrated bottom branch should be deleted"
    );
    assert_eq!(
        repo.find_reference("top")?.id(),
        target_tip,
        "the empty top branch should advance to the target tip"
    );
    assert_eq!(
        repo.head_name()?,
        Some(gix::refs::FullName::try_from("refs/heads/top")?),
        "the empty top branch should remain checked out"
    );

    Ok(())
}

#[test]
fn fully_integrated_single_branch_at_target_tip_checks_out_target() -> Result<()> {
    let (_tmp, repo, mut meta, _description, mut db) =
        named_writable_scenario_with_description("fully-integrated-single-branch")?;
    let target_sha = repo.rev_parse_single("main")?.detach();

    let project_meta = target_project_meta("refs/heads/main", target_sha)?;
    add_stack(&mut meta, 1, "A", StackState::InWorkspace);
    let graph =
        but_testsupport::graph_from_head(&repo, &meta, project_meta, &mut db, Options::limited())?;
    let mut workspace = graph.into_workspace()?;

    integrate_and_materialize(
        &mut workspace,
        &mut meta,
        &repo,
        &mut db,
        vec![BottomUpdate {
            kind: BottomUpdateKind::Rebase,
            selector: RelativeTo::Commit(repo.rev_parse_single("A")?.detach()),
        }],
    )?;

    assert_eq!(
        repo.head_name()?.as_ref().map(|name| name.as_bstr()),
        Some("refs/heads/main".into()),
        "the last stack being integrated should leave the workspace for the local target"
    );
    assert_eq!(
        repo.head_id()?,
        repo.rev_parse_single("origin/main")?,
        "the local target should have moved to the target tip"
    );
    assert!(
        repo.try_find_reference(but_core::WORKSPACE_REF_NAME)?
            .is_none(),
        "the empty managed workspace reference should be gone"
    );

    Ok(())
}

#[test]
fn fully_integrated_two_stacks_checkout_local_target_at_merge_target() -> Result<()> {
    let (_tmp, repo, mut meta, _description, mut db) = named_writable_scenario_with_description(
        "fully-integrated-two-stacks-merge-target-advanced",
    )?;
    let target_sha = repo.rev_parse_single("main~3")?.detach();
    let target_tip = repo.rev_parse_single("origin/main")?.detach();
    let local_target_ref: gix::refs::FullName = "refs/heads/main".try_into()?;

    let project_meta = target_project_meta("refs/heads/main", target_sha)?;
    add_stack(&mut meta, 1, "A", StackState::InWorkspace);
    add_stack(&mut meta, 2, "B", StackState::InWorkspace);
    let graph = but_testsupport::graph_from_head(
        &repo,
        &meta,
        project_meta.clone(),
        &mut db,
        Options::limited(),
    )?;
    let mut workspace = graph.into_workspace()?;

    let mut db = but_testsupport::in_memory_db();
    let out = integrate_upstream_with_hints(
        &mut workspace,
        &mut meta,
        project_meta,
        &repo,
        &mut db,
        vec![
            BottomUpdate {
                kind: BottomUpdateKind::Rebase,
                selector: RelativeTo::Commit(repo.rev_parse_single("A")?.detach()),
            },
            BottomUpdate {
                kind: BottomUpdateKind::Rebase,
                selector: RelativeTo::Commit(repo.rev_parse_single("B")?.detach()),
            },
        ],
        &[],
        SignCommit::IfSignCommitsEnabled,
        true,
    )?;
    out.rebase.materialize(Default::default())?;

    assert_eq!(
        repo.find_reference(local_target_ref.as_ref())?.id(),
        target_tip,
        "the local target should point at the exact merge target tip"
    );
    assert_eq!(
        repo.head_name()?,
        Some(local_target_ref),
        "HEAD should be attached to the local target"
    );

    Ok(())
}

#[test]
fn review_hint_fully_integrates_direct_checkout_branch() -> Result<()> {
    let (_tmp, repo, mut meta, _description, mut db) =
        named_writable_scenario_with_description("integrated-bottom-branch-no-workspace")?;
    let target_sha = repo.rev_parse_single("main")?.detach();
    let review_head = repo.rev_parse_single("A")?.detach();

    let project_meta = target_project_meta("refs/heads/main", target_sha)?;
    let graph =
        but_testsupport::graph_from_head(&repo, &meta, project_meta, &mut db, Options::limited())?;
    let mut workspace = graph.into_workspace()?;
    let project_meta = workspace.graph.project_meta.clone();
    let out = integrate_upstream_with_hints(
        &mut workspace,
        &mut meta,
        project_meta,
        &repo,
        &mut db,
        vec![BottomUpdate {
            kind: BottomUpdateKind::Rebase,
            selector: RelativeTo::Commit(repo.rev_parse_single("B")?.detach()),
        }],
        &[ReviewIntegrationHint {
            head_commit_at_merge: review_head,
            source_branch: "A".into(),
        }],
        SignCommit::IfSignCommitsEnabled,
        true,
    )?;
    out.rebase.materialize(Default::default())?;

    assert!(
        repo.try_find_reference("A")?.is_none(),
        "fully review-integrated direct checkout branch should be replaced",
    );
    assert_eq!(
        repo.head_id()?,
        repo.rev_parse_single("origin/main")?,
        "replacement checkout should land at the advanced target tip",
    );

    Ok(())
}

#[test]
fn review_hint_integrates_squashed_two_commit_stack_in_managed_workspace() -> Result<()> {
    let (_tmp, repo, mut meta, _description, mut db) = named_writable_scenario_with_description(
        "review-hint-squash-integrated-two-commit-stack-with-sibling",
    )?;
    let target_sha = repo.rev_parse_single("main")?.detach();
    let review_head = repo.rev_parse_single("A")?.detach();

    let project_meta = target_project_meta("refs/heads/main", target_sha)?;
    add_stack(&mut meta, 1, "A", StackState::InWorkspace);
    add_stack(&mut meta, 2, "B", StackState::InWorkspace);
    let graph =
        but_testsupport::graph_from_head(&repo, &meta, project_meta, &mut db, Options::limited())?;

    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
*   b96a78e (HEAD -> gitbutler/workspace) GitButler Workspace Commit
|\  
| * ad1d22b (A) add A2
| * fe98e29 add A1
* | b38b04b (B) add B1
|/  
| * 56057f2 (origin/main) squash A
|/  
* 3183e43 (main) M1

"#]]
        .raw()
    );

    let mut workspace = graph.into_workspace()?;
    // The header describes local main; incoming history still comes from its upstream.
    assert_eq!(
        workspace
            .graph
            .project_meta
            .remote_target_ref(&repo)?
            .map(|name| name.to_string()),
        Some("refs/remotes/origin/main".to_owned()),
        "the fixture must configure the target upstream"
    );
    assert_eq!(
        workspace.incoming_target_commit_ids(&repo)?,
        Vec::from([repo.rev_parse_single("origin/main")?.detach()]),
        "incoming upstream commits must remain visible independently of the local target count"
    );
    snapbox::assert_data_eq!(
        graph_workspace(&workspace).to_string(),
        snapbox::str![[r#"
📕🏘️:gitbutler/workspace[🌳] <> ✓refs/heads/main on 3183e43
├── ≡📙:A on 3183e43 {1}
│   └── 📙:A
│       ├── ·ad1d22b (🏘️)
│       └── ·fe98e29 (🏘️)
└── ≡📙:B on 3183e43 {2}
    └── 📙:B
        └── ·b38b04b (🏘️)

"#]]
    );

    let project_meta = workspace.graph.project_meta.clone();
    let out = integrate_upstream_with_hints(
        &mut workspace,
        &mut meta,
        project_meta.clone(),
        &repo,
        &mut db,
        vec![BottomUpdate {
            kind: BottomUpdateKind::Rebase,
            selector: RelativeTo::Commit(repo.rev_parse_single("A^")?.detach()),
        }],
        &[ReviewIntegrationHint {
            head_commit_at_merge: review_head,
            source_branch: "A".into(),
        }],
        SignCommit::IfSignCommitsEnabled,
        true,
    )?;
    out.rebase.materialize(Default::default())?;

    let graph =
        but_testsupport::graph_from_head(&repo, &meta, project_meta, &mut db, Options::limited())?;
    let workspace = graph.into_workspace()?;
    assert_eq!(
        workspace.incoming_target_commit_ids(&repo)?,
        Vec::from([repo.rev_parse_single("origin/main")?.detach()]),
        "the upstream commit must remain incoming after the operation"
    );
    snapbox::assert_data_eq!(
        graph_workspace(&workspace).to_string(),
        snapbox::str![[r#"
⌂:B[🌳] <> ✓refs/heads/main on 3183e43
└── ≡:B[🌳] on 3183e43 {1}
    └── :B[🌳]
        └── ·b38b04b

"#]]
    );
    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
* b38b04b (HEAD -> B) add B1
| * 56057f2 (origin/main) squash A
|/  
* 3183e43 (main) M1

"#]]
    );

    assert!(
        repo.try_find_reference("A")?.is_none(),
        "squash-integrated stack should leave the workspace when its review head is hinted",
    );
    assert!(
        repo.try_find_reference("B")?.is_some(),
        "sibling stack should remain because it was not covered by the review hint",
    );
    assert_eq!(
        repo.head_name()?,
        Some(gix::refs::FullName::try_from("refs/heads/B")?),
        "the workspace is left for the remaining sibling stack",
    );

    Ok(())
}

#[test]
fn review_hint_integrates_squashed_two_commit_direct_checkout_branch() -> Result<()> {
    let (_tmp, repo, mut meta, _description, mut db) =
        named_writable_scenario_with_description("review-hint-squash-integrated-direct-checkout")?;
    let target_sha = repo.rev_parse_single("main")?.detach();
    let review_head = repo.rev_parse_single("A")?.detach();

    let project_meta = target_project_meta("refs/heads/main", target_sha)?;
    let graph =
        but_testsupport::graph_from_head(&repo, &meta, project_meta, &mut db, Options::limited())?;
    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
* ad1d22b (HEAD -> A) add A2
* fe98e29 add A1
| * 56057f2 (origin/main) squash A
|/  
* 3183e43 (main) M1

"#]]
    );

    let mut workspace = graph.into_workspace()?;
    // The header describes local main; incoming history still comes from its upstream.
    assert_eq!(
        workspace
            .graph
            .project_meta
            .remote_target_ref(&repo)?
            .map(|name| name.to_string()),
        Some("refs/remotes/origin/main".to_owned()),
        "the fixture must configure the target upstream"
    );
    assert_eq!(
        workspace.incoming_target_commit_ids(&repo)?,
        Vec::from([repo.rev_parse_single("origin/main")?.detach()]),
        "incoming upstream commits must remain visible independently of the local target count"
    );
    snapbox::assert_data_eq!(
        graph_workspace(&workspace).to_string(),
        snapbox::str![[r#"
⌂:A[🌳] <> ✓refs/heads/main on 3183e43
└── ≡:A[🌳] on 3183e43 {1}
    └── :A[🌳]
        ├── ·ad1d22b
        └── ·fe98e29

"#]]
    );

    let project_meta = workspace.graph.project_meta.clone();
    let out = integrate_upstream_with_hints(
        &mut workspace,
        &mut meta,
        project_meta.clone(),
        &repo,
        &mut db,
        vec![BottomUpdate {
            kind: BottomUpdateKind::Rebase,
            selector: RelativeTo::Commit(repo.rev_parse_single("A^")?.detach()),
        }],
        &[ReviewIntegrationHint {
            head_commit_at_merge: review_head,
            source_branch: "A".into(),
        }],
        SignCommit::IfSignCommitsEnabled,
        true,
    )?;
    out.rebase.materialize(Default::default())?;
    let graph =
        but_testsupport::graph_from_head(&repo, &meta, project_meta, &mut db, Options::limited())?;
    let workspace = graph.into_workspace()?;
    snapbox::assert_data_eq!(
        graph_workspace(&workspace).to_string(),
        snapbox::str![[r#"
⌂:main[🌳] <> ✓refs/heads/main⇣1 on 3183e43
└── ≡:main[🌳] <> origin/main on 3183e43 {1}
    └── :main[🌳] <> origin/main
        └── ❄️56057f2 (✓)

"#]]
    );
    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
* 56057f2 (HEAD -> main, origin/main) squash A
* 3183e43 M1

"#]]
    );

    assert!(
        repo.try_find_reference("A")?.is_none(),
        "squash-integrated direct checkout branch should be replaced",
    );
    assert_eq!(
        repo.head_id()?,
        repo.rev_parse_single("origin/main")?,
        "replacement checkout should land at the squashed target tip",
    );

    Ok(())
}

#[test]
fn review_hint_integrates_squashed_prefix_and_keeps_extra_commit_in_managed_workspace() -> Result<()>
{
    let (_tmp, repo, mut meta, _description, mut db) = named_writable_scenario_with_description(
        "review-hint-squash-integrated-prefix-with-extra-commit-workspace",
    )?;
    let target_sha = repo.rev_parse_single("main")?.detach();
    let review_head = repo.rev_parse_single("A^")?.detach();

    let project_meta = target_project_meta("refs/heads/main", target_sha)?;
    add_stack(&mut meta, 1, "A", StackState::InWorkspace);
    let graph =
        but_testsupport::graph_from_head(&repo, &meta, project_meta, &mut db, Options::limited())?;

    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
* 9cf59eb (HEAD -> gitbutler/workspace) GitButler Workspace Commit
* f015e95 (A) add A3
* ad1d22b add A2
* fe98e29 add A1
| * e2f5892 (origin/main) squash A1 and A2
|/  
* 3183e43 (main) M1

"#]]
    );

    let mut workspace = graph.into_workspace()?;
    // The header describes local main; incoming history still comes from its upstream.
    assert_eq!(
        workspace
            .graph
            .project_meta
            .remote_target_ref(&repo)?
            .map(|name| name.to_string()),
        Some("refs/remotes/origin/main".to_owned()),
        "the fixture must configure the target upstream"
    );
    assert_eq!(
        workspace.incoming_target_commit_ids(&repo)?,
        Vec::from([repo.rev_parse_single("origin/main")?.detach()]),
        "incoming upstream commits must remain visible independently of the local target count"
    );
    snapbox::assert_data_eq!(
        graph_workspace(&workspace).to_string(),
        snapbox::str![[r#"
📕🏘️:gitbutler/workspace[🌳] <> ✓refs/heads/main on 3183e43
└── ≡📙:A on 3183e43 {1}
    └── 📙:A
        ├── ·f015e95 (🏘️)
        ├── ·ad1d22b (🏘️)
        └── ·fe98e29 (🏘️)

"#]]
    );

    let project_meta = integrate_with_hints_and_materialize(
        &mut workspace,
        &mut meta,
        &repo,
        &mut db,
        vec![BottomUpdate {
            kind: BottomUpdateKind::Rebase,
            selector: RelativeTo::Commit(repo.rev_parse_single("A^^")?.detach()),
        }],
        &[ReviewIntegrationHint {
            head_commit_at_merge: review_head,
            source_branch: "A".into(),
        }],
    )?;

    let graph =
        but_testsupport::graph_from_head(&repo, &meta, project_meta, &mut db, Options::limited())?;
    let workspace = graph.into_workspace()?;
    snapbox::assert_data_eq!(
        graph_workspace(&workspace).to_string(),
        snapbox::str![[r#"
⌂:A[🌳] <> ✓refs/heads/main on e2f5892
└── ≡:A[🌳] on e2f5892 {1}
    └── :A[🌳]
        └── ·92f1780

"#]]
    );
    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
* 92f1780 (HEAD -> A) add A3
* e2f5892 (origin/main) squash A1 and A2
* 3183e43 (main) M1

"#]]
    );

    Ok(())
}

#[test]
fn review_hint_integrates_squashed_prefix_and_keeps_extra_commit_in_direct_checkout() -> Result<()>
{
    let (_tmp, repo, mut meta, _description, mut db) = named_writable_scenario_with_description(
        "review-hint-squash-integrated-prefix-with-extra-commit-direct-checkout",
    )?;
    let target_sha = repo.rev_parse_single("main")?.detach();
    let review_head = repo.rev_parse_single("A^")?.detach();

    let project_meta = target_project_meta("refs/heads/main", target_sha)?;
    let graph =
        but_testsupport::graph_from_head(&repo, &meta, project_meta, &mut db, Options::limited())?;

    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
* f015e95 (HEAD -> A) add A3
* ad1d22b add A2
* fe98e29 add A1
| * e2f5892 (origin/main) squash A1 and A2
|/  
* 3183e43 (main) M1

"#]]
    );

    let mut workspace = graph.into_workspace()?;
    // The header describes local main; incoming history still comes from its upstream.
    assert_eq!(
        workspace
            .graph
            .project_meta
            .remote_target_ref(&repo)?
            .map(|name| name.to_string()),
        Some("refs/remotes/origin/main".to_owned()),
        "the fixture must configure the target upstream"
    );
    assert_eq!(
        workspace.incoming_target_commit_ids(&repo)?,
        Vec::from([repo.rev_parse_single("origin/main")?.detach()]),
        "incoming upstream commits must remain visible independently of the local target count"
    );
    snapbox::assert_data_eq!(
        graph_workspace(&workspace).to_string(),
        snapbox::str![[r#"
⌂:A[🌳] <> ✓refs/heads/main on 3183e43
└── ≡:A[🌳] on 3183e43 {1}
    └── :A[🌳]
        ├── ·f015e95
        ├── ·ad1d22b
        └── ·fe98e29

"#]]
    );

    let current_project_meta = workspace.graph.project_meta.clone();
    let but_workspace::IntegrateUpstreamOutcome {
        rebase,
        project_meta: updated_project_meta,
        ..
    } = integrate_upstream_with_hints(
        &mut workspace,
        &mut meta,
        current_project_meta,
        &repo,
        &mut db,
        vec![BottomUpdate {
            kind: BottomUpdateKind::Rebase,
            selector: RelativeTo::Commit(repo.rev_parse_single("A^^")?.detach()),
        }],
        &[ReviewIntegrationHint {
            head_commit_at_merge: review_head,
            source_branch: "A".into(),
        }],
        SignCommit::IfSignCommitsEnabled,
        true,
    )?;
    rebase.materialize(Default::default())?;

    let graph = but_testsupport::graph_from_head(
        &repo,
        &meta,
        updated_project_meta,
        &mut db,
        Options::limited(),
    )?;
    let workspace = graph.into_workspace()?;
    snapbox::assert_data_eq!(
        graph_workspace(&workspace).to_string(),
        snapbox::str![[r#"
⌂:A[🌳] <> ✓refs/heads/main on e2f5892
└── ≡:A[🌳] on e2f5892 {1}
    └── :A[🌳]
        └── ·92f1780

"#]]
    );
    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
* 92f1780 (HEAD -> A) add A3
* e2f5892 (origin/main) squash A1 and A2
* 3183e43 (main) M1

"#]]
    );

    Ok(())
}

#[test]
fn review_hint_integrates_prefix_but_keeps_extra_local_commit() -> Result<()> {
    let (_tmp, repo, mut meta, _description, mut db) =
        named_writable_scenario_with_description("integrated-bottom-branch-no-workspace")?;
    let target_sha = repo.rev_parse_single("main")?.detach();
    let review_head = repo.rev_parse_single("A")?.detach();

    let project_meta = target_project_meta("refs/heads/main", target_sha)?;
    std::fs::write(
        repo.workdir()
            .context("fixture repos should be writable")?
            .join("file.txt"),
        "post-review local change\n",
    )?;
    git(&repo).args(["add", "file.txt"]).run();
    git(&repo)
        .args(["commit", "-m", "post-review local commit"])
        .run();

    let graph =
        but_testsupport::graph_from_head(&repo, &meta, project_meta, &mut db, Options::limited())?;
    let mut workspace = graph.into_workspace()?;
    let project_meta = workspace.graph.project_meta.clone();
    let out = integrate_upstream_with_hints(
        &mut workspace,
        &mut meta,
        project_meta,
        &repo,
        &mut db,
        vec![BottomUpdate {
            kind: BottomUpdateKind::Rebase,
            selector: RelativeTo::Commit(repo.rev_parse_single("B")?.detach()),
        }],
        &[ReviewIntegrationHint {
            head_commit_at_merge: review_head,
            source_branch: "A".into(),
        }],
        SignCommit::IfSignCommitsEnabled,
        true,
    )?;
    out.rebase.materialize(Default::default())?;

    assert!(
        repo.try_find_reference("A")?.is_some(),
        "branch should remain because a local commit still sits above the merged review head",
    );
    assert_eq!(
        repo.rev_parse_single("A^")?,
        repo.rev_parse_single("origin/main")?,
        "remaining local tip should be rebased onto the advanced target",
    );
    assert_eq!(
        repo.find_commit(repo.rev_parse_single("A")?)?
            .message_raw()?
            .to_str()?
            .trim_end(),
        "post-review local commit",
    );

    Ok(())
}

fn integrate_and_materialize<M: RefMetadata>(
    workspace: &mut but_graph::Workspace,
    meta: &mut M,
    repo: &gix::Repository,
    db: &mut but_db::DbHandle,
    updates: Vec<BottomUpdate>,
) -> Result<ProjectMeta> {
    let current_project_meta = workspace.graph.project_meta.clone();
    let but_workspace::IntegrateUpstreamOutcome {
        rebase,
        project_meta,
        ..
    } = integrate_upstream(workspace, meta, current_project_meta, repo, db, updates)?;
    rebase
        .materialize(Default::default())?
        .refresh_workspace(repo)?;

    Ok(project_meta)
}

fn empty_managed_workspace_metadata(meta: &impl RefMetadata) -> Result<InMemoryRefMetadata> {
    let ref_name = gix::refs::FullName::try_from(but_core::WORKSPACE_REF_NAME)?;
    let workspace = (*meta.workspace(ref_name.as_ref())?).clone();
    Ok(InMemoryRefMetadata {
        workspaces: vec![(ref_name, workspace)],
        ..Default::default()
    })
}

fn integrate_with_hints_and_materialize<M: RefMetadata>(
    workspace: &mut but_graph::Workspace,
    meta: &mut M,
    repo: &gix::Repository,
    db: &mut but_db::DbHandle,
    updates: Vec<BottomUpdate>,
    review_hints: &[ReviewIntegrationHint],
) -> Result<ProjectMeta> {
    let current_project_meta = workspace.graph.project_meta.clone();
    let but_workspace::IntegrateUpstreamOutcome {
        rebase,
        project_meta,
    } = integrate_upstream_with_hints(
        workspace,
        meta,
        current_project_meta,
        repo,
        db,
        updates,
        review_hints,
        SignCommit::IfSignCommitsEnabled,
        true,
    )?;
    rebase
        .materialize(Default::default())?
        .refresh_workspace(repo)?;

    Ok(project_meta)
}

fn workspace_first_parent(repo: &gix::Repository) -> Result<gix::ObjectId> {
    Ok(repo.rev_parse_single("gitbutler/workspace^")?.detach())
}

fn workspace_parent_ids(repo: &gix::Repository) -> Result<Vec<gix::ObjectId>> {
    let workspace_commit = repo.find_commit(repo.rev_parse_single("gitbutler/workspace")?)?;
    Ok(workspace_commit
        .parent_ids()
        .map(|id| id.detach())
        .collect())
}

fn force_prefixless_canned_branch_name(repo: &mut gix::Repository) -> Result<()> {
    let mut config = repo.config_snapshot_mut();
    config.raw_values_mut("author.name")?.delete_all();
    config.raw_values_mut("author.email")?.delete_all();
    Ok(())
}

fn remove_managed_workspace_ref(repo: &gix::Repository) -> Result<()> {
    if let Some(reference) = repo.try_find_reference(but_core::WORKSPACE_REF_NAME)? {
        reference.delete()?;
    }
    Ok(())
}

fn repo_with_local_target_branches() -> Result<(gix::Repository, tempfile::TempDir)> {
    Ok(crate::utils::writable_scenario("local-target-tracking"))
}

fn configure_tracking(tmp: &tempfile::TempDir, branch: &str) {
    git_at_dir(tmp.path())
        .args(["config", &format!("branch.{branch}.remote"), "origin"])
        .run();
    git_at_dir(tmp.path())
        .args([
            "config",
            &format!("branch.{branch}.merge"),
            "refs/heads/main",
        ])
        .run();
}

#[test]
fn fast_forwards_local_target_branch() -> Result<()> {
    let (_repo, tmp) = repo_with_local_target_branches()?;
    configure_tracking(&tmp, "feature");
    git_at_dir(tmp.path())
        .args(["update-ref", "refs/remotes/origin/main", "refs/heads/main"])
        .run();
    let repo = open_repo(tmp.path())?;
    let target_ref: gix::refs::FullName = "refs/remotes/origin/main".try_into()?;
    let target_id = repo.find_reference(&target_ref)?.id().detach();

    fast_forward_local_tracking_branch(&repo, target_ref.as_ref(), target_id, None)?;

    assert_eq!(
        repo.find_reference("refs/heads/feature")?.id().detach(),
        target_id,
        "the local tracking branch should fast-forward to the target"
    );
    Ok(())
}

#[test]
fn leaves_diverged_local_target_branch_unchanged() -> Result<()> {
    let (_repo, tmp) = repo_with_local_target_branches()?;
    git_at_dir(tmp.path())
        .args(["update-ref", "refs/remotes/origin/main", "refs/heads/main"])
        .run();
    git_at_dir(tmp.path()).args(["checkout", "feature"]).run();
    std::fs::write(tmp.path().join("feature.txt"), "feature\n")?;
    git_at_dir(tmp.path()).args(["add", "feature.txt"]).run();
    git_at_dir(tmp.path())
        .args(["commit", "-m", "feature"])
        .run();
    configure_tracking(&tmp, "feature");
    let repo = open_repo(tmp.path())?;
    let target_ref: gix::refs::FullName = "refs/remotes/origin/main".try_into()?;
    let target_id = repo.find_reference(&target_ref)?.id().detach();
    let local_id = repo.find_reference("refs/heads/feature")?.id().detach();

    fast_forward_local_tracking_branch(&repo, target_ref.as_ref(), target_id, None)?;

    assert_eq!(
        repo.find_reference("refs/heads/feature")?.id().detach(),
        local_id,
        "a diverged local target branch must stay unchanged"
    );
    Ok(())
}

#[test]
fn fast_forwards_explicit_local_target() -> Result<()> {
    let (repo, _tmp) = repo_with_local_target_branches()?;
    let local_target: gix::refs::FullName = "refs/heads/feature".try_into()?;
    let newer_id = repo.find_reference("refs/heads/main")?.id().detach();

    fast_forward_local_tracking_branch(&repo, local_target.as_ref(), newer_id, None)?;

    assert_eq!(
        repo.find_reference(&local_target)?.id().detach(),
        newer_id,
        "an explicit local target must fast-forward without reverse upstream lookup"
    );
    Ok(())
}

#[test]
fn prefers_same_named_local_target_branch() -> Result<()> {
    let (_repo, tmp) = repo_with_local_target_branches()?;
    configure_tracking(&tmp, "feature");
    configure_tracking(&tmp, "main");
    git_at_dir(tmp.path())
        .args(["update-ref", "refs/remotes/origin/main", "refs/heads/main"])
        .run();
    git_at_dir(tmp.path()).args(["checkout", "feature"]).run();
    git_at_dir(tmp.path())
        .args(["update-ref", "refs/heads/main", "refs/heads/feature"])
        .run();
    let repo = open_repo(tmp.path())?;
    let target_ref: gix::refs::FullName = "refs/remotes/origin/main".try_into()?;
    let target_id = repo.find_reference(&target_ref)?.id().detach();
    let feature_id = repo.find_reference("refs/heads/feature")?.id().detach();

    fast_forward_local_tracking_branch(&repo, target_ref.as_ref(), target_id, None)?;

    assert_eq!(
        repo.find_reference("refs/heads/main")?.id().detach(),
        target_id,
        "the same-named main branch should fast-forward to the target"
    );
    assert_eq!(
        repo.find_reference("refs/heads/feature")?.id().detach(),
        feature_id,
        "the same-named main branch should be preferred over another tracker"
    );
    Ok(())
}

#[test]
fn leaves_checked_out_local_target_branch_unchanged() -> Result<()> {
    let (_repo, tmp) = repo_with_local_target_branches()?;
    configure_tracking(&tmp, "main");
    git_at_dir(tmp.path())
        .args(["update-ref", "refs/remotes/origin/main", "refs/heads/main"])
        .run();
    git_at_dir(tmp.path()).args(["checkout", "feature"]).run();
    git_at_dir(tmp.path())
        .args(["update-ref", "refs/heads/main", "refs/heads/feature"])
        .run();
    let linked = tempfile::tempdir()?;
    let linked_path = linked.path().join("main");
    git_at_dir(tmp.path())
        .args([
            "worktree",
            "add",
            linked_path.to_str().expect("utf-8 path"),
            "main",
        ])
        .run();
    let repo = open_repo(tmp.path())?;
    let target_ref: gix::refs::FullName = "refs/remotes/origin/main".try_into()?;
    let target_id = repo.find_reference(&target_ref)?.id().detach();
    let local_id = repo.find_reference("refs/heads/main")?.id().detach();

    fast_forward_local_tracking_branch(&repo, target_ref.as_ref(), target_id, None)?;

    assert_eq!(
        repo.find_reference("refs/heads/main")?.id().detach(),
        local_id,
        "a checked-out target branch must stay aligned with its worktree"
    );
    Ok(())
}

fn worktree_workspace() -> Result<(
    tempfile::TempDir,
    gix::Repository,
    but_meta::VirtualBranchesMetadata,
    but_db::DbHandle,
)> {
    // Linked worktrees record absolute paths, so the fixture is executed rather than copied.
    let (repo, tmp) = crate::utils::writable_scenario_slow("worktree-workspace");
    let mut meta = but_meta::VirtualBranchesMetadata::from_path(repo.path())?;
    crate::ref_info::with_workspace_commit::utils::add_workspace(&mut meta);
    add_stack(&mut meta, 1, "A", StackState::InWorkspace);
    add_stack(&mut meta, 2, "B", StackState::InWorkspace);
    let mut db = but_testsupport::in_memory_db();
    db.worktree_meta_mut().mark_adopted()?;
    Ok((tmp, repo, meta, db))
}

#[test]
fn worktree_heads_are_collected_as_stack_heads() -> Result<()> {
    let (_tmp, repo, mut meta, mut db) = worktree_workspace()?;

    let old_target = repo.rev_parse_single("main~1")?.detach();
    let project_meta = target_project_meta("refs/heads/main", old_target)?;
    let graph = but_testsupport::graph_from_head(
        &repo,
        &meta,
        project_meta.clone(),
        &mut db,
        Options {
            worktrees: true,
            ..Options::limited()
        },
    )?;

    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
* 3c0fa35 (disjoint) D1
*   bae1d9b (HEAD -> gitbutler/workspace) GitButler Workspace Commit
|\  
| * 19f4fc0 (A) A2
* | 5881e28 (B) B1
| | * d175c00 (top) TOP1
| | * b743926 (mid) MID2
| | * 0bc05bf MID1
| |/  
| | * 53aafe9 (wt-below) U1
| | | * 4fcfc93 (wt-outside) O1
| |_|/  
|/| |   
| | | * 198b592 (wt-pushed) P2
| | | * 88c9775 (origin/wt-pushed) P1
| |_|/  
|/| |   
| | | * fc6f8f5 (wt-stacked) S1
| | | * 6a13321 (wt-inside) W1
| | |/  
| |/|   
| * | 0a62dfe A1
|/ /  
* / cad9051 (origin/main, main) M1
|/  
* d4d66e2 M0

"#]]
        .raw()
    );

    let mut workspace = graph.into_workspace()?;
    let but_workspace::IntegrateUpstreamOutcome { rebase, .. } = integrate_upstream(
        &mut workspace,
        &mut meta,
        project_meta,
        &repo,
        &mut db,
        vec![BottomUpdate {
            kind: BottomUpdateKind::Rebase,
            selector: RelativeTo::Commit(repo.rev_parse_single("wt-below")?.detach()),
        }],
    )?;
    rebase.materialize(Default::default())?;

    // `wt-below` forked from the old target and is only reachable from its worktree's HEAD.
    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
* 3c0fa35 (disjoint) D1
*   8935535 (HEAD -> gitbutler/workspace) GitButler Workspace Commit
|\  
| * 5881e28 (B) B1
* | 19f4fc0 (A) A2
| | * d175c00 (top) TOP1
| | * b743926 (mid) MID2
| | * 0bc05bf MID1
| |/  
|/|   
| | * 684d673 (wt-below) U1
| |/  
| | * 4fcfc93 (wt-outside) O1
| |/  
| | * 198b592 (wt-pushed) P2
| | * 88c9775 (origin/wt-pushed) P1
| |/  
| | * fc6f8f5 (wt-stacked) S1
| | * 6a13321 (wt-inside) W1
| |/  
|/|   
* | 0a62dfe A1
|/  
* cad9051 (origin/main, main) M1
* d4d66e2 M0

"#]]
        .raw()
    );
    assert_eq!(
        repo.rev_parse_single("wt-below~1")?,
        repo.rev_parse_single("origin/main")?,
        "a worktree head is a stack head, so its bottom can be rebased onto the target"
    );
    Ok(())
}

#[test]
fn integrated_worktree_branches_are_replaced_with_new_ones() -> Result<()> {
    let (_tmp, repo, mut meta, mut db) = worktree_workspace()?;
    git(&repo)
        .args([
            "update-ref",
            "refs/remotes/origin/main",
            "refs/heads/wt-stacked",
        ])
        .run();
    let project_meta =
        target_project_meta("refs/heads/main", repo.rev_parse_single("main")?.detach())?;
    let graph = but_testsupport::graph_from_head(
        &repo,
        &meta,
        project_meta.clone(),
        &mut db,
        Options {
            worktrees: true,
            ..Options::limited()
        },
    )?;
    let mut workspace = graph.into_workspace()?;
    let but_workspace::IntegrateUpstreamOutcome { rebase, .. } = integrate_upstream(
        &mut workspace,
        &mut meta,
        project_meta,
        &repo,
        &mut db,
        vec![BottomUpdate {
            kind: BottomUpdateKind::Rebase,
            selector: RelativeTo::Commit(repo.rev_parse_single("A~1")?.detach()),
        }],
    )?;
    rebase.materialize(Default::default())?;

    let worktree_head = |name: &str| -> Result<Option<gix::refs::FullName>> {
        Ok(open_repo(&repo.workdir().expect("non-bare").join(name))?.head_name()?)
    };
    let inside = worktree_head("wt-inside")?.expect("still on a branch");
    let stacked = worktree_head("wt-stacked")?.expect("still on a branch");
    assert_ne!(inside, stacked, "each worktree gets a branch of its own");
    for head in [inside, stacked] {
        assert_eq!(
            repo.find_reference(&head)?.id(),
            repo.rev_parse_single("origin/main")?,
            "the replacement branch starts at the target tip"
        );
    }
    // `mid` forked from the integrated `A1`, so its worktree keeps its branch on the new target.
    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
* 3c0fa35 (disjoint) D1
*   be1f016 (HEAD -> gitbutler/workspace) GitButler Workspace Commit
|\  
| * 5881e28 (B) B1
* | d4becef (A) A2
| | * d74dbcc (top) TOP1
| | * ccb6c1d (mid) MID2
| | * 2c3c6a1 MID1
| |/  
|/|   
* | fc6f8f5 (origin/main, amo-branch-2, amo-branch-1) S1
* | 6a13321 W1
* | 0a62dfe A1
|/  
| * 53aafe9 (wt-below) U1
| | * 4fcfc93 (wt-outside) O1
| |/  
|/|   
| | * 198b592 (wt-pushed) P2
| | * 88c9775 (origin/wt-pushed) P1
| |/  
|/|   
* | cad9051 (main) M1
|/  
* d4d66e2 M0

"#]]
        .raw()
    );
    Ok(())
}

#[test]
fn lanes_left_out_of_an_update_are_behind_the_target() -> Result<()> {
    let (_tmp, repo, mut meta, mut db) = worktree_workspace()?;
    let upstream = git(&repo)
        .args(["commit-tree", "main^{tree}", "-p", "main", "-m", "M2"])
        .output()?;
    git(&repo)
        .args([
            "update-ref",
            "refs/remotes/origin/main",
            String::from_utf8(upstream.stdout)?.trim(),
        ])
        .run();
    let workspace = |target: &str,
                     meta: &but_meta::VirtualBranchesMetadata,
                     db: &mut but_db::DbHandle|
     -> Result<but_graph::Workspace> {
        but_testsupport::graph_from_head(
            &repo,
            meta,
            target_project_meta("refs/heads/main", repo.rev_parse_single(target)?.detach())?,
            db,
            Options {
                worktrees: true,
                ..Options::limited()
            },
        )?
        .into_workspace()
    };
    let target_state = |workspace: &but_graph::Workspace| -> Result<(bool, bool)> {
        let info = but_workspace::graph_to_ref_info(workspace, &repo, Default::default())?;
        Ok((
            info.target_upstream
                .expect("configured upstream")
                .cutoff_matches_tip,
            info.has_lanes_behind_target,
        ))
    };
    let update = |workspace: &mut but_graph::Workspace,
                  meta: &mut but_meta::VirtualBranchesMetadata,
                  db: &mut but_db::DbHandle,
                  bottoms: &[&str]|
     -> Result<()> {
        let project_meta = workspace.graph.project_meta.clone();
        let updates = bottoms
            .iter()
            .map(|bottom| {
                Ok(BottomUpdate {
                    kind: BottomUpdateKind::Rebase,
                    selector: RelativeTo::Commit(repo.rev_parse_single(*bottom)?.detach()),
                })
            })
            .collect::<Result<_>>()?;
        integrate_upstream(workspace, meta, project_meta, &repo, db, updates)?
            .rebase
            .materialize(Default::default())?;
        Ok(())
    };

    let mut ws = workspace("main", &meta, &mut db)?;
    assert_eq!(
        target_state(&ws)?,
        (false, true),
        "the stored target trails its ref, and `wt-below` forked from beneath what is stored"
    );

    update(&mut ws, &mut meta, &mut db, &["wt-below"])?;
    // The API fast-forwards the local target branch after an update.
    git(&repo)
        .args(["branch", "-f", "main", "origin/main"])
        .run();
    let mut ws = workspace("origin/main", &meta, &mut db)?;
    assert_eq!(
        target_state(&ws)?,
        (true, true),
        "the update advanced the stored target past every lane it left out"
    );

    update(
        &mut ws,
        &mut meta,
        &mut db,
        &["A~1", "B", "wt-outside", "wt-pushed~1"],
    )?;
    let ws = workspace("origin/main", &meta, &mut db)?;
    assert_eq!(
        target_state(&ws)?,
        (true, false),
        "every lane has caught up with the stored target"
    );
    Ok(())
}

#[test]
fn integrated_worktree_leaves_the_direct_checkout_on_its_branch() -> Result<()> {
    let (_tmp, repo, mut meta, mut db) = worktree_workspace()?;
    git(&repo).args(["checkout", "B"]).run();
    remove_managed_workspace_ref(&repo)?;
    git(&repo)
        .args([
            "update-ref",
            "refs/remotes/origin/main",
            "refs/heads/wt-outside",
        ])
        .run();
    let project_meta =
        target_project_meta("refs/heads/main", repo.rev_parse_single("main")?.detach())?;
    let graph = but_testsupport::graph_from_head(
        &repo,
        &meta,
        project_meta.clone(),
        &mut db,
        Options {
            worktrees: true,
            ..Options::limited()
        },
    )?;
    let mut workspace = graph.into_workspace()?;
    let but_workspace::IntegrateUpstreamOutcome { rebase, .. } = integrate_upstream(
        &mut workspace,
        &mut meta,
        project_meta,
        &repo,
        &mut db,
        ["B", "wt-outside"]
            .into_iter()
            .map(|bottom| {
                Ok(BottomUpdate {
                    kind: BottomUpdateKind::Rebase,
                    selector: RelativeTo::Commit(repo.rev_parse_single(bottom)?.detach()),
                })
            })
            .collect::<Result<_>>()?,
    )?;
    rebase.materialize(Default::default())?;

    assert_eq!(
        repo.head_name()?.map(|name| name.shorten().to_string()),
        Some("B".into()),
        "the checkout keeps its branch, as its work has not landed"
    );
    assert_eq!(
        repo.rev_parse_single("B~1")?,
        repo.rev_parse_single("origin/main")?,
        "the checked-out branch is rebased onto the target tip"
    );
    assert_eq!(
        open_repo(&repo.workdir().expect("non-bare").join("wt-outside"))?.head_id()?,
        repo.rev_parse_single("origin/main")?,
        "the worktree's replacement branch starts at the target tip"
    );
    Ok(())
}

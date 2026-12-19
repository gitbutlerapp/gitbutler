use anyhow::Result;
use but_rebase::graph_rebase::{Editor, GraphEditorOptions, testing::Testing as _};
use but_testsupport::{CommandExt as _, StackState, git, graph_tree, visualize_commit_graph_all};
use gix::prelude::ObjectIdExt as _;
use snapbox::IntoData;

use crate::{
    graph_rebase::add_stack_with_segments,
    utils::{fixture, fixture_writable, standard_options, target_meta},
};

#[test]
fn four_commits() -> Result<()> {
    let (repo, mut meta, mut db) = fixture("four-commits")?;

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
    let editor = Editor::create(&mut ws, &mut *meta, &repo, &mut db)?;

    snapbox::assert_data_eq!(
        editor.steps_ascii(),
        snapbox::str![[r#"
◎  refs/heads/main
●  120e3a9 c
●  a96434e b
●  d591dfe a
●  35b8235 base
"#]]
    );

    Ok(())
}

#[test]
fn merge_in_the_middle() -> Result<()> {
    let (repo, mut meta, mut db) = fixture("merge-in-the-middle")?;

    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
* e8ee978 (HEAD -> with-inner-merge) on top of inner merge
*   2fc288c Merge branch 'B' into with-inner-merge
|\  
| * 984fd1c (B) C: new file with 10 lines
* | add59d2 (A) A: 10 lines on top
|/  
* 8f0d338 (tag: base, main) base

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
    let editor = Editor::create(&mut ws, &mut *meta, &repo, &mut db)?;

    snapbox::assert_data_eq!(
        editor.steps_ascii(),
        snapbox::str![[r#"
◎  refs/heads/with-inner-merge
●  e8ee978 on top of inner merge
●    2fc288c Merge branch 'B' into with-inner-merge
├─╮
◎ │  refs/heads/A
● │  add59d2 A: 10 lines on top
│ ◎  refs/heads/B
│ ●  984fd1c C: new file with 10 lines
├─╯
◎  refs/heads/main
◎  refs/tags/base (immutable)
●  8f0d338 base
"#]]
    );

    Ok(())
}

#[test]
fn three_branches_merged() -> Result<()> {
    let (repo, mut meta, mut db) = fixture("three-branches-merged")?;

    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
*-.   1348870 (HEAD -> main) Merge branches 'A', 'B' and 'C'
|\ \  
| | * 930563a (C) C: add another 10 lines to new file
| | * 68a2fc3 C: add 10 lines to new file
| | * 984fd1c C: new file with 10 lines
| * | a748762 (B) B: another 10 lines at the bottom
| * | 62e05ba B: 10 lines at the bottom
| |/  
* / add59d2 (A) A: 10 lines on top
|/  
* 8f0d338 (tag: base) base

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
    let editor = Editor::create(&mut ws, &mut *meta, &repo, &mut db)?;

    snapbox::assert_data_eq!(
        editor.steps_ascii(),
        snapbox::str![[r#"
◎  refs/heads/main
●      1348870 Merge branches 'A', 'B' and 'C'
├─┬─╮
◎ │ │  refs/heads/A
● │ │  add59d2 A: 10 lines on top
│ ◎ │  refs/heads/B
│ ● │  a748762 B: another 10 lines at the bottom
│ ● │  62e05ba B: 10 lines at the bottom
├─╯ │
│   ◎  refs/heads/C
│   ●  930563a C: add another 10 lines to new file
│   ●  68a2fc3 C: add 10 lines to new file
│   ●  984fd1c C: new file with 10 lines
├───╯
◎  refs/tags/base (immutable)
●  8f0d338 base
"#]]
    );

    Ok(())
}

#[test]
fn many_references() -> Result<()> {
    let (repo, mut meta, mut db) = fixture("many-references")?;

    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
* 120e3a9 (HEAD -> main) c
* a96434e b
* d591dfe (Z, Y, X) a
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

    snapbox::assert_data_eq!(
        graph_tree(&graph).to_string(),
        snapbox::str![[r#"

└── 👉►[0]:main[🌳]
    ├── ·120e3a9 (⌂)
    ├── ·a96434e (⌂)
    ├── ·d591dfe (⌂) ►X, ►Y, ►Z
    └── 🏁·35b8235 (⌂)

"#]]
    );

    let mut ws = graph.into_workspace()?;
    let editor = Editor::create(&mut ws, &mut *meta, &repo, &mut db)?;

    snapbox::assert_data_eq!(
        editor.steps_ascii(),
        snapbox::str![[r#"
◎  refs/heads/main
●  120e3a9 c
●  a96434e b
◎  refs/heads/X
◎  refs/heads/Y
◎  refs/heads/Z
●  d591dfe a
●  35b8235 base
"#]]
    );

    Ok(())
}

#[test]
fn first_parent_leg_long() -> Result<()> {
    let (repo, mut meta, mut db) = fixture("first-parent-leg-long")?;

    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
* 6ac5745 (HEAD -> with-inner-merge) on top of inner merge
*   d20f547 Merge branch 'B' into with-inner-merge
|\  
| * 984fd1c (B) C: new file with 10 lines
* | 198d2e4 (A) A: 10 more more lines on top
* | 7325853 A: 10 more lines on top
* | add59d2 A: 10 lines on top
|/  
* 8f0d338 (tag: base, main) base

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

    snapbox::assert_data_eq!(
        graph_tree(&graph).to_string(),
        snapbox::str![[r#"

└── 👉►[0]:with-inner-merge[🌳]
    └── ·6ac5745 (⌂)
        └── ►[1]:anon:
            └── ·d20f547 (⌂)
                ├── ►[2]:A
                │   ├── ·198d2e4 (⌂)
                │   ├── ·7325853 (⌂)
                │   └── ·add59d2 (⌂)
                │       └── ►[3]:main
                │           └── 🏁·8f0d338 (⌂) ►tags/base
                └── ►[2]:B
                    └── ·984fd1c (⌂)
                        └── → segment main

"#]]
    );

    let mut ws = graph.into_workspace()?;
    let editor = Editor::create(&mut ws, &mut *meta, &repo, &mut db)?;

    snapbox::assert_data_eq!(
        editor.steps_ascii(),
        snapbox::str![[r#"
◎  refs/heads/with-inner-merge
●  6ac5745 on top of inner merge
●    d20f547 Merge branch 'B' into with-inner-merge
├─╮
◎ │  refs/heads/A
● │  198d2e4 A: 10 more more lines on top
● │  7325853 A: 10 more lines on top
● │  add59d2 A: 10 lines on top
│ ◎  refs/heads/B
│ ●  984fd1c C: new file with 10 lines
├─╯
◎  refs/heads/main
◎  refs/tags/base (immutable)
●  8f0d338 base
"#]]
    );

    Ok(())
}

#[test]
fn second_parent_leg_long() -> Result<()> {
    let (repo, mut meta, mut db) = fixture("second-parent-leg-long")?;

    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
* a6775ea (HEAD -> with-inner-merge) on top of inner merge
*   b85214b Merge branch 'B' into with-inner-merge
|\  
| * f87f875 (B) C: 10 more more lines on top
| * cb181a0 C: 10 more lines on top
| * 984fd1c C: new file with 10 lines
* | add59d2 (A) A: 10 lines on top
|/  
* 8f0d338 (tag: base, main) base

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

    snapbox::assert_data_eq!(
        graph_tree(&graph).to_string(),
        snapbox::str![[r#"

└── 👉►[0]:with-inner-merge[🌳]
    └── ·a6775ea (⌂)
        └── ►[1]:anon:
            └── ·b85214b (⌂)
                ├── ►[2]:A
                │   └── ·add59d2 (⌂)
                │       └── ►[3]:main
                │           └── 🏁·8f0d338 (⌂) ►tags/base
                └── ►[2]:B
                    ├── ·f87f875 (⌂)
                    ├── ·cb181a0 (⌂)
                    └── ·984fd1c (⌂)
                        └── → segment main

"#]]
    );

    let mut ws = graph.into_workspace()?;
    let editor = Editor::create(&mut ws, &mut *meta, &repo, &mut db)?;

    snapbox::assert_data_eq!(
        editor.steps_ascii(),
        snapbox::str![[r#"
◎  refs/heads/with-inner-merge
●  a6775ea on top of inner merge
●    b85214b Merge branch 'B' into with-inner-merge
├─╮
◎ │  refs/heads/A
● │  add59d2 A: 10 lines on top
│ ◎  refs/heads/B
│ ●  f87f875 C: 10 more more lines on top
│ ●  cb181a0 C: 10 more lines on top
│ ●  984fd1c C: new file with 10 lines
├─╯
◎  refs/heads/main
◎  refs/tags/base (immutable)
●  8f0d338 base
"#]]
    );

    Ok(())
}

#[test]
fn workspace_with_empty_stack() -> Result<()> {
    let (repo, _tmpdir, mut meta, mut db) = fixture_writable("workspace-with-empty-stack")?;

    add_stack_with_segments(&mut meta, 1, "stack-1", StackState::InWorkspace, &[]);
    add_stack_with_segments(&mut meta, 2, "stack-2", StackState::InWorkspace, &[]);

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
        target_meta(&repo),
        &mut db,
        standard_options(),
    )?
    .validated()?;

    snapbox::assert_data_eq!(
        graph_tree(&graph).to_string(),
        snapbox::str![[r#"

├── 👉📕►►►[0]:gitbutler/workspace[🌳]
│   └── ·74bcc92 (⌂|🏘)
│       ├── 📙►[1]:stack-1
│       │   ├── ·2169646 (⌂|🏘)
│       │   └── ·46ef828 (⌂|🏘)
│       │       └── ►[2]:anon:
│       │           ├── ·f555940 (⌂|🏘|✓)
│       │           ├── ·d664be0 (⌂|🏘|✓)
│       │           └── 🏁·fafd9d0 (⌂|🏘|✓)
│       └── 📙►[1]:stack-2
│           └── → segment ·f555940
└── ►[0]:origin/main
    └── ►[1]:main <> origin/main
        └── ·a0f2ac5 (⌂|✓)
            └── → segment ·f555940

"#]]
    );

    let mut ws = graph.into_workspace()?;
    let editor = Editor::create(&mut ws, &mut *meta, &repo, &mut db)?;

    snapbox::assert_data_eq!(
        editor.steps_ascii(),
        snapbox::str![[r#"
◎  refs/heads/gitbutler/workspace
●    74bcc92 GitButler Workspace Commit
├─╮
◎ │  refs/heads/stack-1
● │  2169646 Commit D
● │  46ef828 Commit C
│ ◎  refs/heads/stack-2
├─╯
│ ◎  refs/remotes/origin/main (immutable)
│ ◎  refs/heads/main (immutable)
│ ●  a0f2ac5 Commit X
├─╯
●  f555940 Commit A
●  d664be0 Commit B
●  fafd9d0 init
"#]]
    );

    Ok(())
}

#[test]
fn workspace_with_three_empty_stacks() -> Result<()> {
    let (repo, _tmpdir, mut meta, mut db) = fixture_writable("workspace-with-three-empty-stacks")?;

    add_stack_with_segments(&mut meta, 1, "stack-1", StackState::InWorkspace, &[]);
    add_stack_with_segments(&mut meta, 2, "stack-2", StackState::InWorkspace, &[]);
    add_stack_with_segments(&mut meta, 3, "stack-3", StackState::InWorkspace, &[]);

    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
* a26ae77 (HEAD -> gitbutler/workspace) GitButler Workspace Commit
| * 1cf9cf4 (origin/main, main) Commit X
|/  
* fafd9d0 (stack-3, stack-2, stack-1) init

"#]]
    );

    let graph = but_testsupport::graph_from_head(
        &repo,
        &*meta,
        target_meta(&repo),
        &mut db,
        standard_options(),
    )?
    .validated()?;

    snapbox::assert_data_eq!(
        graph_tree(&graph).to_string(),
        snapbox::str![[r#"

├── 👉📕►►►[0]:gitbutler/workspace[🌳]
│   └── ·a26ae77 (⌂|🏘)
│       ├── 📙►[1]:stack-1
│       │   └── ►[2]:anon:
│       │       └── 🏁·fafd9d0 (⌂|🏘|✓)
│       ├── 📙►[1]:stack-2
│       │   └── → segment ·fafd9d0
│       └── 📙►[1]:stack-3
│           └── → segment ·fafd9d0
└── ►[0]:origin/main
    └── ►[1]:main <> origin/main
        └── ·1cf9cf4 (⌂|✓)
            └── → segment ·fafd9d0

"#]]
    );

    let mut ws = graph.into_workspace()?;
    let editor = Editor::create(&mut ws, &mut *meta, &repo, &mut db)?;

    snapbox::assert_data_eq!(
        editor.steps_ascii(),
        snapbox::str![[r#"
◎  refs/heads/gitbutler/workspace
●      a26ae77 GitButler Workspace Commit
├─┬─╮
◎ │ │  refs/heads/stack-1
│ ◎ │  refs/heads/stack-2
├─╯ │
│   ◎  refs/heads/stack-3
├───╯
│ ◎  refs/remotes/origin/main (immutable)
│ ◎  refs/heads/main (immutable)
│ ●  1cf9cf4 Commit X
├─╯
●  fafd9d0 init
"#]]
    );

    Ok(())
}

#[test]
fn commit_with_two_parents() -> Result<()> {
    let (repo, _tmpdir, mut meta, mut db) = fixture_writable("single-commit")?;

    let base = repo.rev_parse_single("HEAD")?;
    let base = base.object()?.into_commit();
    repo.commit("HEAD", "a", base.tree_id()?, vec![base.id(), base.id()])?;

    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
* d70d863 (HEAD -> main) a
|\
* 35b8235 base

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

    snapbox::assert_data_eq!(
        graph_tree(&graph).to_string(),
        snapbox::str![[r#"

└── 👉►[0]:main[🌳]
    └── ·d70d863 (⌂)
        ├── ►[1]:anon:
        │   └── 🏁·35b8235 (⌂)
        └── → segment ·35b8235

"#]]
    );

    let mut ws = graph.into_workspace()?;
    let editor = Editor::create(&mut ws, &mut *meta, &repo, &mut db)?;

    snapbox::assert_data_eq!(
        editor.steps_ascii(),
        snapbox::str![[r#"
◎  refs/heads/main
●  d70d863 a
●  35b8235 base
"#]]
    );

    Ok(())
}

#[test]
fn includes_extra_refs_in_editor_creation() -> Result<()> {
    let (repo, _tmpdir, mut meta, mut db) = fixture_writable("workspace-with-empty-stack")?;
    add_stack_with_segments(&mut meta, 1, "stack-1", StackState::InWorkspace, &[]);
    add_stack_with_segments(&mut meta, 2, "stack-2", StackState::InWorkspace, &[]);

    let main_ref = gix::refs::FullName::try_from("refs/heads/main")?;

    {
        let graph = but_testsupport::graph_from_head(
            &repo,
            &*meta,
            target_meta(&repo),
            &mut db,
            standard_options(),
        )?
        .validated()?;
        let mut ws = graph.into_workspace()?;
        let editor = Editor::create(&mut ws, &mut *meta, &repo, &mut db)?;

        snapbox::assert_data_eq!(
            editor.steps_ascii(),
            snapbox::str![[r#"
◎  refs/heads/gitbutler/workspace
●    74bcc92 GitButler Workspace Commit
├─╮
◎ │  refs/heads/stack-1
● │  2169646 Commit D
● │  46ef828 Commit C
│ ◎  refs/heads/stack-2
├─╯
│ ◎  refs/remotes/origin/main (immutable)
│ ◎  refs/heads/main (immutable)
│ ●  a0f2ac5 Commit X
├─╯
●  f555940 Commit A
●  d664be0 Commit B
●  fafd9d0 init
"#]]
        );
    }

    {
        let graph = but_testsupport::graph_from_head(
            &repo,
            &*meta,
            target_meta(&repo),
            &mut db,
            standard_options(),
        )?
        .validated()?;
        let mut ws = graph.into_workspace()?;
        let editor = Editor::create_with_opts(
            &mut ws,
            &mut *meta,
            &repo,
            &mut db,
            &GraphEditorOptions {
                extra_mutable_refs: vec![main_ref],
                ..<_>::default()
            },
        )?;

        snapbox::assert_data_eq!(
            editor.steps_ascii(),
            snapbox::str![[r#"
◎  refs/heads/gitbutler/workspace
●    74bcc92 GitButler Workspace Commit
├─╮
◎ │  refs/heads/stack-1
● │  2169646 Commit D
● │  46ef828 Commit C
│ ◎  refs/heads/stack-2
├─╯
│ ◎  refs/remotes/origin/main (immutable)
│ ◎  refs/heads/main
│ ●  a0f2ac5 Commit X
├─╯
●  f555940 Commit A
●  d664be0 Commit B
●  fafd9d0 init
"#]]
        );
    }

    Ok(())
}

/// The second parent of a merge is its second parent even if it leads to a branch whose commit is
/// in another segment, as happens once a worktree has commits on top of that branch.
#[test]
fn merged_branch_that_a_worktree_builds_on_stays_the_second_parent() -> Result<()> {
    let (repo, tmpdir, mut meta, mut db) = fixture_writable("merge-in-the-middle")?;
    let worktree = tmpdir.path().join("wt");
    git(&repo)
        .args(["worktree", "add", "-b", "on-top-of-B"])
        .arg(&worktree)
        .arg("B")
        .run();
    git(&gix::open(&worktree)?)
        .args(["commit", "--allow-empty", "-m", "worktree commit"])
        .run();
    db.worktree_meta_mut().mark_adopted()?;

    let graph = but_testsupport::graph_from_head(
        &repo,
        &*meta,
        Default::default(),
        &mut db,
        but_graph::init::Options {
            worktrees: true,
            ..standard_options()
        },
    )?
    .validated()?;
    let mut ws = graph.into_workspace()?;
    let mut editor = Editor::create(&mut ws, &mut *meta, &repo, &mut db)?;

    let merge = editor.select_commit(repo.rev_parse_single("with-inner-merge~1")?.detach())?;
    let first = editor.select_reference("refs/heads/A".try_into()?)?;
    let second = editor.select_reference("refs/heads/B".try_into()?)?;
    assert_eq!(editor.remove_edges(merge, first)?, [0]);
    assert_eq!(editor.remove_edges(merge, second)?, [1]);

    Ok(())
}

/// When the first parent of a merge has an earlier committer timestamp
/// than the second parent, the but-graph traversal queue sort processes
/// the second parent first. This causes edges to be created in an order
/// that doesn't match parent_ids, which the editor must correct.
#[test]
fn merge_first_parent_older_than_second() -> Result<()> {
    let (repo, mut meta, mut db) = fixture("merge-first-parent-older")?;

    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
* 738ea18 (HEAD -> first-parent) commit on top of merge
*   408ca26 merge second-parent into first-parent
|\  
| * 75369b0 (second-parent) new commit 3 on second-parent
| * 553bbf7 new commit 2 on second-parent
| * 72614bb new commit 1 on second-parent
* | 2854fa2 old commit on first-parent
|/  
* 793a434 (tag: base, main) base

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

    snapbox::assert_data_eq!(
        graph_tree(&graph).to_string(),
        snapbox::str![[r#"

└── 👉►[0]:first-parent[🌳]
    └── ·738ea18 (⌂)
        └── ►[1]:anon:
            └── ·408ca26 (⌂)
                ├── ►[2]:anon:
                │   └── ·2854fa2 (⌂)
                │       └── ►[3]:main
                │           └── 🏁·793a434 (⌂) ►tags/base
                └── ►[2]:second-parent
                    ├── ·75369b0 (⌂)
                    ├── ·553bbf7 (⌂)
                    └── ·72614bb (⌂)
                        └── → segment main

"#]]
    );

    let mut ws = graph.into_workspace()?;
    let editor = Editor::create(&mut ws, &mut *meta, &repo, &mut db)?;

    snapbox::assert_data_eq!(
        editor.steps_ascii(),
        snapbox::str![[r#"
◎  refs/heads/first-parent
●  738ea18 commit on top of merge
●    408ca26 merge second-parent into first-parent
├─╮
● │  2854fa2 old commit on first-parent
│ ◎  refs/heads/second-parent
│ ●  75369b0 new commit 3 on second-parent
│ ●  553bbf7 new commit 2 on second-parent
│ ●  72614bb new commit 1 on second-parent
├─╯
◎  refs/heads/main
◎  refs/tags/base (immutable)
●  793a434 base
"#]]
    );

    Ok(())
}

#[test]
fn immutable_entrypoints_propogate_until_mutable_entrypoints() -> Result<()> {
    let (repo, mut meta, mut db) = fixture("extra-refs-to-include")?;

    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
* be4ae80 (main, explicit-const) d
* 120e3a9 (implicit-const) c
* a96434e (explicit-mut) b
| * d9fa122 (explicit-const-2) g
| * 85bccf0 (implicit-const-2) f
| * c8dd361 (HEAD, implicit-mut) e
|/  
* d591dfe (foo) a
* 35b8235 base

"#]]
    );

    let options = but_graph::init::Options {
        extra_refs: vec![
            "refs/heads/explicit-const".try_into()?,
            "refs/heads/explicit-const-2".try_into()?,
        ],
        ..standard_options()
    };
    let extra_heads = options
        .extra_refs
        .iter()
        .map(|ref_name| Ok(repo.rev_parse_single(ref_name.as_bstr())?.detach()))
        .collect::<Result<Vec<_>>>()?;
    let mut graph = but_graph::nosegment::workspace(
        &repo,
        &*meta,
        but_graph::init::Overlay::default(),
        Default::default(),
        Some("refs/heads/implicit-mut".try_into()?),
        Some(repo.rev_parse_single("refs/heads/implicit-mut")?.detach()),
        extra_heads,
        Vec::new(),
        options.collect_tags,
        options.commits_limit_hint,
    )?
    .graph
    .validated()?;
    // The editor walks the extra refs again.
    graph.options = options;

    snapbox::assert_data_eq!(
        graph_tree(&graph).to_string(),
        snapbox::str![[r#"

├── ►[0]:explicit-const
│   └── ·be4ae80 (⌂) ►main
│       └── ►[1]:implicit-const
│           └── ·120e3a9 (⌂)
│               └── ►[2]:explicit-mut
│                   └── ·a96434e (⌂)
│                       └── ►[3]:foo
│                           ├── ·d591dfe (⌂)
│                           └── 🏁·35b8235 (⌂)
└── ►[0]:explicit-const-2
    └── ·d9fa122 (⌂)
        └── ►[1]:implicit-const-2
            └── ·85bccf0 (⌂)
                └── 👉►[2]:implicit-mut
                    └── ·c8dd361 (⌂)
                        └── → segment foo

"#]]
    );

    let mut ws = graph.into_workspace()?;
    let opts = GraphEditorOptions {
        extra_mutable_refs: vec!["refs/heads/explicit-mut".try_into()?],
        ..Default::default()
    };
    let editor = Editor::create_with_opts(&mut ws, &mut *meta, &repo, &mut db, &opts)?;

    snapbox::assert_data_eq!(
        editor.steps_ascii(),
        snapbox::str![[r#"
◎  refs/heads/explicit-const (immutable)
◎  refs/heads/main (immutable)
●  be4ae80 d
◎  refs/heads/implicit-const (immutable)
●  120e3a9 c
◎  refs/heads/explicit-mut
●  a96434e b
│ ◎  refs/heads/explicit-const-2 (immutable)
│ ●  d9fa122 g
│ ◎  refs/heads/implicit-const-2 (immutable)
│ ●  85bccf0 f
│ ◎  refs/heads/implicit-mut
│ ●  c8dd361 e
├─╯
◎  refs/heads/foo
●  d591dfe a
●  35b8235 base
"#]]
    );

    Ok(())
}

#[test]
fn extra_refs_keep_their_new_names_in_the_overlayed_graph() -> Result<()> {
    let (repo, mut meta, mut db) = fixture("extra-refs-to-include")?;
    let extra_ref: gix::refs::FullName = "refs/heads/explicit-const-2".try_into()?;
    let extra_ref_commit = repo.rev_parse_single(extra_ref.as_bstr())?.detach();
    let options = but_graph::init::Options {
        extra_refs: vec![extra_ref.clone()],
        ..standard_options()
    };
    let mut graph = but_graph::nosegment::workspace(
        &repo,
        &*meta,
        but_graph::init::Overlay::default(),
        Default::default(),
        Some("refs/heads/implicit-mut".try_into()?),
        Some(repo.rev_parse_single("refs/heads/implicit-mut")?.detach()),
        [extra_ref_commit],
        Vec::new(),
        options.collect_tags,
        options.commits_limit_hint,
    )?
    .graph
    .validated()?;
    // The rebase walks the extra ref again, under the name it has then.
    graph.options = options;
    let mut ws = graph.into_workspace()?;
    let mut editor = Editor::create_with_opts(
        &mut ws,
        &mut *meta,
        &repo,
        &mut db,
        &GraphEditorOptions {
            extra_mutable_refs: vec![extra_ref.clone()],
            ..Default::default()
        },
    )?;

    let renamed: gix::refs::FullName = "refs/heads/renamed".try_into()?;
    editor.replace_reference(
        editor.select_reference(extra_ref.as_ref())?,
        renamed.clone(),
    )?;
    let overlayed = editor.rebase()?.overlayed_graph()?;

    assert!(
        overlayed
            .segment_and_commit_by_ref_name(extra_ref.as_ref())
            .is_none(),
        "the old name is gone"
    );
    let (_, commit) = overlayed
        .segment_and_commit_by_ref_name(renamed.as_ref())
        .expect("HEAD doesn't reach it, so only the extra ref under its new name brings it in");
    assert_eq!(commit.id, extra_ref_commit, "the rename didn't move it");
    Ok(())
}

#[test]
fn a_padding_commit_is_left_out() -> Result<()> {
    let (repo, _tmpdir, mut meta, mut db) = fixture_writable("four-commits-one-file")?;
    let (_c, padding) = pad_conflicted_main(&repo, &mut *meta, &mut db)?;

    // main points at the padding commit on the conflicted c.
    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
* 45942da (HEAD -> main) GitButler Padding Commit
* 04d1892 (c) [conflict] c
* 5e0ba46 (b, a) a
* 6155f21 (base) base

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
    let editor = Editor::create(&mut ws, &mut *meta, &repo, &mut db)?;

    // main sits directly on the conflicted c, as the padding commit has no step.
    snapbox::assert_data_eq!(
        editor.steps_ascii(),
        snapbox::str![[r#"
◎  refs/heads/main
◎  refs/heads/c
●  04d1892 [conflict] c
◎  refs/heads/a
◎  refs/heads/b
●  5e0ba46 a
◎  refs/heads/base
●  6155f21 base
"#]]
    );
    assert!(
        editor.select_commit(padding).is_err(),
        "a padding commit can't be selected as it isn't part of the editor"
    );

    Ok(())
}

#[test]
fn a_commit_on_a_padding_commit_is_rebased_onto_the_conflicted_commit() -> Result<()> {
    let (repo, _tmpdir, mut meta, mut db) = fixture_writable("four-commits-one-file")?;
    let (_c, padding) = pad_conflicted_main(&repo, &mut *meta, &mut db)?;
    let mut d = but_core::Commit::from_id(padding.attach(&repo))?;
    d.parents = [padding].into();
    d.message = "d\n".into();
    let d = repo.write_object(d.inner)?.detach();
    repo.reference(
        "refs/heads/main",
        d,
        gix::refs::transaction::PreviousValue::Any,
        "commit d on padding",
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
    let editor = Editor::create(&mut ws, &mut *meta, &repo, &mut db)?;

    // d sits directly on the conflicted c, as the padding commit has no step.
    snapbox::assert_data_eq!(
        editor.steps_ascii(),
        snapbox::str![[r#"
◎  refs/heads/main
●  28cf0e5 d
◎  refs/heads/c
●  04d1892 [conflict] c
◎  refs/heads/a
◎  refs/heads/b
●  5e0ba46 a
◎  refs/heads/base
●  6155f21 base
"#]]
    );

    editor.rebase()?.materialize_without_checkout()?;

    // d was rewritten onto c, dropping the padding commit for good.
    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
* de74ff3 (HEAD -> main) d
* 04d1892 (c) [conflict] c
* 5e0ba46 (b, a) a
* 6155f21 (base) base

"#]]
    );

    Ok(())
}

#[test]
fn detached_checkouts_on_a_padding_commit_check_out_the_conflicted_commit() -> Result<()> {
    let (repo, tmpdir, mut meta, mut db) = fixture_writable("four-commits-one-file")?;
    let (c, padding) = pad_conflicted_main(&repo, &mut *meta, &mut db)?;
    repo.reference(
        "refs/heads/main",
        c,
        gix::refs::transaction::PreviousValue::Any,
        "unpad main",
    )?;
    repo.reference(
        "HEAD",
        padding,
        gix::refs::transaction::PreviousValue::Any,
        "detach at padding",
    )?;
    git(&repo)
        .args(["worktree", "add", "--detach"])
        .arg(tmpdir.path().join("wt-detached"))
        .arg(padding.to_string())
        .run();
    db.worktree_meta_mut().mark_adopted()?;

    let graph = but_testsupport::graph_from_head(
        &repo,
        &*meta,
        Default::default(),
        &mut db,
        but_graph::init::Options {
            worktrees: true,
            ..standard_options()
        },
    )?
    .validated()?;
    let mut ws = graph.into_workspace()?;
    let editor = Editor::create(&mut ws, &mut *meta, &repo, &mut db)?;

    // The padding commit both checkouts sit on has no step of its own.
    snapbox::assert_data_eq!(
        editor.steps_ascii(),
        snapbox::str![[r#"
◎  refs/heads/c
◎  refs/heads/main
●  04d1892 [conflict] c
◎  refs/heads/a
◎  refs/heads/b
●  5e0ba46 a
◎  refs/heads/base
●  6155f21 base
"#]]
    );
    assert_eq!(
        editor.head(),
        Some(editor.select_commit(c)?),
        "HEAD checks out the conflicted commit the padding commit sits on"
    );
    assert_eq!(
        editor.worktree_head("wt-detached".into()),
        Some(editor.select_commit(c)?),
        "the worktree checks out the conflicted commit the padding commit sits on"
    );

    Ok(())
}

fn pad_conflicted_main(
    repo: &gix::Repository,
    meta: &mut impl but_core::RefMetadata,
    db: &mut but_db::DbHandle,
) -> Result<(gix::ObjectId, gix::ObjectId)> {
    let graph =
        but_testsupport::graph_from_head(repo, &*meta, Default::default(), db, standard_options())?
            .validated()?;
    let mut ws = graph.into_workspace()?;
    let mut editor = Editor::create(&mut ws, meta, repo, db)?;
    let b = editor.select_commit(repo.rev_parse_single("b")?.detach())?;
    editor.replace_with_none(b)?;
    editor.rebase()?.materialize_without_checkout()?;

    Ok((
        repo.rev_parse_single("main~1")?.detach(),
        repo.rev_parse_single("main")?.detach(),
    ))
}

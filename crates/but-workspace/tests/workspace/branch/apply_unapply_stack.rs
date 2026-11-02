use std::borrow::Cow;

use bstr::ByteSlice;
use but_core::{WORKSPACE_REF_NAME, ref_metadata::StackKind};
use but_rebase::graph_rebase::Editor;
use but_testsupport::{
    CommandExt as _, git, gix_testtools::tempfile::TempDir, graph_workspace_determinisitcally,
    visualize_commit_graph_all,
};
use but_workspace::branch::{apply, apply::OutcomeStatus, unapply};

use crate::{
    ref_info::with_workspace_commit::utils::{
        StackState, add_stack_with_segments, graph, named_writable_scenario,
    },
    utils::r,
};

#[derive(Default)]
struct Options {
    // Also include an unapplied branch "C".
    unapplied_branch: bool,
    // Also include an unapplied branch "conflicting", which conflicts with "A".
    unapplied_conflicting_branch: bool,
}

/// `A` and `B` are applied.
fn two_stacks(
    Options {
        unapplied_branch,
        unapplied_conflicting_branch,
    }: Options,
) -> anyhow::Result<(TempDir, gix::Repository, but_db::DbHandle)> {
    let (tmp, repo, mut db) = named_writable_scenario("ws-two-stacks-with-unapplied-branches")?;
    add_stack_with_segments(&mut db, 0, "A", StackState::InWorkspace, &[]);
    add_stack_with_segments(&mut db, 1, "B", StackState::InWorkspace, &[]);
    if !unapplied_branch {
        git(&repo).args(["branch", "-D", "C"]).run();
    }
    if !unapplied_conflicting_branch {
        git(&repo).args(["branch", "-D", "conflicting"]).run();
    }
    Ok((tmp, repo, db))
}

fn workspace(
    repo: &gix::Repository,
    db: &mut but_db::DbHandle,
) -> anyhow::Result<but_graph::Workspace> {
    graph(repo, db)?.into_workspace()
}

fn apply_stack(
    branch: &gix::refs::FullNameRef,
    mut ws: but_graph::Workspace,
    repo: &gix::Repository,
    db: &mut but_db::DbHandle,
) -> anyhow::Result<apply::Outcome> {
    let editor = Editor::create(&mut ws, repo, db)?;
    let apply::ApplyStackOutcome {
        rebase,
        status,
        applied_branches,
        tracking,
    } = but_workspace::branch::apply_stack(editor, branch, None)?;
    rebase
        .materialize(Default::default())?
        .refresh_workspace(repo)?;
    if let Some(tracking) = tracking {
        tracking.write(repo)?;
    }
    Ok(apply::Outcome {
        workspace: ws,
        status,
        applied_branches,
        conflicting_stacks: Vec::new(),
    })
}

fn unapply_stack<'ws>(
    branch: &gix::refs::FullNameRef,
    ws: &'ws but_graph::Workspace,
    repo: &gix::Repository,
    db: &mut but_db::DbHandle,
) -> anyhow::Result<unapply::Outcome<'ws>> {
    let mut changed = ws.clone();
    let editor = Editor::create(&mut changed, repo, db)?;
    let rebase = but_workspace::branch::unapply_stack(editor, branch, Default::default())?;
    let workspace = if rebase.references_updated()? {
        rebase
            .materialize(Default::default())?
            .refresh_workspace(repo)?;
        Cow::Owned(changed)
    } else {
        Cow::Borrowed(ws)
    };
    Ok(unapply::Outcome {
        workspace,
        checked_out: None,
    })
}

fn assert_worktree_files(repo: &gix::Repository, present: &[&str], absent: &[&str]) {
    for path in present {
        let path = repo.workdir_path(path).expect("non-bare");
        assert!(
            path.exists(),
            "{} should exist in the worktree",
            path.display()
        );
    }
    for path in absent {
        let path = repo.workdir_path(path).expect("non-bare");
        assert!(
            !path.exists(),
            "{} should not exist in the worktree",
            path.display()
        );
    }
}

/// The configuration of the local `branch`, empty if there is none.
fn branch_config(repo: &gix::Repository, branch: &str) -> anyhow::Result<String> {
    let output = but_testsupport::git(repo)
        .args(["config", "--get-regexp", &format!("^branch\\.{branch}\\.")])
        .output()?;
    Ok(output.stdout.to_str_lossy().into_owned())
}

/// The stacks the workspace metadata records as applied.
fn applied_stacks_in_metadata(db_meta: &but_db::Meta<'_>) -> anyhow::Result<Vec<String>> {
    Ok(db_meta
        .workspace()?
        .stacks(StackKind::Applied)
        .filter_map(|stack| stack.name().map(|name| name.shorten().to_string()))
        .collect())
}

#[test]
fn apply_and_unapply_compose_in_one_editor() -> anyhow::Result<()> {
    let (_tmp, repo, mut db) = two_stacks(Options {
        unapplied_branch: true,
        ..Default::default()
    })?;
    let mut ws = workspace(&repo, &mut db)?;

    let editor = Editor::create(&mut ws, &repo, &mut db)?;
    let applied = but_workspace::branch::apply_stack(editor, r("refs/heads/C"), None)?;
    let rebase = but_workspace::branch::unapply_stack(
        applied.rebase.into_editor(),
        r("refs/heads/B"),
        Default::default(),
    )?;
    rebase
        .materialize(Default::default())?
        .refresh_workspace(&repo)?;

    // C replaced B as a lane with a single rewrite of the workspace commit.
    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
* e16577c (B) add b
| *   bf4af5b (HEAD -> gitbutler/workspace) GitButler Workspace Commit
| |/  
| | * 9cbf901 (C) add c
| |/  
|/|   
| * dcc139a (A) add A2
| * a33af50 add A1
|/  
* 0dc3733 (origin/main, main) add M

"#]]
    );
    snapbox::assert_data_eq!(
        graph_workspace_determinisitcally(&ws).to_string(),
        snapbox::str![[r#"
📕🏘️:gitbutler/workspace[🌳] <> ✓refs/heads/main on 0dc3733
├── ≡📙:A on 0dc3733 {1}
│   └── 📙:A
│       ├── ·dcc139a (🏘️)
│       └── ·a33af50 (🏘️)
└── ≡📙:C on 0dc3733 {2}
    └── 📙:C
        └── ·9cbf901 (🏘️)

"#]]
    );
    assert_worktree_files(&repo, &["a", "c"], &["b"]);
    Ok(())
}

#[test]
fn apply_adds_a_branch_as_the_last_lane() -> anyhow::Result<()> {
    let (_tmp, repo, mut db) = two_stacks(Options {
        unapplied_branch: true,
        ..Default::default()
    })?;

    assert_worktree_files(&repo, &["a", "b"], &["c"]);
    let ws = workspace(&repo, &mut db)?;

    let out = apply_stack(r("refs/heads/C"), ws, &repo, &mut db)?;

    assert_eq!(
        out.status,
        OutcomeStatus::Applied,
        "C wasn't applied before"
    );
    assert_eq!(
        out.applied_branches,
        [r("refs/heads/C").to_owned()],
        "only C is newly applied"
    );
    // C becomes the last parent of the workspace commit.
    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
*-.   ad018e0 (HEAD -> gitbutler/workspace) GitButler Workspace Commit
|/ /  
| | * 9cbf901 (C) add c
| * | e16577c (B) add b
| |/  
* | dcc139a (A) add A2
* | a33af50 add A1
|/  
* 0dc3733 (origin/main, main) add M

"#]]
    );
    snapbox::assert_data_eq!(
        graph_workspace_determinisitcally(&out.workspace).to_string(),
        snapbox::str![[r#"
📕🏘️:gitbutler/workspace[🌳] <> ✓refs/heads/main on 0dc3733
├── ≡📙:A on 0dc3733 {1}
│   └── 📙:A
│       ├── ·dcc139a (🏘️)
│       └── ·a33af50 (🏘️)
├── ≡📙:B on 0dc3733 {2}
│   └── 📙:B
│       └── ·e16577c (🏘️)
└── ≡📙:C on 0dc3733 {3}
    └── 📙:C
        └── ·9cbf901 (🏘️)

"#]]
    );
    assert_worktree_files(&repo, &["a", "b", "c"], &[]);
    Ok(())
}

#[test]
fn apply_adds_a_branch_at_the_given_order() -> anyhow::Result<()> {
    let (_tmp, repo, mut db) = two_stacks(Options {
        unapplied_branch: true,
        ..Default::default()
    })?;
    let mut ws = workspace(&repo, &mut db)?;

    let editor = Editor::create(&mut ws, &repo, &mut db)?;
    let out = but_workspace::branch::apply_stack(editor, r("refs/heads/C"), 1)?;
    out.rebase
        .materialize(Default::default())?
        .refresh_workspace(&repo)?;

    assert_eq!(
        out.status,
        OutcomeStatus::Applied,
        "C wasn't applied before"
    );
    // C becomes the second parent of the workspace commit, between A and B.
    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
*-.   70c2cd7 (HEAD -> gitbutler/workspace) GitButler Workspace Commit
|/ /  
| | * e16577c (B) add b
| * | 9cbf901 (C) add c
| |/  
* | dcc139a (A) add A2
* | a33af50 add A1
|/  
* 0dc3733 (origin/main, main) add M

"#]]
    );
    assert_eq!(
        applied_stacks_in_metadata(&db.meta())?,
        ["A", "C", "B"],
        "the metadata follows the parent order"
    );
    Ok(())
}

#[test]
fn apply_of_an_applied_branch_changes_nothing() -> anyhow::Result<()> {
    let (_tmp, repo, mut db) = two_stacks(Default::default())?;
    let before = visualize_commit_graph_all(&repo)?;
    let ws = workspace(&repo, &mut db)?;

    let out = apply_stack(r("refs/heads/A"), ws, &repo, &mut db)?;

    assert_eq!(
        out.status,
        OutcomeStatus::AlreadyApplied,
        "A is a parent of the workspace commit"
    );
    assert!(out.applied_branches.is_empty(), "nothing was newly applied");
    assert_eq!(
        visualize_commit_graph_all(&repo)?,
        before,
        "the repository is unchanged"
    );
    Ok(())
}

#[test]
fn apply_of_the_target_changes_nothing() -> anyhow::Result<()> {
    let (_tmp, repo, mut db) = two_stacks(Default::default())?;
    let before = visualize_commit_graph_all(&repo)?;

    let ws = workspace(&repo, &mut db)?;
    let out = apply_stack(r("refs/heads/main"), ws, &repo, &mut db)?;
    assert_eq!(
        out.status,
        OutcomeStatus::AlreadyApplied,
        "the target is the base of the workspace, not a lane"
    );
    assert!(
        out.applied_branches.is_empty(),
        "branch isn't newly applied"
    );

    assert_eq!(
        visualize_commit_graph_all(&repo)?,
        before,
        "the repository is unchanged"
    );
    Ok(())
}

#[test]
fn apply_refuses_an_overlapping_branch() -> anyhow::Result<()> {
    let (_tmp, repo, mut db) = two_stacks(Default::default())?;
    git(&repo).args(["branch", "D", "A^"]).run();
    let before = visualize_commit_graph_all(&repo)?;
    let ws = workspace(&repo, &mut db)?;

    let err = apply_stack(r("refs/heads/D"), ws, &repo, &mut db).expect_err("D overlaps A");

    snapbox::assert_data_eq!(
        err.to_string(),
        snapbox::str!["Cannot apply 'D' as it overlaps with 'A'"]
    );
    assert!(
        err.downcast_ref::<apply::OverlapErrorContext>().is_some(),
        "callers can tell an overlap apart from other failures"
    );
    assert_eq!(
        visualize_commit_graph_all(&repo)?,
        before,
        "the repository is unchanged"
    );
    Ok(())
}

#[test]
fn restoring_a_saved_tip_already_reachable_from_a_lane_is_a_noop() -> anyhow::Result<()> {
    let (_tmp, repo, mut db) = two_stacks(Default::default())?;
    git(&repo).args(["branch", "D", "A^"]).run();
    let mut ws = workspace(&repo, &mut db)?;
    let editor = Editor::create(&mut ws, &repo, &mut db)?;
    let out = apply::apply_saved_stack(editor, r("refs/heads/D"), None)?;
    assert_eq!(
        out.status,
        OutcomeStatus::AlreadyApplied,
        "A already contains the tip of D"
    );
    assert!(!out.rebase.references_updated()?, "no extra parent for D");
    Ok(())
}

#[test]
fn restoring_a_diverged_stack_includes_its_tip_not_just_its_common_ancestor() -> anyhow::Result<()>
{
    let (_tmp, repo, mut db) = two_stacks(Default::default())?;
    git(&repo).args(["checkout", "-b", "D", "A^"]).run();
    std::fs::write(repo.workdir_path("d").expect("non-bare"), "D\n")?;
    git(&repo).args(["add", "d"]).run();
    git(&repo).args(["commit", "-m", "add D"]).run();
    let mut ws = workspace(&repo, &mut db)?;
    let editor = Editor::create(&mut ws, &repo, &mut db)?;
    let rebase = but_workspace::branch::create_reference(editor, r("refs/heads/new"), None, None)?;
    let saved_tip = r("refs/heads/A");
    assert!(
        rebase
            .overlayed_graph()?
            .into_workspace()?
            .refname_is_segment(saved_tip),
        "the preview includes the restored branch"
    );
    rebase
        .materialize(Default::default())?
        .refresh_workspace(&repo)?;
    assert!(
        ws.refname_is_segment(saved_tip),
        "the restored branch stays visible after refreshing"
    );

    // D and A share A's first commit, but each has a unique tip the workspace must include.
    for name in ["A", "B", "D"] {
        assert!(
            repo.is_ancestor(
                repo.rev_parse_single(name)?.detach(),
                repo.head_id()?.detach()
            )?,
            "missing tip of {name}"
        );
    }
    assert!(
        applied_stacks_in_metadata(&db.meta())?
            .iter()
            .any(|name| name == "A"),
        "the saved stack is still applied"
    );
    assert_worktree_files(&repo, &["a", "b", "d", "shared"], &[]);
    Ok(())
}

#[test]
fn apply_of_a_remote_tracking_branch_applies_its_local_tracking_branch() -> anyhow::Result<()> {
    let (_tmp, repo, mut db) = two_stacks(Options {
        unapplied_branch: true,
        ..Default::default()
    })?;
    git(&repo)
        .args(["update-ref", "refs/remotes/origin/C", "C"])
        .run();
    let ws = workspace(&repo, &mut db)?;

    let out = apply_stack(r("refs/remotes/origin/C"), ws, &repo, &mut db)?;

    assert_eq!(
        out.applied_branches,
        [r("refs/heads/C").to_owned()],
        "C is the local tracking branch of origin/C"
    );
    assert_eq!(
        branch_config(&repo, "C")?,
        "",
        "the existing local tracking branch is used as is"
    );
    Ok(())
}

#[test]
fn apply_of_a_remote_tracking_branch_creates_its_local_tracking_branch() -> anyhow::Result<()> {
    let (_tmp, repo, mut db) = two_stacks(Options {
        unapplied_branch: true,
        ..Default::default()
    })?;
    git(&repo)
        .args(["update-ref", "refs/remotes/origin/remote-only", "C"])
        .run();
    let ws = workspace(&repo, &mut db)?;

    let out = apply_stack(r("refs/remotes/origin/remote-only"), ws, &repo, &mut db)?;

    assert_eq!(
        out.applied_branches,
        [r("refs/heads/remote-only").to_owned()],
        "the new local tracking branch is applied"
    );
    // `remote-only` is created at the commit of `origin/remote-only` and becomes the last lane.
    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
*-.   ad018e0 (HEAD -> gitbutler/workspace) GitButler Workspace Commit
|/ /  
| | * 9cbf901 (origin/remote-only, remote-only, C) add c
| * | e16577c (B) add b
| |/  
* | dcc139a (A) add A2
* | a33af50 add A1
|/  
* 0dc3733 (origin/main, main) add M

"#]]
    );
    // It tracks `origin/remote-only`.
    snapbox::assert_data_eq!(
        branch_config(&repo, "remote-only")?,
        snapbox::str![[r#"
branch.remote-only.remote origin
branch.remote-only.merge refs/heads/remote-only

"#]]
    );
    Ok(())
}

#[test]
fn apply_of_a_conflicting_branch_returns_error_payload() -> anyhow::Result<()> {
    let (_tmp, repo, mut db) = two_stacks(Options {
        unapplied_conflicting_branch: true,
        ..Default::default()
    })?;
    let before = visualize_commit_graph_all(&repo)?;
    let ws = workspace(&repo, &mut db)?;

    let err = apply_stack(r("refs/heads/conflicting"), ws, &repo, &mut db)
        .expect_err("conflicting changes the file A changes");

    let conflict = err
        .downcast_ref::<but_rebase::merge::ConflictErrorContext>()
        .expect("the error carries the conflict");
    assert_eq!(
        conflict.paths,
        ["shared"],
        "A and conflicting both change `shared`"
    );
    assert_eq!(
        visualize_commit_graph_all(&repo)?,
        before,
        "the repository is unchanged"
    );
    Ok(())
}

#[test]
fn apply_merges_each_stack_over_what_it_shares_with_any_stack_before_it() -> anyhow::Result<()> {
    for (stacks, branch, expected, why) in [
        (
            &["adds-base", "edits-main"][..],
            "adds-main",
            "file is four",
            "`adds-main` shares `main` with `edits-main`, even if `adds-base` is older",
        ),
        (
            &["adds-base", "edits-main", "empty-at-main"],
            "adds-other",
            "file is four",
            "`empty-at-main` shares `main` with `edits-main` as well",
        ),
        (
            &["empty-at-main", "adds-base", "edits-main"],
            "adds-other",
            "file is four",
            "`edits-main` shares `main` with `empty-at-main`, even if `adds-base` is older",
        ),
        (
            &["adds-base", "reverts-main"],
            "edits-main",
            r#"conflict in ["file"]"#,
            "`reverts-main` and `edits-main` both change `main`, which an older base would hide",
        ),
        (
            &["empty-at-main", "adds-base"],
            "reverts-main",
            "file is one",
            "the change of `main` that `reverts-main` undid must not stay",
        ),
        (
            &["adds-base", "reverts-main", "empty-at-main"],
            "edits-main",
            r#"conflict in ["file"]"#,
            "`empty-at-main` doesn't hide the conflict of `reverts-main` and `edits-main`",
        ),
    ] {
        let (_tmp, repo, mut db) = named_writable_scenario("various-heads-on-mixed-bases")?;
        git(&repo)
            .args(["reset", "--hard", &format!("ws/{}", stacks.join("+"))])
            .run();
        for (idx, stack) in stacks.iter().enumerate() {
            add_stack_with_segments(&mut db, idx as u128, stack, StackState::InWorkspace, &[]);
        }
        let ws = workspace(&repo, &mut db)?;

        let branch = format!("refs/heads/{branch}");
        let outcome = match apply_stack(r(&branch), ws, &repo, &mut db) {
            Ok(_) => format!(
                "file is {}",
                repo.head_tree()?
                    .lookup_entry_by_path("file")?
                    .expect("all stacks have the file")
                    .object()?
                    .data
                    .trim()
                    .as_bstr()
            ),
            Err(err) => format!(
                "conflict in {:?}",
                err.downcast_ref::<but_rebase::merge::ConflictErrorContext>()
                    .expect("the error carries the conflict")
                    .paths
            ),
        };
        assert_eq!(outcome, expected, "{why}");
    }
    Ok(())
}

#[test]
fn apply_creates_a_missing_workspace_commit() -> anyhow::Result<()> {
    let (_tmp, repo, mut db) = two_stacks(Default::default())?;
    git(&repo).args(["reset", "--hard", "main"]).run();
    // The workspace reference is checked out, but without a workspace commit.
    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
* dcc139a (A) add A2
* a33af50 add A1
| * e16577c (B) add b
|/  
* 0dc3733 (HEAD -> gitbutler/workspace, origin/main, main) add M

"#]]
    );
    let ws = workspace(&repo, &mut db)?;

    let out = apply_stack(r("refs/heads/A"), ws, &repo, &mut db)?;

    assert_eq!(
        out.status,
        OutcomeStatus::Applied,
        "A wasn't applied before"
    );
    // The new workspace commit merges A.
    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
* e16577c (B) add b
| * 2aa02de (HEAD -> gitbutler/workspace) GitButler Workspace Commit
| * dcc139a (A) add A2
| * a33af50 add A1
|/  
* 0dc3733 (origin/main, main) add M

"#]]
    );
    snapbox::assert_data_eq!(
        graph_workspace_determinisitcally(&out.workspace).to_string(),
        snapbox::str![[r#"
📕🏘️:gitbutler/workspace[🌳] <> ✓refs/heads/main on 0dc3733
└── ≡📙:A on 0dc3733 {1}
    └── 📙:A
        ├── ·dcc139a (🏘️)
        └── ·a33af50 (🏘️)

"#]]
    );
    Ok(())
}

#[test]
fn apply_switches_into_the_workspace_from_a_branch() -> anyhow::Result<()> {
    let (_tmp, repo, mut db) = two_stacks(Options {
        unapplied_branch: true,
        ..Default::default()
    })?;
    git(&repo).args(["checkout", "C"]).run();
    let c_before = repo.rev_parse_single("C")?.detach();
    let ws = workspace(&repo, &mut db)?;

    let out = apply_stack(r("refs/heads/B"), ws, &repo, &mut db)?;

    assert_eq!(
        out.applied_branches,
        [r("refs/heads/C").to_owned(), r("refs/heads/B").to_owned()],
        "the branch HEAD was on is applied as well"
    );
    assert_eq!(
        repo.head_name()?.expect("on a branch").as_bstr(),
        WORKSPACE_REF_NAME,
        "HEAD is on the workspace reference"
    );
    assert_eq!(
        repo.rev_parse_single("C")?.detach(),
        c_before,
        "the branch HEAD was on doesn't move"
    );
    // The new workspace commit merges only C, which HEAD was on, and B.
    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
* dcc139a (A) add A2
* a33af50 add A1
| *   e62c042 (HEAD -> gitbutler/workspace) GitButler Workspace Commit
| |/  
| | * e16577c (B) add b
| |/  
|/|   
| * 9cbf901 (C) add c
|/  
* 0dc3733 (origin/main, main) add M

"#]]
    );
    snapbox::assert_data_eq!(
        graph_workspace_determinisitcally(&out.workspace).to_string(),
        snapbox::str![[r#"
📕🏘️:gitbutler/workspace[🌳] <> ✓refs/heads/main on 0dc3733
├── ≡📙:C on 0dc3733 {1}
│   └── 📙:C
│       └── ·9cbf901 (🏘️)
└── ≡📙:B on 0dc3733 {2}
    └── 📙:B
        └── ·e16577c (🏘️)

"#]]
    );
    assert_worktree_files(&repo, &["b", "c"], &["a"]);
    assert_eq!(
        applied_stacks_in_metadata(&db.meta())?,
        ["C", "B"],
        "A, which was applied before, is left out"
    );
    Ok(())
}

#[test]
fn apply_of_the_branch_head_is_on_switches_into_a_workspace_with_just_that_branch()
-> anyhow::Result<()> {
    let (_tmp, repo, mut db) = two_stacks(Options {
        unapplied_branch: true,
        ..Default::default()
    })?;
    git(&repo).args(["checkout", "C"]).run();
    let ws = workspace(&repo, &mut db)?;

    let out = apply_stack(r("refs/heads/C"), ws, &repo, &mut db)?;

    assert_eq!(
        out.status,
        OutcomeStatus::Applied,
        "C wasn't applied to the workspace before"
    );
    // The new workspace commit merges only C.
    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
* dcc139a (A) add A2
* a33af50 add A1
| * e16577c (B) add b
|/  
| * df9c157 (HEAD -> gitbutler/workspace) GitButler Workspace Commit
| * 9cbf901 (C) add c
|/  
* 0dc3733 (origin/main, main) add M

"#]]
    );
    snapbox::assert_data_eq!(
        graph_workspace_determinisitcally(&out.workspace).to_string(),
        snapbox::str![[r#"
📕🏘️:gitbutler/workspace[🌳] <> ✓refs/heads/main on 0dc3733
└── ≡📙:C on 0dc3733 {1}
    └── 📙:C
        └── ·9cbf901 (🏘️)

"#]]
    );
    Ok(())
}

#[test]
fn apply_switches_into_the_workspace_from_the_target() -> anyhow::Result<()> {
    let (_tmp, repo, mut db) = two_stacks(Options {
        unapplied_branch: true,
        ..Default::default()
    })?;
    git(&repo).args(["checkout", "main"]).run();
    let ws = workspace(&repo, &mut db)?;

    let out = apply_stack(r("refs/heads/C"), ws, &repo, &mut db)?;

    assert_eq!(
        out.applied_branches,
        [r("refs/heads/C").to_owned()],
        "the target HEAD was on does not count"
    );
    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
* dcc139a (A) add A2
* a33af50 add A1
| * e16577c (B) add b
|/  
| * e8da0dc (HEAD -> gitbutler/workspace) GitButler Workspace Commit
| * 9cbf901 (C) add c
|/  
* 0dc3733 (origin/main, main) add M

"#]]
    );
    snapbox::assert_data_eq!(
        graph_workspace_determinisitcally(&out.workspace).to_string(),
        snapbox::str![[r#"
📕🏘️:gitbutler/workspace[🌳] <> ✓refs/heads/main on 0dc3733
└── ≡📙:C on 0dc3733 {1}
    └── 📙:C
        └── ·9cbf901 (🏘️)

"#]]
    );
    Ok(())
}

#[test]
fn unapply_removes_a_lane() -> anyhow::Result<()> {
    let (_tmp, repo, mut db) = two_stacks(Default::default())?;
    let ws = workspace(&repo, &mut db)?;

    let out = unapply_stack(r("refs/heads/B"), &ws, &repo, &mut db)?;

    assert!(out.workspace_changed(), "B was applied");
    // Only A remains a parent of the workspace commit, and B keeps its commit.
    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
* e16577c (B) add b
| * 7aabe42 (HEAD -> gitbutler/workspace) GitButler Workspace Commit
| * dcc139a (A) add A2
| * a33af50 add A1
|/  
* 0dc3733 (origin/main, main) add M

"#]]
    );
    snapbox::assert_data_eq!(
        graph_workspace_determinisitcally(&out.workspace).to_string(),
        snapbox::str![[r#"
📕🏘️:gitbutler/workspace[🌳] <> ✓refs/heads/main on 0dc3733
└── ≡📙:A on 0dc3733 {1}
    └── 📙:A
        ├── ·dcc139a (🏘️)
        └── ·a33af50 (🏘️)

"#]]
    );
    assert_worktree_files(&repo, &["a"], &["b"]);
    assert_eq!(
        applied_stacks_in_metadata(&db.meta())?,
        ["A"],
        "materializing records the remaining lanes in metadata"
    );
    Ok(())
}

#[test]
fn unapply_of_the_checked_out_branch_updates_the_saved_workspace() -> anyhow::Result<()> {
    let (_tmp, repo, mut db) = two_stacks(Default::default())?;
    git(&repo).args(["checkout", "B"]).run();
    let mut ws = workspace(&repo, &mut db)?;

    // HEAD is on B, but the workspace commit still merges A and B.
    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
*   f509765 (gitbutler/workspace) GitButler Workspace Commit
|/[..]
| * e16577c (HEAD -> B) add b
* | dcc139a (A) add A2
* | a33af50 add A1
|/[..]
* 0dc3733 (origin/main, main) add M

"#]]
    );
    // The current checkout shows B alone, not the saved workspace.
    snapbox::assert_data_eq!(
        graph_workspace_determinisitcally(&ws).to_string(),
        snapbox::str![[r#"
⌂:B[🌳] <> ✓refs/heads/main on 0dc3733
└── ≡📙:B[🌳] on 0dc3733 {1}
    └── 📙:B[🌳]
        └── ·e16577c (🏘️)

"#]]
    );

    let editor = Editor::create(&mut ws, &repo, &mut db)?;
    let rebase =
        but_workspace::branch::unapply_stack(editor, r("refs/heads/B"), Default::default())?;
    assert_eq!(
        applied_stacks_in_metadata(&rebase.db().meta())?,
        ["A", "B"],
        "planning the checkout must not change the saved workspace"
    );

    rebase
        .materialize(Default::default())?
        .refresh_workspace(&repo)?;

    // Only HEAD moves to main. The workspace commit still merges A and B.
    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
*   f509765 (gitbutler/workspace) GitButler Workspace Commit
|/[..]
| * e16577c (B) add b
* | dcc139a (A) add A2
* | a33af50 add A1
|/[..]
* 0dc3733 (HEAD -> main, origin/main) add M

"#]]
    );
    // The target has no lanes; only the saved metadata tells us which will return.
    snapbox::assert_data_eq!(
        graph_workspace_determinisitcally(&ws).to_string(),
        snapbox::str![[r#"
⌂:main[🌳] <> ✓refs/heads/main on 0dc3733

"#]]
    );
    assert_eq!(
        applied_stacks_in_metadata(&db.meta())?,
        ["A"],
        "returning to the workspace should restore A but not the explicitly unapplied B"
    );
    Ok(())
}

#[test]
fn unapply_of_the_last_lane_puts_the_workspace_commit_on_the_target() -> anyhow::Result<()> {
    let (_tmp, repo, mut db) = two_stacks(Default::default())?;
    for branch in ["refs/heads/A", "refs/heads/B"] {
        let ws = workspace(&repo, &mut db)?;
        unapply_stack(r(branch), &ws, &repo, &mut db)?;
    }

    // The workspace reference stays checked out, with an empty workspace.
    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
* dcc139a (A) add A2
* a33af50 add A1
| * e16577c (B) add b
|/  
| * 9fc91f8 (HEAD -> gitbutler/workspace) GitButler Workspace Commit
|/  
* 0dc3733 (origin/main, main) add M

"#]]
    );
    snapbox::assert_data_eq!(
        graph_workspace_determinisitcally(&workspace(&repo, &mut db)?).to_string(),
        snapbox::str![[r#"
📕🏘️:gitbutler/workspace[🌳] <> ✓refs/heads/main on 0dc3733

"#]]
    );
    assert_worktree_files(&repo, &[], &["a", "b"]);
    Ok(())
}

#[test]
fn unapply_of_a_branch_that_is_not_a_lane_changes_nothing() -> anyhow::Result<()> {
    let (_tmp, repo, mut db) = two_stacks(Default::default())?;
    git(&repo).args(["branch", "C", "A^"]).run();
    let before = visualize_commit_graph_all(&repo)?;
    let ws = workspace(&repo, &mut db)?;

    let out = unapply_stack(r("refs/heads/C"), &ws, &repo, &mut db)?;
    assert!(matches!(out.workspace, Cow::Borrowed(_)), "C isn't a lane");
    assert_eq!(
        visualize_commit_graph_all(&repo)?,
        before,
        "the repository is unchanged"
    );
    Ok(())
}

#[test]
fn unapply_of_a_branch_below_the_tip_of_a_lane_changes_nothing() -> anyhow::Result<()> {
    let (_tmp, repo, mut db) = two_stacks(Default::default())?;
    git(&repo).args(["branch", "also-A", "A"]).run();
    let before = visualize_commit_graph_all(&repo)?;
    let ws = workspace(&repo, &mut db)?;

    let out = unapply_stack(r("refs/heads/also-A"), &ws, &repo, &mut db)?;

    assert!(
        !out.workspace_changed(),
        "lanes are matched by their tip branch, and also-A is below A even though they share a commit"
    );
    assert_eq!(
        visualize_commit_graph_all(&repo)?,
        before,
        "the repository is unchanged"
    );
    Ok(())
}

#[test]
fn unapply_keeps_conflicting_worktree_changes() -> anyhow::Result<()> {
    let (_tmp, repo, mut db) = two_stacks(Default::default())?;
    let ws = workspace(&repo, &mut db)?;

    std::fs::write(repo.workdir_path("b").expect("non-bare"), "local edit\n")?;
    let out = unapply_stack(r("refs/heads/B"), &ws, &repo, &mut db)?;

    assert!(
        out.workspace_changed(),
        "B is unapplied regardless of the change to its file"
    );
    assert_eq!(
        std::fs::read_to_string(repo.workdir_path("b").expect("non-bare"))?,
        "local edit\n",
        "the locally modified file is kept"
    );
    // The change conflicts with B's file going away.
    snapbox::assert_data_eq!(
        but_testsupport::git(&repo)
            .args(["status", "--short"])
            .output()?
            .stdout
            .to_str_lossy()
            .into_owned(),
        snapbox::str![[r#"
UD b

"#]]
    );
    Ok(())
}

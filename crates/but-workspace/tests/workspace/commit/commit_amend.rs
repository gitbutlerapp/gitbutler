use anyhow::Result;
use but_core::DiffSpec;
use but_rebase::graph_rebase::{Editor, LookupStep as _};
use but_testsupport::git_status;
use but_workspace::commit::{
    ChangeSource, Conflicts, amend_in_editor, cancel_consumed_changes, commit_amend,
};

use crate::ref_info::with_workspace_commit::utils::{
    StackState, add_stack_with_segments,
    named_writable_scenario_with_description_and_graph as writable_scenario,
};

fn worktree_changes_as_specs(repo: &gix::Repository) -> Result<Vec<DiffSpec>> {
    Ok(but_core::diff::worktree_changes(repo)?
        .changes
        .into_iter()
        .map(DiffSpec::from)
        .collect())
}

/// Build DiffSpecs with populated hunk_headers, matching how the production
/// UI/CLI sends them. This is important because the production path always
/// includes hunk headers even when all hunks of a file are selected.
fn worktree_changes_as_specs_with_hunks(
    repo: &gix::Repository,
    context_lines: u32,
) -> Result<Vec<DiffSpec>> {
    let changes = but_core::diff::worktree_changes(repo)?;
    let mut specs = Vec::new();
    for change in &changes.changes {
        let mut spec = DiffSpec::from(change);
        if let Some(but_core::UnifiedPatch::Patch { hunks, .. }) =
            change.unified_patch(repo, context_lines)?
        {
            spec.hunk_headers = hunks.iter().map(but_core::HunkHeader::from).collect();
        }
        specs.push(spec);
    }
    Ok(specs)
}

#[test]
fn amend_commit_smoke_test() -> Result<()> {
    let (_tmp, graph, repo, mut _meta, _description, mut db) =
        writable_scenario("reword-three-commits", |_| {})?;
    let two_id = repo.rev_parse_single("two")?.detach();
    std::fs::write(
        repo.workdir_path("amended.txt").expect("non-bare"),
        "amended\n",
    )?;

    let mut ws = graph.into_workspace()?;
    let editor = Editor::create(&mut ws, &mut _meta, &repo, &mut db)?;
    let outcome = commit_amend(
        editor,
        two_id,
        worktree_changes_as_specs(&repo)?,
        0,
        ChangeSource::Head,
        Conflicts::Reject,
    )?;

    assert!(outcome.rejected_specs.is_empty());
    let selector = outcome.commit_selector.expect("selector exists");
    let materialized = outcome.rebase.materialize(Default::default())?;
    let rewritten_id = materialized.lookup_pick(selector)?;

    let rewritten_commit = repo.find_commit(rewritten_id)?;
    assert_eq!(rewritten_commit.message_raw()?, "commit two\n");
    let spec = format!("{rewritten_id}:amended.txt");
    let object_with_path = repo.rev_parse_single(spec.as_str())?;
    assert_eq!(object_with_path.object()?.kind, gix::objs::Kind::Blob);

    Ok(())
}

/// The commit is written, and maybe signed, before the worktree is updated.
#[test]
fn an_edit_saved_while_amending_is_kept() -> Result<()> {
    let (_tmp, graph, repo, mut meta, _description, mut db) =
        writable_scenario("reword-three-commits", |_| {})?;
    let two_id = repo.rev_parse_single("two")?.detach();
    let path = repo.workdir_path("amended.txt").expect("non-bare");
    std::fs::write(&path, "amended\n")?;

    let mut ws = graph.into_workspace()?;
    let mut editor = Editor::create(&mut ws, &mut meta, &repo, &mut db)?;
    let amended = amend_in_editor(
        &mut editor,
        two_id,
        worktree_changes_as_specs(&repo)?,
        0,
        &ChangeSource::Head,
        Conflicts::Reject,
    )?;
    std::fs::write(&path, "amended\nsaved later\n")?;
    cancel_consumed_changes(&mut editor, &ChangeSource::Head, amended.consumed, 0)?;
    editor.rebase()?.materialize(Default::default())?;

    assert_eq!(
        std::fs::read_to_string(&path)?,
        "amended\nsaved later\n",
        "an edit saved after the commit was made isn't part of it, so it stays in the worktree"
    );
    Ok(())
}

/// Amending uncommitted changes into an earlier commit when a later commit
/// also touches the same file should leave no uncommitted changes afterwards.
///
/// Scenario:
///   - "save 1" creates test.txt with 3 lines
///   - "partial 1" adds line 1.1 (partial commit)
///   - Uncommitted: adds line 1.2 after an unchanged separator
///   - Amend line 1.2 into "save 1"
///
/// After amend, there should be no remaining uncommitted changes.
#[test]
fn amend_into_earlier_commit_leaves_no_uncommitted_changes() -> Result<()> {
    let (_tmp, graph, repo, mut meta, _description, mut db) =
        writable_scenario("amend-with-partial-commit", |_| {})?;

    // Find the "save 1" commit (first commit on the stack, parent of "partial 1")
    let partial_1_id = repo.rev_parse_single("stack-1")?.detach();
    let partial_1_commit = repo.find_commit(partial_1_id)?;
    let save_1_id = partial_1_commit
        .parent_ids()
        .next()
        .expect("has parent")
        .detach();

    // Verify initial state: there should be uncommitted changes (line 1.2)
    let status_before = git_status(&repo)?;
    assert!(
        status_before.contains("test.txt"),
        "should have uncommitted changes to test.txt before amend, got: {status_before}"
    );

    let context_lines = 0;
    let mut ws = graph.into_workspace()?;
    let editor = Editor::create(&mut ws, &mut meta, &repo, &mut db)?;
    let outcome = commit_amend(
        editor,
        save_1_id,
        worktree_changes_as_specs_with_hunks(&repo, context_lines)?,
        context_lines,
        ChangeSource::Head,
        Conflicts::Reject,
    )?;

    assert!(outcome.rejected_specs.is_empty());
    let _selector = outcome.commit_selector.expect("amend selector exists");
    let _materialized = outcome.rebase.materialize(Default::default())?;

    // No uncommitted changes should remain: the change was amended into
    // "save 1", so it must not persist as an uncommitted worktree change.
    let status_after = git_status(&repo)?;
    assert_eq!(
        status_after, "",
        "expected no uncommitted changes after amending, but got:\n{status_after}"
    );

    Ok(())
}

/// Amend the uncommitted change, which rewrites a line `second` wrote, into `first`, below it,
/// with `conflicts`, returning the repository, how many specs it rejected and its status.
fn amend_below_what_it_builds_on(
    conflicts: Conflicts,
) -> Result<(
    gix::Repository,
    usize,
    String,
    but_testsupport::gix_testtools::tempfile::TempDir,
)> {
    let (tmp, graph, repo, mut meta, _description, mut db) =
        writable_scenario("amend-below-what-it-builds-on", |_| {})?;
    let first = repo.rev_parse_single("stack-1~1")?.detach();
    let mut ws = graph.into_workspace()?;
    let editor = Editor::create(&mut ws, &mut meta, &repo, &mut db)?;
    let outcome = commit_amend(
        editor,
        first,
        worktree_changes_as_specs(&repo)?,
        0,
        ChangeSource::Head,
        conflicts,
    )?;
    let rejected = outcome.rejected_specs.len();
    outcome.rebase.materialize(Default::default())?;
    let status = git_status(&repo)?;
    Ok((repo, rejected, status, tmp))
}

#[test]
fn amend_below_what_it_builds_on_rejects_it() -> Result<()> {
    let (repo, rejected, status, _tmp) = amend_below_what_it_builds_on(Conflicts::Reject)?;
    assert_eq!(rejected, 1, "the change doesn't merge into `first`");
    assert_eq!(status, " M test.txt\n", "it stays uncommitted");
    snapbox::assert_data_eq!(
        but_testsupport::visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
* 4adab82 (HEAD -> stack-1) second
* 6d68248 first
* 84731fe (origin/main, main) base

"#]]
    );
    Ok(())
}

#[test]
fn amend_below_what_it_builds_on_keeping_conflicts_conflicts_it() -> Result<()> {
    let (repo, rejected, status, _tmp) = amend_below_what_it_builds_on(Conflicts::Keep)?;
    assert_eq!(rejected, 0, "the change goes into `first`");
    let blob = |spec: &str| -> Result<String> {
        Ok(String::from_utf8_lossy(&repo.rev_parse_single(spec)?.object()?.data).into_owned())
    };
    // `first` keeps its own lines, and the sides that conflicted on them.
    snapbox::assert_data_eq!(
        [
            "stack-1~1:test.txt",
            "stack-1~1:.conflict-side-0/test.txt",
            "stack-1~1:.conflict-side-1/test.txt",
            "stack-1~1:.conflict-base-0/test.txt",
            "stack-1:test.txt",
        ]
        .map(|spec| Ok(format!("{spec}\n{}", blob(spec)?)))
        .into_iter()
        .collect::<Result<Vec<_>>>()?
        .join("\n"),
        snapbox::str![[r#"
stack-1~1:test.txt
one
two
three

stack-1~1:.conflict-side-0/test.txt
one
two
three

stack-1~1:.conflict-side-1/test.txt
one
two c
three

stack-1~1:.conflict-base-0/test.txt
one
two b
three

stack-1:test.txt
one
two b
three

"#]]
    );
    snapbox::assert_data_eq!(status, snapbox::str![[r#""#]]);
    snapbox::assert_data_eq!(
        but_testsupport::visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
* edf42d2 (HEAD -> stack-1) second
* aa212da [conflict] first
* 84731fe (origin/main, main) base

"#]]
    );
    Ok(())
}

/// Amending a modified file into one stack must not discard uncommitted
/// deletions on a different stack.
///
/// Scenario (two independent branches A and B in the workspace):
///   - Branch A: adds a-file.txt
///   - Branch B: adds b-file.txt
///   - Uncommitted: a-file.txt modified, b-file.txt deleted
///   - Amend only a-file.txt into A's commit
///
/// After amend, b-file.txt must still appear as a deleted uncommitted change.
#[test]
fn amend_with_two_stacks_preserves_uncommitted_deletions() -> Result<()> {
    let (_tmp, graph, repo, mut meta, _description, mut db) =
        writable_scenario("amend-two-stacks-with-deletions", |meta| {
            add_stack_with_segments(meta, 1, "A", StackState::InWorkspace, &[]);
            add_stack_with_segments(meta, 2, "B", StackState::InWorkspace, &[]);
        })?;

    let workdir = repo.workdir().expect("non-bare repo");

    // Verify initial state: a-file.txt modified, b-file.txt deleted
    let status_before = git_status(&repo)?;
    assert!(
        status_before.contains("a-file.txt"),
        "should have uncommitted changes to a-file.txt before amend, got: {status_before}"
    );
    assert!(
        status_before.contains("b-file.txt"),
        "should have uncommitted deletion of b-file.txt before amend, got: {status_before}"
    );
    assert!(
        !workdir.join("b-file.txt").exists(),
        "b-file.txt should be deleted on disk"
    );

    // Build DiffSpecs for only a-file.txt (the file we want to amend)
    let all_changes = but_core::diff::worktree_changes(&repo)?;
    let a_file_specs: Vec<DiffSpec> = all_changes
        .changes
        .iter()
        .filter(|c| c.path == "a-file.txt")
        .map(DiffSpec::from)
        .collect();
    assert_eq!(
        a_file_specs.len(),
        1,
        "should have exactly one spec for a-file.txt"
    );

    // Find the commit on branch A
    let a_commit_id = repo.rev_parse_single("A")?.detach();

    let mut ws = graph.into_workspace()?;
    let editor = Editor::create(&mut ws, &mut meta, &repo, &mut db)?;
    let outcome = commit_amend(
        editor,
        a_commit_id,
        a_file_specs,
        0,
        ChangeSource::Head,
        Conflicts::Reject,
    )?;

    assert!(outcome.rejected_specs.is_empty());
    let _materialized = outcome.rebase.materialize(Default::default())?;

    // After amend: a-file.txt should no longer be modified (it was amended)
    // but b-file.txt should STILL be deleted (uncommitted deletion preserved)
    assert!(
        !workdir.join("b-file.txt").exists(),
        "b-file.txt should still be deleted on disk after amend"
    );

    let status_after = git_status(&repo)?;
    assert!(
        !status_after.contains("a-file.txt"),
        "a-file.txt should no longer appear as modified after amend, got:\n{status_after}"
    );
    assert!(
        status_after.contains("b-file.txt"),
        "b-file.txt should still appear as a deleted file after amend, got:\n{status_after}"
    );

    Ok(())
}

/// Committing and amending uncommitted changes of a *linked worktree*.
///
/// The `worktree-amend` fixture has `main` checked out with commits
/// `base -> M1`, plus a linked worktree `wt` on branch `feat` (`base -> F1`,
/// adding `a-file`) with two uncommitted changes: a tracked modification of
/// `a-file` and an untracked `new-file`. A second, detached worktree
/// `wt-detached` carries a commit `D1` that no branch points at.
mod from_worktree {
    use anyhow::Result;
    use but_core::DiffSpec;
    use but_graph::Graph;
    use but_meta::VirtualBranchesMetadata;
    use but_rebase::graph_rebase::{Editor, LookupStep as _, mutate::InsertSide};
    use but_testsupport::{CommandExt as _, git, git_status_at_dir, visualize_commit_graph_all};
    use but_workspace::{
        commit::{ChangeSource, Conflicts, commit_amend, commit_create},
        worktrees::open_worktree_repo,
    };
    use snapbox::str;

    use crate::utils::writable_scenario_slow;

    /// The metadata is wrapped so its backing file is never written on drop.
    fn scenario() -> (
        gix::Repository,
        but_testsupport::gix_testtools::tempfile::TempDir,
        std::mem::ManuallyDrop<VirtualBranchesMetadata>,
        but_db::DbHandle,
    ) {
        let (repo, tmp) = writable_scenario_slow("worktree-amend");
        let meta = VirtualBranchesMetadata::from_path(repo.path())
            .expect("in-memory metadata handle always opens");
        let db = but_testsupport::project_db(&repo).expect("project database always opens");
        (repo, tmp, std::mem::ManuallyDrop::new(meta), db)
    }

    /// Build the graph over `repo` with both linked worktrees discovered from `db`,
    /// mirroring what `but-ctx` does;
    /// adoption is marked as already run so they count as active.
    fn graph_with_worktree_tips(
        repo: &gix::Repository,
        meta: &impl but_core::RefMetadata,
        db: &mut but_db::DbHandle,
    ) -> Result<Graph> {
        db.worktree_meta_mut().mark_adopted()?;
        but_testsupport::graph_from_head(
            repo,
            meta,
            Default::default(),
            db,
            but_graph::init::Options {
                worktrees: true,
                ..but_graph::init::Options::limited()
            },
        )?
        .validated()
    }

    fn detached_tip(repo: &gix::Repository) -> Result<gix::ObjectId> {
        Ok(open_worktree_repo(repo, "wt-detached".into())?
            .head_id()?
            .detach())
    }

    fn whole_file_spec(path: &str) -> Vec<DiffSpec> {
        vec![DiffSpec {
            path: path.into(),
            ..Default::default()
        }]
    }

    fn blob(repo: &gix::Repository, spec: &str) -> Result<String> {
        Ok(String::from_utf8(
            repo.rev_parse_single(spec)?.object()?.data.clone(),
        )?)
    }

    #[test]
    fn amend_into_the_worktrees_own_branch_moves_its_checkout() -> Result<()> {
        let (repo, _tmp, mut meta, mut db) = scenario();
        let wt_dir = repo.workdir().expect("non-bare").join("wt");
        let graph = graph_with_worktree_tips(&repo, &*meta, &mut db)?;
        let mut ws = graph.into_workspace()?;
        let editor = Editor::create(&mut ws, &mut *meta, &repo, &mut db)?;

        let wt_repo = open_worktree_repo(&repo, "wt".into())?;
        let f1_id = repo.rev_parse_single("feat")?.detach();

        // Only the tracked modification - the untracked file must survive.
        let outcome = commit_amend(
            editor,
            f1_id,
            whole_file_spec("a-file"),
            0,
            ChangeSource::Worktree {
                repo: &wt_repo,
                name: "wt".into(),
            },
            Conflicts::Reject,
        )?;
        assert!(
            outcome.rejected_specs.is_empty(),
            "{:?}",
            outcome.rejected_specs
        );
        let selector = outcome.commit_selector.expect("a commit was amended");
        let materialized = outcome.rebase.materialize(Default::default())?;
        let new_id = materialized.lookup_pick(selector)?;

        assert_eq!(
            repo.rev_parse_single("feat")?,
            new_id,
            "the worktree's branch moved to the amended commit"
        );
        assert_eq!(
            blob(&repo, &format!("{new_id}:a-file"))?,
            "one\ntwo\nthree\nfour\n",
            "the amended commit contains the worktree's uncommitted content"
        );

        let status = git_status_at_dir(&wt_dir)?;
        assert!(
            !status.contains("a-file"),
            "the merge-base override cancelled the consumed change during the worktree checkout: {status}"
        );
        assert!(
            status.contains("new-file"),
            "the dirty file that wasn't amended survives in the worktree: {status}"
        );
        Ok(())
    }

    #[test]
    fn amend_one_worktree_hunk_leaves_the_other_hunk_dirty() -> Result<()> {
        let (repo, _tmp, mut meta, mut db) = scenario();
        let wt_dir = repo.workdir().expect("non-bare").join("wt");
        std::fs::write(wt_dir.join("a-file"), "ONE\ntwo\nthree\nfour\n")?;
        let graph = graph_with_worktree_tips(&repo, &*meta, &mut db)?;
        let mut ws = graph.into_workspace()?;
        let editor = Editor::create(&mut ws, &mut *meta, &repo, &mut db)?;
        let wt_repo = open_worktree_repo(&repo, "wt".into())?;
        let change = but_core::diff::worktree_changes(&wt_repo)?
            .changes
            .into_iter()
            .find(|change| change.path == "a-file")
            .expect("a-file is modified");
        let but_core::UnifiedPatch::Patch { hunks, .. } = change
            .unified_patch(&wt_repo, 0)?
            .expect("text changes have a patch")
        else {
            panic!("text changes have a patch")
        };
        assert_eq!(hunks.len(), 2, "the fixture has two selectable hunks");
        let selected = DiffSpec {
            path: "a-file".into(),
            hunk_headers: vec![(&hunks[0]).into()],
            ..Default::default()
        };

        let outcome = commit_amend(
            editor,
            repo.rev_parse_single("feat")?,
            vec![selected],
            0,
            ChangeSource::Worktree {
                repo: &wt_repo,
                name: "wt".into(),
            },
            Conflicts::Reject,
        )?;
        let selector = outcome.commit_selector.expect("a commit was amended");
        let materialized = outcome.rebase.materialize(Default::default())?;
        let new_id = materialized.lookup_pick(selector)?;

        assert_eq!(
            blob(&repo, &format!("{new_id}:a-file"))?,
            "ONE\ntwo\nthree\n",
            "only the selected hunk enters the commit"
        );
        assert_eq!(
            std::fs::read_to_string(wt_dir.join("a-file"))?,
            "ONE\ntwo\nthree\nfour\n",
            "the unselected hunk remains in the checkout"
        );
        Ok(())
    }

    #[test]
    fn amend_into_another_branch_leaves_the_worktree_tip_alone() -> Result<()> {
        let (repo, _tmp, mut meta, mut db) = scenario();
        let wt_dir = repo.workdir().expect("non-bare").join("wt");
        let graph = graph_with_worktree_tips(&repo, &*meta, &mut db)?;
        let mut ws = graph.into_workspace()?;
        let editor = Editor::create(&mut ws, &mut *meta, &repo, &mut db)?;

        snapbox::assert_data_eq!(
            git_status_at_dir(repo.workdir().unwrap())?,
            str![[r#"
?? wt-detached/
?? wt/

"#]]
        );
        snapbox::assert_data_eq!(
            git_status_at_dir(&wt_dir)?,
            str![[r#"
 M a-file
?? new-file

"#]]
        );
        snapbox::assert_data_eq!(
            visualize_commit_graph_all(&repo)?,
            str![[r#"
* 924b3a9 (feat) F1
| * 8f5cb92 (HEAD -> main) M1
|/  
| * 4bc8fd2 D1
|/  
* 35b8235 base

"#]]
        );

        let wt_repo = open_worktree_repo(&repo, "wt".into())?;
        let m1_id = repo.head_id()?.detach();

        // The untracked addition applies cleanly onto a commit outside the
        // worktree's history.
        let outcome = commit_amend(
            editor,
            m1_id,
            whole_file_spec("new-file"),
            0,
            ChangeSource::Worktree {
                repo: &wt_repo,
                name: "wt".into(),
            },
            Conflicts::Reject,
        )?;
        assert!(
            outcome.rejected_specs.is_empty(),
            "{:?}",
            outcome.rejected_specs
        );
        outcome.rebase.materialize(Default::default())?;

        snapbox::assert_data_eq!(
            git_status_at_dir(repo.workdir().unwrap())?,
            str![[r#"
?? wt-detached/
?? wt/

"#]]
        );
        snapbox::assert_data_eq!(
            git_status_at_dir(&wt_dir)?,
            str![[r#"
 M a-file

"#]]
        );
        snapbox::assert_data_eq!(
            visualize_commit_graph_all(&repo)?,
            str![[r#"
* 924b3a9 (feat) F1
| * 652a563 (HEAD -> main) M1
|/  
| * 4bc8fd2 D1
|/  
* 35b8235 base

"#]]
        );

        Ok(())
    }

    #[test]
    fn amend_into_a_detached_worktrees_commit_moves_its_head() -> Result<()> {
        let (repo, _tmp, mut meta, mut db) = scenario();
        let graph = graph_with_worktree_tips(&repo, &*meta, &mut db)?;
        let mut ws = graph.into_workspace()?;
        let editor = Editor::create(&mut ws, &mut *meta, &repo, &mut db)?;
        let wt_repo = open_worktree_repo(&repo, "wt".into())?;

        let d1_id = detached_tip(&repo)?;
        // `a-file` builds on F1, which D1 doesn't have, so only the new file goes in cleanly.
        let outcome = commit_amend(
            editor,
            d1_id,
            whole_file_spec("new-file"),
            0,
            ChangeSource::Worktree {
                repo: &wt_repo,
                name: "wt".into(),
            },
            Conflicts::Reject,
        )?;
        let selector = outcome.commit_selector.expect("a commit was amended");
        let materialized = outcome.rebase.materialize(Default::default())?;
        let new_id = materialized.lookup_pick(selector)?;

        assert_ne!(new_id, d1_id, "the commit was rewritten");
        assert_eq!(
            detached_tip(&repo)?,
            new_id,
            "no branch points at the commit, so the worktree's HEAD adopts the amended one"
        );
        Ok(())
    }

    #[test]
    fn amend_into_an_immutable_commit_fails_fast() -> Result<()> {
        let (repo, _tmp, mut meta, mut db) = scenario();
        // Only a remote-tracking branch points at this commit, so nothing makes it mutable.
        let head_name = repo.head_name()?.expect("on a branch");
        let branch = head_name.shorten().to_string();
        git(&repo).args(["remote", "add", "origin", "./fake"]).run();
        git(&repo)
            .args(["config", &format!("branch.{branch}.remote"), "origin"])
            .run();
        git(&repo)
            .args([
                "config",
                &format!("branch.{branch}.merge"),
                &head_name.to_string(),
            ])
            .run();
        let remote_only = git(&repo)
            .args(["commit-tree", "HEAD^{tree}", "-p", "HEAD", "-m", "R1"])
            .output()?;
        let remote_only = String::from_utf8(remote_only.stdout)?;
        git(&repo)
            .args([
                "update-ref",
                &format!("refs/remotes/origin/{branch}"),
                remote_only.trim(),
            ])
            .run();
        let repo = but_testsupport::open_repo(repo.workdir().expect("non-bare"))?;
        let graph = graph_with_worktree_tips(&repo, &*meta, &mut db)?;
        let mut ws = graph.into_workspace()?;
        let editor = Editor::create(&mut ws, &mut *meta, &repo, &mut db)?;
        let wt_repo = open_worktree_repo(&repo, "wt".into())?;

        let remote_only_id = repo
            .rev_parse_single(format!("refs/remotes/origin/{branch}").as_str())?
            .detach();
        let err = commit_amend(
            editor,
            remote_only_id,
            whole_file_spec("a-file"),
            0,
            ChangeSource::Worktree {
                repo: &wt_repo,
                name: "wt".into(),
            },
            Conflicts::Reject,
        )
        .unwrap_err();
        assert!(err.to_string().contains("the commit is immutable"), "{err}");
        Ok(())
    }

    #[test]
    fn amend_from_an_unknown_worktree_fails_without_moving_refs() -> Result<()> {
        let (repo, _tmp, mut meta, mut db) = scenario();
        let graph = graph_with_worktree_tips(&repo, &*meta, &mut db)?;
        let mut ws = graph.into_workspace()?;
        let editor = Editor::create(&mut ws, &mut *meta, &repo, &mut db)?;

        let wt_repo = open_worktree_repo(&repo, "wt".into())?;
        let f1_id = repo.rev_parse_single("feat")?.detach();
        let m1_id = repo.head_id()?.detach();

        let err = commit_amend(
            editor,
            f1_id,
            whole_file_spec("a-file"),
            0,
            ChangeSource::Worktree {
                repo: &wt_repo,
                name: "not-a-worktree".into(),
            },
            Conflicts::Reject,
        )
        .unwrap_err();
        assert!(err.to_string().contains("no checkout recorded"), "{err}");

        assert_eq!(repo.rev_parse_single("feat")?, f1_id, "nothing moved");
        assert_eq!(repo.head_id()?, m1_id, "nothing moved");
        Ok(())
    }

    #[test]
    fn commit_create_from_a_worktree_moves_its_branch_and_checkout() -> Result<()> {
        let (repo, _tmp, mut meta, mut db) = scenario();
        let wt_dir = repo.workdir().expect("non-bare").join("wt");
        let graph = graph_with_worktree_tips(&repo, &*meta, &mut db)?;
        let mut ws = graph.into_workspace()?;
        let editor = Editor::create(&mut ws, &mut *meta, &repo, &mut db)?;
        let wt_repo = open_worktree_repo(&repo, "wt".into())?;
        let f1_id = repo.rev_parse_single("feat")?.detach();

        let outcome = commit_create(
            editor,
            whole_file_spec("a-file"),
            but_rebase::graph_rebase::mutate::RelativeTo::Reference("refs/heads/feat".try_into()?),
            InsertSide::Below,
            "F2",
            0,
            ChangeSource::Worktree {
                repo: &wt_repo,
                name: "wt".into(),
            },
            Conflicts::Reject,
        )?;
        assert!(
            outcome.rejected_specs.is_empty(),
            "{:?}",
            outcome.rejected_specs
        );
        let selector = outcome.commit_selector.expect("a commit was created");
        let materialized = outcome.rebase.materialize(Default::default())?;
        let new_id = materialized.lookup_pick(selector)?;

        assert_eq!(
            repo.rev_parse_single("feat")?,
            new_id,
            "the worktree's branch moved to the new commit"
        );
        assert_eq!(
            repo.find_commit(new_id)?.parent_ids().next().unwrap(),
            f1_id,
            "the new commit sits on top of the worktree's previous tip"
        );
        assert_eq!(
            blob(&repo, &format!("{new_id}:a-file"))?,
            "one\ntwo\nthree\nfour\n"
        );
        let status = git_status_at_dir(&wt_dir)?;
        assert!(
            !status.contains("a-file"),
            "the committed change was cancelled from the worktree: {status}"
        );
        assert!(
            status.contains("new-file"),
            "the untracked file that wasn't committed survives: {status}"
        );
        Ok(())
    }
}

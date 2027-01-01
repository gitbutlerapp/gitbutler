use anyhow::Result;
use but_core::DiffSpec;
use but_rebase::graph_rebase::{
    Editor, LookupStep as _,
    mutate::{InsertSide, RelativeToRef},
};
use but_testsupport::{git, git_status};
use but_workspace::commit::{ChangeSource, Conflicts, commit_create};
use but_workspace::commit_engine::{Destination, create_commit};

use crate::ref_info::with_workspace_commit::utils::named_writable_scenario_with_description_and_graph as writable_scenario;

fn worktree_changes_as_specs(repo: &gix::Repository) -> Result<Vec<DiffSpec>> {
    Ok(but_core::diff::worktree_changes(repo)?
        .changes
        .into_iter()
        .map(DiffSpec::from)
        .collect())
}

/// Commit the uncommitted change, which rewrites a line `second` wrote, below `second`, with
/// `conflicts`, returning the repository, how many specs it rejected and its status.
fn commit_below_what_it_builds_on(
    conflicts: Conflicts,
) -> Result<(
    gix::Repository,
    usize,
    String,
    but_testsupport::gix_testtools::tempfile::TempDir,
)> {
    let (tmp, graph, repo, mut meta, _description, mut db) =
        writable_scenario("amend-below-what-it-builds-on", |_| {})?;
    let second = repo.rev_parse_single("stack-1")?.detach();
    let mut ws = graph.into_workspace()?;
    let editor = Editor::create(&mut ws, &mut meta, &repo, &mut db)?;
    let outcome = commit_create(
        editor,
        worktree_changes_as_specs(&repo)?,
        RelativeToRef::Commit(second),
        InsertSide::Below,
        "below second",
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
fn commit_below_a_partly_conflicting_change_takes_the_hunks_that_merge() -> Result<()> {
    let (_tmp, graph, repo, mut meta, _description, mut db) =
        writable_scenario("commit-below-a-partly-conflicting-change", |_| {})?;
    let second = repo.rev_parse_single("stack-1")?.detach();
    let mut ws = graph.into_workspace()?;
    let editor = Editor::create(&mut ws, &mut meta, &repo, &mut db)?;
    let outcome = commit_create(
        editor,
        worktree_changes_as_specs(&repo)?,
        RelativeToRef::Commit(second),
        InsertSide::Below,
        "below second",
        3,
        ChangeSource::Head,
        Conflicts::Reject,
    )?;
    let hunk = |old_start, old_lines, new_start, new_lines| but_core::HunkHeader {
        old_start,
        old_lines,
        new_start,
        new_lines,
    };
    let [(_, left_out)] = outcome.rejected_specs.as_slice() else {
        panic!(
            "only test.txt is left out, in part: {:?}",
            outcome.rejected_specs
        );
    };
    assert_eq!(
        left_out.hunk_headers,
        [hunk(2, 1, 0, 0), hunk(0, 0, 2, 1)],
        "line 2 builds on `second`, so it's left out, as a selection of its old and new line"
    );
    outcome.rebase.materialize(Default::default())?;

    let blob = |spec: &str| -> Result<String> {
        Ok(String::from_utf8_lossy(&repo.rev_parse_single(spec)?.object()?.data).into_owned())
    };
    // The new commit took line 9, and `second` rebased onto it changes line 2 as before.
    snapbox::assert_data_eq!(
        format!(
            "{}{}",
            blob("stack-1~1:test.txt")?,
            blob("stack-1:test.txt")?
        ),
        snapbox::str![[r#"
1
two
3
4
5
6
7
8
nine c
10
1
two b
3
4
5
6
7
8
nine c
10

"#]]
    );
    let diff = git(&repo).args(["diff", "-U0", "--no-prefix"]).output()?;
    // What's left uncommitted is line 2 alone.
    snapbox::assert_data_eq!(
        String::from_utf8_lossy(&diff.stdout).into_owned(),
        snapbox::str![[r#"
diff --git test.txt test.txt
index 763cf68..1edb7dd 100644
--- test.txt
+++ test.txt
@@ -2 +2 @@
-two b
+two c

"#]]
    );
    Ok(())
}

#[test]
fn commit_leaves_out_a_directory_that_replaced_a_conflicting_file() -> Result<()> {
    let (tmp, graph, repo, mut meta, _description, mut db) =
        writable_scenario("commit-below-a-partly-conflicting-change", |_| {})?;
    let test_txt = tmp.path().join("test.txt");
    std::fs::remove_file(&test_txt)?;
    std::fs::create_dir(&test_txt)?;
    std::fs::write(test_txt.join("empty"), "")?;
    std::fs::write(test_txt.join("inner"), "inner\n")?;
    std::fs::write(tmp.path().join("base.txt"), "base, edited\n")?;

    let second = repo.rev_parse_single("stack-1")?.detach();
    let mut ws = graph.into_workspace()?;
    let editor = Editor::create(&mut ws, &mut meta, &repo, &mut db)?;
    let outcome = commit_create(
        editor,
        worktree_changes_as_specs(&repo)?,
        RelativeToRef::Commit(second),
        InsertSide::Below,
        "below second",
        0,
        ChangeSource::Head,
        Conflicts::Reject,
    )?;
    let left_out: Vec<_> = (outcome.rejected_specs.iter())
        .map(|(_, spec)| spec.path.to_string())
        .collect();
    assert_eq!(
        left_out,
        ["test.txt", "test.txt/empty", "test.txt/inner"],
        "`second` changed test.txt, so the directory can't replace it below that"
    );
    assert!(
        outcome.commit_selector.is_some(),
        "the edit of base.txt goes in"
    );
    outcome.rebase.materialize(Default::default())?;
    assert_eq!(
        (
            std::fs::read_to_string(test_txt.join("empty"))?,
            std::fs::read_to_string(test_txt.join("inner"))?,
        ),
        ("".into(), "inner\n".into()),
        "files that are in no commit stay on disk"
    );
    Ok(())
}

#[test]
fn commit_leaves_out_a_renamed_file_that_conflicts() -> Result<()> {
    let (tmp, graph, repo, mut meta, _description, mut db) =
        writable_scenario("commit-below-a-partly-conflicting-change", |_| {})?;
    let renamed = tmp.path().join("renamed.txt");
    std::fs::rename(tmp.path().join("test.txt"), &renamed)?;
    let content = std::fs::read_to_string(&renamed)?;
    std::fs::write(tmp.path().join("base.txt"), "base, edited\n")?;

    let second = repo.rev_parse_single("stack-1")?.detach();
    let mut ws = graph.into_workspace()?;
    let editor = Editor::create(&mut ws, &mut meta, &repo, &mut db)?;
    let outcome = commit_create(
        editor,
        worktree_changes_as_specs(&repo)?,
        RelativeToRef::Commit(second),
        InsertSide::Below,
        "below second",
        0,
        ChangeSource::Head,
        Conflicts::Reject,
    )?;
    let left_out: Vec<_> = (outcome.rejected_specs.iter())
        .map(|(_, spec)| spec.path.to_string())
        .collect();
    assert_eq!(
        left_out,
        ["renamed.txt"],
        "`second` changed a line it edits"
    );
    outcome.rebase.materialize(Default::default())?;
    assert_eq!(
        (git_status(&repo)?, std::fs::read_to_string(&renamed)?),
        (" D test.txt\n?? renamed.txt\n".into(), content),
        "base.txt is committed, and the rename stays uncommitted as it was"
    );
    Ok(())
}

#[cfg(unix)]
#[test]
fn commit_leaves_out_a_mode_change_next_to_a_conflicting_edit() -> Result<()> {
    use std::os::unix::fs::PermissionsExt as _;

    let (tmp, graph, repo, mut meta, _description, mut db) =
        writable_scenario("commit-below-a-partly-conflicting-change", |_| {})?;
    let executable = std::fs::Permissions::from_mode(0o755);
    std::fs::set_permissions(tmp.path().join("late.txt"), executable)?;

    let second = repo.rev_parse_single("stack-1")?.detach();
    let mut ws = graph.into_workspace()?;
    let editor = Editor::create(&mut ws, &mut meta, &repo, &mut db)?;
    let outcome = commit_create(
        editor,
        worktree_changes_as_specs(&repo)?,
        RelativeToRef::Commit(second),
        InsertSide::Below,
        "below second",
        0,
        ChangeSource::Head,
        Conflicts::Reject,
    )?;
    outcome.rebase.materialize(Default::default())?;
    assert_eq!(
        git_status(&repo)?,
        " M late.txt\n M test.txt\n",
        "`second` added late.txt and changed a line of test.txt, so neither goes in whole"
    );
    Ok(())
}

#[test]
fn commit_below_what_it_builds_on_rejects_it() -> Result<()> {
    let (repo, rejected, status, _tmp) = commit_below_what_it_builds_on(Conflicts::Reject)?;
    assert_eq!(rejected, 1, "the change doesn't merge onto `first`");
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
fn commit_below_what_it_builds_on_keeping_conflicts_conflicts_it() -> Result<()> {
    let (repo, rejected, status, _tmp) = commit_below_what_it_builds_on(Conflicts::Keep)?;
    assert_eq!(rejected, 0, "the change goes into the new commit");
    let blob = |spec: &str| -> Result<String> {
        Ok(String::from_utf8_lossy(&repo.rev_parse_single(spec)?.object()?.data).into_owned())
    };
    // The new commit keeps `first`'s lines, and the sides that conflicted on them.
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
* 3f1ce43 (HEAD -> stack-1) second
* 8073e91 [conflict] below second
* 6d68248 first
* 84731fe (origin/main, main) base

"#]]
    );
    Ok(())
}

#[test]
fn new_commit_uses_configured_user_as_committer() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let repo = gix::init(tmp.path())?;
    but_core::git_config::edit_repo_config(&repo, gix::config::Source::Local, |config| {
        but_core::git_config::set_config_value(config, "user.name", "Configured User")?;
        but_core::git_config::set_config_value(config, "user.email", "configured@example.com")
    })?;
    std::fs::write(tmp.path().join("file"), "content")?;

    but_testsupport::isolated_app_data_dir(|| -> Result<()> {
        let ctx = but_ctx::Context::open_with_repo_open_mode(
            tmp.path(),
            but_ctx::RepoOpenMode::Isolated,
        )?;
        let repo = ctx.repo.get()?;
        let outcome = create_commit(
            &repo,
            Destination::NewCommit {
                parent_commit_id: None,
                stack_segment: None,
                message: "new commit".into(),
            },
            worktree_changes_as_specs(&repo)?,
            0,
            Conflicts::Reject,
        )?;
        let commit = repo.find_commit(outcome.new_commit.expect("a commit was created"))?;
        let committer = commit.committer()?;
        assert_eq!(
            (committer.name.to_owned(), committer.email.to_owned()),
            ("Configured User".into(), "configured@example.com".into()),
            "a fallback committer must not override the configured user identity"
        );
        Ok(())
    })
}

#[test]
fn new_commit_whose_every_change_is_rejected_is_not_made() -> Result<()> {
    use but_testsupport::{CommandExt as _, git_at_dir};
    let tmp = tempfile::tempdir()?;
    let git = || {
        let mut cmd = git_at_dir(tmp.path());
        cmd.args(["-c", "user.name=T", "-c", "user.email=t@example.com"]);
        cmd.args(["-c", "commit.gpgsign=false"]);
        cmd
    };
    git().args(["init", "-q"]).run();
    std::fs::write(tmp.path().join("file"), "one\n")?;
    git().args(["add", "file"]).run();
    git().args(["commit", "-q", "-m", "base"]).run();
    std::fs::write(tmp.path().join("file"), "first's\n")?;
    git().args(["commit", "-q", "-am", "first"]).run();
    // An edit of the line only `first` has, so it can't go on `base`.
    std::fs::write(tmp.path().join("file"), "first's, edited\n")?;

    let repo = gix::open(tmp.path())?;
    let base = repo.rev_parse_single("HEAD~1")?.detach();
    let outcome = create_commit(
        &repo,
        Destination::NewCommit {
            parent_commit_id: Some(base),
            stack_segment: None,
            message: "edit".into(),
        },
        worktree_changes_as_specs(&repo)?,
        0,
        Conflicts::Reject,
    )?;
    assert_eq!(
        outcome.rejected_specs.len(),
        1,
        "picking the edit onto `base` conflicts"
    );
    assert!(
        outcome.new_commit.is_none(),
        "with every change rejected, no empty commit is made on `base`"
    );
    Ok(())
}

#[cfg(windows)]
#[test]
fn symlink_targets_are_committed_with_forward_slashes() -> Result<()> {
    use but_testsupport::{CommandExt as _, git_at_dir};
    use std::os::windows::fs::symlink_dir;

    fn commit_and_read_link(
        repo: &gix::Repository,
        specs: Vec<DiffSpec>,
    ) -> Result<gix::bstr::BString> {
        let outcome = create_commit(
            repo,
            Destination::NewCommit {
                parent_commit_id: repo.head_id().ok().map(|id| id.detach()),
                stack_segment: None,
                message: "link".into(),
            },
            specs,
            0,
            Conflicts::Reject,
        )?;
        let tree = repo
            .find_commit(outcome.new_commit.expect("a commit was created"))?
            .tree()?;
        let link = tree.find_entry("link").expect("the link was committed");
        Ok(link.object()?.detach().data.into())
    }

    let tmp = tempfile::tempdir()?;
    let git = || git_at_dir(tmp.path());
    git().args(["init", "-q"]).run();
    git().args(["config", "core.symlinks", "true"]).run();
    let link = tmp.path().join("link");
    // Windows tools such as Node's `fs.symlinkSync` write `\` into link targets.
    symlink_dir(r"a\b", &link)?;

    let repo = but_testsupport::open_repo(tmp.path())?;
    assert_eq!(
        commit_and_read_link(&repo, worktree_changes_as_specs(&repo)?)?,
        "a/b",
        "a new link is committed whole, with `/` as `git add` writes it"
    );

    git().args(["add", "link"]).run();
    git().args(["commit", "-q", "-m", "add link"]).run();
    std::fs::remove_dir(&link)?;
    symlink_dir(r"c\d", &link)?;
    let repo = but_testsupport::open_repo(tmp.path())?;
    let specs =
        crate::utils::to_change_specs_all_hunks(&repo, but_core::diff::worktree_changes(&repo)?)?;
    assert_eq!(
        commit_and_read_link(&repo, specs)?,
        "c/d",
        "a changed link is committed by hunk, also with `/`"
    );
    Ok(())
}

#[test]
fn commit_above_commit() -> Result<()> {
    let (_tmp, graph, repo, mut _meta, _description, mut db) =
        writable_scenario("reword-three-commits", |_| {})?;
    let two_id = repo.rev_parse_single("two")?.detach();
    std::fs::write(
        repo.workdir_path("inserted-above-commit.txt")
            .expect("non-bare"),
        "inserted\n",
    )?;

    let mut ws = graph.into_workspace()?;
    let editor = Editor::create(&mut ws, &mut _meta, &repo, &mut db)?;
    let outcome = commit_create(
        editor,
        worktree_changes_as_specs(&repo)?,
        RelativeToRef::Commit(two_id),
        InsertSide::Above,
        "insert above commit",
        0,
        ChangeSource::Head,
        Conflicts::Reject,
    )?;

    assert!(outcome.rejected_specs.is_empty());
    let selector = outcome
        .commit_selector
        .expect("a selector for the new commit");
    let materialized = outcome.rebase.materialize(Default::default())?;
    let new_commit_id = materialized.lookup_pick(selector)?;

    let new_commit = repo.find_commit(new_commit_id)?;
    assert_eq!(new_commit.message_raw()?, "insert above commit");
    assert_eq!(
        new_commit.parent_ids().next().expect("one parent"),
        two_id,
        "new commit should be based on the target commit when inserted above"
    );
    let mut two_ref = repo.find_reference("two")?;
    assert_eq!(
        two_ref.peel_to_id()?,
        new_commit_id,
        "the two reference should now point to the inserted commit"
    );

    Ok(())
}

#[test]
fn commit_below_commit() -> Result<()> {
    let (_tmp, graph, repo, mut _meta, _description, mut db) =
        writable_scenario("reword-three-commits", |_| {})?;
    let one_id = repo.rev_parse_single("one")?.detach();
    let two_id = repo.rev_parse_single("two")?.detach();
    std::fs::write(
        repo.workdir_path("inserted-below-commit.txt")
            .expect("non-bare"),
        "inserted\n",
    )?;

    let mut ws = graph.into_workspace()?;
    let editor = Editor::create(&mut ws, &mut _meta, &repo, &mut db)?;
    let outcome = commit_create(
        editor,
        worktree_changes_as_specs(&repo)?,
        RelativeToRef::Commit(two_id),
        InsertSide::Below,
        "insert below commit",
        0,
        ChangeSource::Head,
        Conflicts::Reject,
    )?;

    assert!(outcome.rejected_specs.is_empty());
    let selector = outcome
        .commit_selector
        .expect("a selector for the new commit");
    let materialized = outcome.rebase.materialize(Default::default())?;
    let new_commit_id = materialized.lookup_pick(selector)?;

    let new_commit = repo.find_commit(new_commit_id)?;
    assert_eq!(new_commit.message_raw()?, "insert below commit");
    assert_eq!(
        new_commit.parent_ids().next().expect("one parent"),
        one_id,
        "new commit should be based on the target's first parent when inserted below"
    );

    Ok(())
}

#[test]
fn commit_above_reference() -> Result<()> {
    let (_tmp, graph, repo, mut _meta, _description, mut db) =
        writable_scenario("reword-three-commits", |_| {})?;
    let two_id = repo.rev_parse_single("two")?.detach();
    let reference = repo.find_reference("two")?;
    std::fs::write(
        repo.workdir_path("inserted-above-reference.txt")
            .expect("non-bare"),
        "inserted\n",
    )?;

    let mut ws = graph.into_workspace()?;
    let editor = Editor::create(&mut ws, &mut _meta, &repo, &mut db)?;
    let outcome = commit_create(
        editor,
        worktree_changes_as_specs(&repo)?,
        RelativeToRef::Reference(reference.name()),
        InsertSide::Above,
        "insert above reference",
        0,
        ChangeSource::Head,
        Conflicts::Reject,
    )?;

    assert!(outcome.rejected_specs.is_empty());
    let selector = outcome
        .commit_selector
        .expect("a selector for the new commit");
    let materialized = outcome.rebase.materialize(Default::default())?;
    let new_commit_id = materialized.lookup_pick(selector)?;

    let new_commit = repo.find_commit(new_commit_id)?;
    assert_eq!(new_commit.message_raw()?, "insert above reference");
    assert_eq!(
        new_commit.parent_ids().next().expect("one parent"),
        two_id,
        "new commit should be based on the referenced commit"
    );
    let mut two_ref = repo.find_reference("two")?;
    assert_eq!(
        two_ref.peel_to_id()?,
        two_id,
        "when inserting above a reference, the reference keeps pointing to the original commit"
    );

    Ok(())
}

#[test]
fn commit_below_merge_commit_uses_first_parent() -> Result<()> {
    let (_tmp, graph, repo, mut _meta, _description, mut db) =
        writable_scenario("merge-with-two-branches-line-offset", |_| {})?;
    let merge_id = repo.rev_parse_single("HEAD")?.detach();
    let merge_commit = repo.find_commit(merge_id)?;
    let first_parent_id = merge_commit
        .parent_ids()
        .next()
        .expect("merge commit has parent")
        .detach();
    std::fs::write(
        repo.workdir_path("inserted-below-merge.txt")
            .expect("non-bare"),
        "inserted\n",
    )?;

    let mut ws = graph.into_workspace()?;
    let editor = Editor::create(&mut ws, &mut _meta, &repo, &mut db)?;
    let outcome = commit_create(
        editor,
        worktree_changes_as_specs(&repo)?,
        RelativeToRef::Commit(merge_id),
        InsertSide::Below,
        "insert below merge",
        0,
        ChangeSource::Head,
        Conflicts::Reject,
    )?;

    assert!(outcome.rejected_specs.is_empty());
    let selector = outcome
        .commit_selector
        .expect("a selector for the new commit");
    let materialized = outcome.rebase.materialize(Default::default())?;
    let new_commit_id = materialized.lookup_pick(selector)?;

    let new_commit = repo.find_commit(new_commit_id)?;
    assert_eq!(new_commit.message_raw()?, "insert below merge");
    assert_eq!(
        new_commit.parent_ids().next().expect("has a parent"),
        first_parent_id,
        "for below merge commits, we base creation on first parent"
    );

    Ok(())
}

#[test]
fn commit_all_rejected_is_noop() -> Result<()> {
    let (_tmp, graph, repo, mut _meta, _description, mut db) =
        writable_scenario("reword-three-commits", |_| {})?;
    let two_id = repo.rev_parse_single("two")?.detach();
    let mut ws = graph.into_workspace()?;
    let editor = Editor::create(&mut ws, &mut _meta, &repo, &mut db)?;

    let outcome = commit_create(
        editor,
        vec![DiffSpec {
            previous_path: None,
            path: "does-not-exist".into(),
            hunk_headers: vec![],
        }],
        RelativeToRef::Commit(two_id),
        InsertSide::Above,
        "no-op commit",
        0,
        ChangeSource::Head,
        Conflicts::Reject,
    )?;

    assert!(
        outcome.commit_selector.is_none(),
        "no selector if there is no new commit"
    );
    assert_eq!(
        outcome.rejected_specs.len(),
        1,
        "the invalid spec should be rejected"
    );
    assert_eq!(outcome.rejected_specs[0].1.path, "does-not-exist");

    Ok(())
}

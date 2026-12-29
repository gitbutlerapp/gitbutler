//! Integration tests for `but uncommit` with multiple sources.
//!
//! Whole-commit sources may span commits, but committed-file sources in one
//! invocation must belong to the same commit.

use snapbox::str;

use crate::{
    command::util::{
        commit_two_files_as_two_hunks_each, status_json_with_files as status_json,
        uncommitted_contains_file,
    },
    utils::{CommandExt, Sandbox},
};

#[test]
fn rejects_unnamed_segment_as_source() {
    let env =
        Sandbox::init_scenario_with_target_and_default_settings("one-stack-anonymous-segment");
    env.setup_metadata(&["A"]);

    env.but("uncommit g0")
        .assert()
        .failure()
        .stdout_eq(str![])
        .stderr_eq(str![[r#"
Error: Cannot operate on anonymous branch 'g0'

Hint: Name it with `but reword g0` first! Note that the short ID is likely to change when the branch is named.

"#]]);
}

/// Return the committed-file CLI id (e.g. `e8:nk`) for `file_path` in the commit
/// at `commit_index` (newest-first) on `branch_name`.
fn committed_file_id_in_commit(
    status: &serde_json::Value,
    branch_name: &str,
    commit_index: usize,
    file_path: &str,
) -> Option<String> {
    status["stacks"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|stack| stack["branches"].as_array().unwrap())
        .find(|branch| branch["name"].as_str().unwrap() == branch_name)
        .and_then(|branch| branch["commits"].as_array())
        .and_then(|commits| commits.get(commit_index))
        .and_then(|commit| commit["changes"].as_array())
        .and_then(|changes| {
            changes.iter().find_map(|change| {
                (change["filePath"].as_str().unwrap() == file_path)
                    .then(|| change["cliId"].as_str().unwrap().to_string())
            })
        })
}

/// Read the contents of `file_path` as it exists in the commit named by
/// `revspec` (e.g. `A`, `A~1`). Returns `None` when the file is absent from that
/// commit's tree.
fn commit_file_content(env: &Sandbox, revspec: &str) -> Option<String> {
    let repo = env.open_repo();
    repo.rev_parse_single(revspec.as_bytes())
        .ok()
        .and_then(|object_id| object_id.object().ok())
        .map(|object| String::from_utf8_lossy(&object.data).into_owned())
}

/// Read the contents of a file in the working directory.
fn worktree_file_content(env: &Sandbox, path: &str) -> String {
    std::fs::read_to_string(env.projects_root().join(path)).expect("worktree file should exist")
}

#[test]
fn uncommit_different_files_from_the_same_commit() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("two-stacks");
    env.setup_metadata(&["A", "B"]);

    // A single commit on branch A introducing two files. The CLI groups both
    // committed-file ids into one source for that commit.
    env.file("c1.txt", "c1 content\n");
    env.file("c2.txt", "c2 content\n");
    env.but("commit -b A -m 'add c1 and c2'").assert().success();

    env.but("stf")
        .assert()
        .success()
        .stderr_eq(str![])
        .stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [A]
┊●   xkv add c1 and c2
┊│     xkv:l A c1.txt
┊│     xkv:w A c2.txt
┊●   tpm add A
┊│     tpm:t A A
├╯
┊
┊╭┄ h0 [B]
┊●   lrm add B
┊│     lrm:p A B
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);

    // Both files live in the same (newest) commit.
    let before = status_json(&env);
    let c1_id =
        committed_file_id_in_commit(&before, "A", 0, "c1.txt").expect("c1.txt committed-file id");
    let c2_id =
        committed_file_id_in_commit(&before, "A", 0, "c2.txt").expect("c2.txt committed-file id");

    assert_eq!(
        commit_file_content(&env, "A:c1.txt").as_deref(),
        Some("c1 content\n")
    );
    assert_eq!(
        commit_file_content(&env, "A:c2.txt").as_deref(),
        Some("c2 content\n")
    );

    // Uncommit both files from the one commit in a single call.
    env.but(format!("uncommit {c1_id} {c2_id}"))
        .assert()
        .success()
        .stderr_eq(str![])
        .stdout_eq(str![[r#"
Uncommitted from xkv

"#]]);

    env.but("stf")
        .assert()
        .success()
        .stderr_eq(str![])
        .stdout_eq(str![[r#"
╭┄ @ [uncommitted]
┊   ls A c1.txt
┊   wy A c2.txt
┊
┊╭┄ g0 [A]
┊●   xkv add c1 and c2 (no changes)
┊●   tpm add A
┊│     tpm:t A A
├╯
┊
┊╭┄ h0 [B]
┊●   lrm add B
┊│     lrm:p A B
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but diff` to see uncommitted changes and `but commit -b <branch> -m "message" <id>` to commit them

"#]]);

    let after = status_json(&env);
    assert!(uncommitted_contains_file(&after, "c1.txt"));
    assert!(uncommitted_contains_file(&after, "c2.txt"));

    // Both files were removed from the commit tree but remain in the worktree.
    assert_eq!(commit_file_content(&env, "A:c1.txt"), None);
    assert_eq!(commit_file_content(&env, "A:c2.txt"), None);
    assert_eq!(worktree_file_content(&env, "c1.txt"), "c1 content\n");
    assert_eq!(worktree_file_content(&env, "c2.txt"), "c2 content\n");
}

#[test]
fn uncommit_rejects_files_from_different_commits() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("two-stacks");
    env.setup_metadata(&["A", "B"]);

    env.file("c1.txt", "c1 content\n");
    env.but("commit -b A -m 'add c1'").assert().success();
    env.file("c2.txt", "c2 content\n");
    env.but("commit -b A -m 'add c2'").assert().success();

    let before = status_json(&env);
    let c2_id =
        committed_file_id_in_commit(&before, "A", 0, "c2.txt").expect("c2.txt committed-file id");
    let c1_id =
        committed_file_id_in_commit(&before, "A", 1, "c1.txt").expect("c1.txt committed-file id");

    env.but(format!("uncommit {c1_id} {c2_id}"))
        .assert()
        .failure()
        .stdout_eq(str![])
        .stderr_eq(str![[r#"
Error: All committed changes must come from the same commit. Found changes from [..] and [..]

"#]]);

    let after = status_json(&env);
    assert!(committed_file_id_in_commit(&after, "A", 0, "c2.txt").is_some());
    assert!(committed_file_id_in_commit(&after, "A", 1, "c1.txt").is_some());
    assert!(!uncommitted_contains_file(&after, "c1.txt"));
    assert!(!uncommitted_contains_file(&after, "c2.txt"));
}

#[test]
fn uncommit_command_on_commit() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("two-stacks");

    env.setup_metadata(&["A", "B"]);
    commit_two_files_as_two_hunks_each(&env, "A", "a.txt", "b.txt", "first commit");

    // Get the commit ID from status
    let status_output = env.but("status --json").allow_json().output().unwrap();
    let status_json: serde_json::Value = serde_json::from_slice(&status_output.stdout).unwrap();
    let commit_cli_id = status_json["stacks"][0]["branches"][0]["commits"][0]["cliId"]
        .as_str()
        .unwrap();

    // Test uncommit command
    env.but(format!("uncommit {commit_cli_id}"))
        .assert()
        .success();

    // Verify the files are now uncommitted
    env.but("status --json -f")
        .allow_json()
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
{
  "uncommittedChanges": [
    {
      "cliId": "nk",
      "filePath": "a.txt",
      "changeType": "added"
    },
    {
      "cliId": "pn",
      "filePath": "b.txt",
      "changeType": "added"
    }
  ],
  "stacks": [
    {
      "cliId": "i0",
      "assignedChanges": [],
      "branches": [
...

"#]]);
}

/// The refusal is bad input that names only the commits in the way, and its hint gets the user out.
#[test]
fn uncommit_refuses_a_commit_that_a_later_commit_depends_on() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("zero-stacks");
    env.setup_metadata(&[]);

    // These become `mot`, `lmk` and `vyr`: `lmk` depends on `mot`, and `vyr` depends on neither.
    env.file("file", "first\n");
    env.but("commit -m 'add file'").assert().success();
    env.file("file", "first\nsecond\n");
    env.but("commit -m 'change file'").assert().success();
    env.file("unrelated", "content\n");
    env.but("commit -m 'add unrelated'").assert().success();

    env.but("uncommit mot")
        .assert()
        .failure()
        .stdout_eq(str![])
        .stderr_eq(str![[r#"
Error: Cannot uncommit commits that would result in merge conflicts

Hint: Later commits depend on these changes. Run `but uncommit lmk` first, then retry

"#]]);

    env.but("uncommit lmk").assert().success();
    env.but("uncommit mot").assert().success();

    env.but("status")
        .assert()
        .success()
        .stdout_eq(str![[r#"
╭┄ @ [uncommitted]
┊   qs A file
┊
┊╭┄ br [a-branch-1] [HEAD]
┊●   vyr add unrelated
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but diff` to see uncommitted changes and `but commit -b <branch> -m "message" <id>` to commit them

"#]]);
}

/// Only an update merges such a file cleanly. Here, it would bring back what a commit replaced.
#[test]
fn uncommit_and_squash_refuse_conflicts_in_a_file_with_the_union_merge_driver() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("zero-stacks");
    env.setup_metadata(&[]);
    env.invoke_bash("mkdir -p .git/info && echo 'file merge=union' >.git/info/attributes");
    env.but("branch new branch").assert().success();
    for text in ["one", "two", "three"] {
        env.file("file", format!("{text}\n"));
        env.but(format!("commit -b branch -m {text} file"))
            .assert()
            .success();
    }
    let commits = env.invoke_git("log --format=%h -3 branch");
    let [three, two, one] = commits.lines().collect::<Vec<_>>()[..] else {
        panic!("{commits}")
    };

    env.but(format!("uncommit {two}"))
        .assert()
        .failure()
        .stderr_eq(str![[r#"
Error: Cannot uncommit commits that would result in merge conflicts

Hint: Later commits depend on these changes. Run `but uncommit lkq` first, then retry

"#]]);
    env.but(format!("squash {three} -t {one} -m squashed"))
        .assert()
        .failure()
        .stderr_eq(str![[r#"
Error: Cannot squash commits that would result in merge conflicts

Hint: Earlier commits change the same lines. To squash them along, run `but squash lkq rru -t omn`

"#]]);
}

/// A commit that was conflicted before the uncommit ran isn't a conflict the uncommit would cause.
#[test]
fn uncommit_ignores_a_commit_that_was_already_conflicted() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("zero-stacks");
    env.setup_metadata(&[]);

    // These become `mot` and `lmk` on one branch, and `tlm` on another.
    env.but("branch new conflicted").assert().success();
    env.file("file", "first\n");
    env.but("commit -b conflicted -m 'add file' file")
        .assert()
        .success();
    env.file("file", "first\nsecond\n");
    env.but("commit -b conflicted -m 'change file' file")
        .assert()
        .success();
    env.but("branch new other").assert().success();
    env.file("unrelated", "content\n");
    env.but("commit -b other -m 'add unrelated' unrelated")
        .assert()
        .success();
    env.but("move mot --above lmk").assert().success();

    env.but("uncommit tlm").assert().success();

    env.but("status")
        .assert()
        .success()
        .stdout_eq(str![[r#"
╭┄ @ [uncommitted]
┊   tt A unrelated
┊
┊╭┄ ot [other] (no commits)
├╯
┊
┊╭┄ co [conflicted]
┊●   mot add file
┊●   lmk change file (no changes) {conflicted}
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but diff` to see uncommitted changes and `but commit -b <branch> -m "message" <id>` to commit them

"#]]);
}

#[test]
fn uncommit_rejects_merged_upstream_commit() {
    let env =
        Sandbox::init_scenario_with_target_and_default_settings("upstream-integrated-with-updates");
    env.setup_metadata_at_target(&["A", "B"], "refs/heads/base");

    // `nyq` is branch A's commit, whose content already landed on origin/main.
    env.but("uncommit nyq")
        .env("NO_BG_TASKS", "1")
        .assert()
        .failure()
        .stdout_eq(snapbox::str![])
        .stderr_eq(snapbox::str![[r#"
Error: Commit 756ee31 is merged upstream

Hint: Most likely you want `but pull`, which updates the workspace and removes landed work. In rare cases `--allow-merged` can bypass this check

"#]]);
}

#[test]
fn retired_discard_flag_points_at_the_discard_command() {
    let env = Sandbox::empty();

    env.but("uncommit --discard ab")
        .assert()
        .failure()
        .stderr_eq(str![[r#"

note: the retired `but uncommit --discard` is now its own command:

    but discard ab

See `but discard --help` for details.
error: unexpected argument '--discard' found

  tip: to pass '--discard' as a value, use '-- --discard'

Usage: but uncommit [OPTIONS] <SOURCES>...

For more information, try '--help'.

"#]]);
}

#[test]
fn uncommit_branches() {
    let env = Sandbox::init_scenario_with_target_and_default_settings(
        "two-stacks-one-single-and-ready-to-mingle-one-double",
    );
    env.setup_metadata(&["A", "B", "C"]);

    env.but("status -f")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [A]
┊●   tpm add A
┊│     tpm:t A A
├╯
┊
┊╭┄ h0 [C]
┊●   xwn add C
┊│     xwn:w A C
┊│
┊├┄ i0 [B]
┊●   lrm add B
┊│     lrm:p A B
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);

    env.but("uncommit A B C")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
Uncommitted 'A', 'B', 'C'

"#]]);

    env.but("status -f")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted]
┊   tm A A
┊   pl A B
┊   wx A C
┊
┴ 0dc3733 (common base, main, origin/main, HEAD) 2000-01-02 add M

Hint: run `but branch new` to create a new branch to work on

"#]]);

    env.but("undo").assert().success();

    env.but("status -f")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [A]
┊●   tpm add A
┊│     tpm:t A A
├╯
┊
┊╭┄ h0 [C]
┊●   xwn add C
┊│     xwn:w A C
┊│
┊├┄ i0 [B]
┊●   lrm add B
┊│     lrm:p A B
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);
}

#[test]
fn uncommit_current_branch_in_single_branch_mode_is_undoable() {
    let env = Sandbox::open_with_default_settings("single-branch-mode");
    env.file("y.txt", "y\n");
    env.but("commit -b y -m 'add y'").assert().success();

    env.but("uncommit y").assert().success().stdout_eq(str![[r#"
Uncommitted 'y'

"#]]);

    // HEAD leaves the removed branch, and its changes stay in the worktree.
    env.but("status -f").assert().success().stdout_eq(str![[r#"
╭┄ @ [uncommitted]
┊   oq A y.txt
┊
┴ b1540e5 (common base, main, origin/main, HEAD) 2000-01-02 M

Hint: run `but branch new` to create a new branch to work on

"#]]);

    env.but("undo").assert().success();

    env.but("status -f").assert().success().stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [y] [HEAD]
┊●   xms add y
┊│     xms:o A y.txt
├╯
┊
┴ b1540e5 (common base, main, origin/main) 2000-01-02 M

Hint: run `but help` for all commands

"#]]);
}

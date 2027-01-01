use super::{
    push::{clone_of_empty_repo_with_commit, push_theirs},
    util::{
        add_dirty_detached_worktree, add_dirty_worktree, find_branch, status_json,
        status_json_with_files,
    },
};
use crate::utils::{CommandExt as _, Sandbox};

mod hooks;
mod unborn;

#[test]
fn without_an_author_says_how_to_set_one() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);
    env.file("new.txt", "content\n");

    env.but("commit -b A -m test")
        .env_remove("GIT_AUTHOR_NAME")
        .env_remove("GIT_AUTHOR_EMAIL")
        .assert()
        .failure()
        .stdout_eq(snapbox::str![])
        .stderr_eq(snapbox::str![[r#"
Error: Git doesn't know who the author is.

Hint: Set your name and email with `git config --global user.name "<name>"` and `git config --global user.email "<email>"`, then retry (an agent has to ask the user for them)

"#]]);
}

#[test]
fn rejects_unnamed_segment_as_target() {
    let env =
        Sandbox::init_scenario_with_target_and_default_settings("one-stack-anonymous-segment");
    env.setup_metadata(&["A"]);
    env.file("new.txt", "content\n");

    for command in [
        "commit -b g0 -m test",
        "commit -A g0 -m test",
        "commit -B g0 -m test",
    ] {
        env.but(command)
            .assert()
            .failure()
            .stdout_eq(snapbox::str![])
            .stderr_eq(snapbox::str![[r#"
Error: Cannot operate on anonymous branch 'g0'

Hint: Name it with `but reword g0` first! Note that the short ID is likely to change when the branch is named.

"#]]);
    }
}

#[test]
fn commits_a_dirty_file_on_a_new_branch_in_single_branch_mode() {
    let env = Sandbox::open_with_default_settings("one-fork");
    env.file("ad-hoc.txt", "content\n");

    env.but("status --files")
        .assert()
        .success()
        .stderr_eq(snapbox::str![])
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted]
┊   xt A ad-hoc.txt
┊
┊╭┄ ma [main] [HEAD]
┊●   nmy M (no changes)
├╯
┊
┴ e31e6ca (common base, origin/main) 2000-01-02 add init

Hint: run `but diff` to see uncommitted changes and `but commit -b <branch> -m "message" <id>` to commit them

"#]]);

    let diff = env
        .but("diff --json")
        .allow_json()
        .output()
        .expect("diff should succeed");
    let diff: serde_json::Value =
        serde_json::from_slice(&diff.stdout).expect("diff output should be JSON");
    let changes = diff["changes"]
        .as_array()
        .expect("diff.changes should be an array");
    assert_eq!(changes.len(), 1, "the dirty file should be the only change");
    assert_eq!(changes[0]["path"], "ad-hoc.txt");
    let change_id = changes[0]["id"]
        .as_str()
        .expect("the dirty file should have a CLI ID");

    env.but(format!(
        "commit -b feature -m 'add ad-hoc file' {change_id}"
    ))
    .assert()
    .success()
    .stderr_eq(snapbox::str![])
    .stdout_eq(snapbox::str![[r#"
Created commit wpv on new branch 'feature'

"#]]);

    env.but("status --files")
        .assert()
        .success()
        .stderr_eq(snapbox::str![])
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ at [feature] [HEAD]
┊●   wpv add ad-hoc file
┊│     wpv:x A ad-hoc.txt
┊│
┊├┄ ma [main]
┊●   nmy M (no changes)
├╯
┊
┴ e31e6ca (common base, origin/main) 2000-01-02 add init

Hint: run `but help` for all commands

"#]]);

    let status = status_json_with_files(&env);
    assert_eq!(
        status["uncommittedChanges"].as_array().map(Vec::len),
        Some(0),
        "the committed file should no longer be dirty"
    );
    let branch = find_branch(&status, "feature");
    assert_eq!(branch["commits"].as_array().map(Vec::len), Some(1));
    assert_eq!(branch["commits"][0]["changes"][0]["filePath"], "ad-hoc.txt");
    assert_eq!(
        env.invoke_git("symbolic-ref --short HEAD"),
        "feature",
        "creating the branch should check it out in single-branch mode"
    );
    assert_eq!(env.invoke_git("show feature:ad-hoc.txt"), "content");
    assert!(
        env.open_repo()
            .try_find_reference(but_core::WORKSPACE_REF_NAME)
            .unwrap()
            .is_none(),
        "the commit journey must remain outside managed workspace mode"
    );
}

#[test]
fn commits_on_the_checked_out_branch_in_single_branch_mode() {
    let env = Sandbox::open_with_default_settings("one-fork");
    let old_head = env.invoke_git("rev-parse HEAD");
    env.file("existing.txt", "content\n");

    env.but("status")
        .assert()
        .success()
        .stderr_eq(snapbox::str![])
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted]
┊   pr A existing.txt
┊
┊╭┄ ma [main] [HEAD]
┊●   nmy M (no changes)
├╯
┊
┴ e31e6ca (common base, origin/main) 2000-01-02 add init

Hint: run `but diff` to see uncommitted changes and `but commit -b <branch> -m "message" <id>` to commit them

"#]]);

    env.but("commit -m 'commit on main'")
        .assert()
        .success()
        .stderr_eq(snapbox::str![])
        .stdout_eq(snapbox::str![[r#"
Created commit woz on branch 'main'

"#]]);

    env.but("status")
        .assert()
        .success()
        .stderr_eq(snapbox::str![])
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ ma [main] [HEAD]
┊●   woz commit on main
┊●   nmy M (no changes)
├╯
┊
┴ e31e6ca (common base, origin/main) 2000-01-02 add init

Hint: run `but help` for all commands

"#]]);

    assert_eq!(
        env.invoke_git("symbolic-ref --short HEAD"),
        "main",
        "committing to the checked-out branch should keep it checked out"
    );
    assert_eq!(
        env.invoke_git("rev-parse HEAD^"),
        old_head,
        "the commit should advance the checked-out branch"
    );
    assert_eq!(env.invoke_git("show HEAD:existing.txt"), "content");
    assert!(
        env.open_repo()
            .try_find_reference(but_core::WORKSPACE_REF_NAME)
            .unwrap()
            .is_none(),
        "committing to an existing branch must not create a managed workspace"
    );
}

#[test]
fn commits_at_each_branch_in_an_existing_single_branch_stack() {
    let env = Sandbox::open_with_default_settings("one-fork");

    env.but("branch new middle").assert().success();
    env.but("commit --empty -b middle -m 'middle base'")
        .assert()
        .success();
    env.but("branch new top --above middle").assert().success();
    env.but("commit --empty -b top -m 'top base'")
        .assert()
        .success();

    env.file("bottom.txt", "bottom\n");
    env.but("status")
        .assert()
        .success()
        .stderr_eq(snapbox::str![])
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted]
┊   tk A bottom.txt
┊
┊╭┄ to [top] [HEAD]
┊●   tzq top base (no changes)
┊│
┊├┄ mi [middle]
┊●   lsm middle base (no changes)
┊│
┊├┄ ma [main]
┊●   nmy M (no changes)
├╯
┊
┴ e31e6ca (common base, origin/main) 2000-01-02 add init

Hint: run `but diff` to see uncommitted changes and `but commit -b <branch> -m "message" <id>` to commit them

"#]]);

    env.but("commit -b main -m 'bottom position'")
        .assert()
        .success();
    env.file("middle.txt", "middle\n");
    env.but("commit -b middle -m 'middle position'")
        .assert()
        .success();
    env.file("top.txt", "top\n");
    env.but("commit -b top -m 'top position'")
        .assert()
        .success();

    env.but("status")
        .assert()
        .success()
        .stderr_eq(snapbox::str![])
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ to [top] [HEAD]
┊●   tun top position
┊●   tzq top base (no changes)
┊│
┊├┄ mi [middle]
┊●   swr middle position
┊●   lsm middle base (no changes)
┊│
┊├┄ ma [main]
┊●   rtw bottom position
┊●   nmy M (no changes)
├╯
┊
┴ e31e6ca (common base, origin/main) 2000-01-02 add init

Hint: run `but help` for all commands

"#]]);

    assert_eq!(
        env.invoke_git("log --format=%s --reverse origin/main..top"),
        "M\nbottom position\nmiddle base\nmiddle position\ntop base\ntop position",
        "commits should remain ordered at the bottom, middle, and top branch positions"
    );
    assert_eq!(
        env.invoke_git("show -s --format=%s main"),
        "bottom position"
    );
    assert_eq!(
        env.invoke_git("show -s --format=%s middle"),
        "middle position"
    );
    assert_eq!(env.invoke_git("show -s --format=%s top"), "top position");
    assert_eq!(
        env.invoke_git("symbolic-ref --short HEAD"),
        "top",
        "committing lower in the stack should preserve the checked-out top branch"
    );
    assert!(
        env.open_repo()
            .try_find_reference(but_core::WORKSPACE_REF_NAME)
            .unwrap()
            .is_none(),
        "stacked commits must remain outside managed workspace mode"
    );
}

#[test]
fn no_message_nothing_to_commit() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);

    env.but("commit --no-message")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
Created commit orn on branch 'A'

"#]]);

    env.but("status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [A]
┊●   orn (no commit message) (no changes)
┊●   tpm add A
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);
}

#[test]
fn no_args_single_head_no_message_human_output() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);

    env.file("file.txt", "Some text");

    env.but("commit --no-message")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
Created commit ssv on branch 'A'

"#]]);

    env.but("status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [A]
┊●   ssv (no commit message)
┊●   tpm add A
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);
}

#[test]
fn agent_mutation_omits_status_unless_requested() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);
    env.file("file.txt", "Some text");

    let result = env.but("commit --no-message").as_agent().assert().success();
    let stdout = String::from_utf8_lossy(&result.get_output().stdout);

    assert!(stdout.contains("Created commit"));
    assert!(
        !stdout.contains("╭┄ @"),
        "agent mutations must omit workspace status by default"
    );
    assert!(
        !stdout.contains("commits are listed newest first"),
        "agent mutations must omit status hints by default"
    );

    env.file("other.txt", "Other text");
    let result = env
        .but("commit --no-message --status-after")
        .as_agent()
        .assert()
        .success();
    let stdout = String::from_utf8_lossy(&result.get_output().stdout);

    assert!(stdout.contains("Created commit"));
    assert!(
        stdout.contains("╭┄ @"),
        "explicit status opt-in must append workspace status"
    );
}

#[test]
fn human_mutation_can_request_status_after() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);
    env.file("file.txt", "Some text");

    let result = env
        .but("commit --no-message --status-after")
        .assert()
        .success();
    let stdout = String::from_utf8_lossy(&result.get_output().stdout);

    assert!(stdout.contains("Created commit"));
    assert!(
        stdout.contains("╭┄ @"),
        "human callers should be able to opt into workspace status"
    );
}

#[test]
fn agent_commit_json_uses_native_result_without_status_by_default() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);

    env.file("file.txt", "Some text");

    env.but("commit --no-message --json")
        .as_agent()
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
{
  "commitId": "ad3beae727eb9f82f063c32ccff084d97ad0fd5e",
  "changeId": "ssvtnomvyusxrxwspzwsqkssnkmsnylz",
  "branch": null
}

"#]]);
}

#[test]
fn non_agent_commit_json_uses_native_result() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);

    env.file("file.txt", "Some text");

    env.but("commit --no-message --json")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
{
  "commitId": "ad3beae727eb9f82f063c32ccff084d97ad0fd5e",
  "changeId": "ssvtnomvyusxrxwspzwsqkssnkmsnylz",
  "branch": null
}

"#]]);
}

#[test]
fn commit_json_before_subcommand_still_prints_json_and_teaches_the_new_position() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);

    env.file("file.txt", "Some text");

    env.but("--json commit --no-message")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
{
  "commitId": "ad3beae727eb9f82f063c32ccff084d97ad0fd5e",
  "changeId": "ssvtnomvyusxrxwspzwsqkssnkmsnylz",
  "branch": null
}

"#]])
        .stderr_eq(snapbox::str![[r#"

note: `--json` now goes after the subcommand, as in `but commit --json`. Placing it before the subcommand will stop working in a future release.

"#]]);
}

#[test]
fn commit_json_status_after_includes_committed_files() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);
    env.file("status-after.txt", "Some text");

    let output = env
        .but("commit --no-message --json --status-after")
        .allow_json()
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let output: serde_json::Value =
        serde_json::from_slice(&output).expect("commit output should be valid JSON");

    let result = output["result"]
        .as_object()
        .expect("status-after result should be an object");
    assert_eq!(result.len(), 3, "status-after must preserve result shape");
    assert!(result["commitId"].is_string());
    assert!(result["changeId"].is_string());
    assert!(result["branch"].is_null());
    assert_eq!(
        find_branch(&output["status"], "A")["commits"][0]["changes"][0]["filePath"],
        "status-after.txt",
        "status-after must include files from the new commit"
    );
    assert!(
        find_branch(&status_json(&env), "A")["commits"][0]["changes"].is_null(),
        "ordinary JSON status must omit commit files unless requested"
    );
}

#[test]
fn no_args_single_head_message_from_editor() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);

    // TODO: move this into Sandbox
    env.file("editor.sh", "printf 'commit from editor\\n' > \"$1\"\n");
    let editor_path = env.projects_root().join("editor.sh");
    let editor_command = format!("sh {}", editor_path.display());

    env.file("file.txt", "Some text");

    env.but("commit")
        .env("GIT_EDITOR", editor_command)
        .assert()
        .success();

    env.but("status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [A]
┊●   yqu commit from editor
┊●   tpm add A
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);
}

#[test]
fn agent_without_message_commits_with_empty_message_instead_of_editor() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);

    env.file("file.txt", "Some text");

    // Agents get no editor even if one is configured; a spawned editor would fail the test.
    env.but("commit")
        .as_agent()
        .env("GIT_EDITOR", "false")
        .assert()
        .success();

    env.but("status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [A]
┊●   ssv (no commit message)
┊●   tpm add A
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);
}

#[test]
fn json_without_message_commits_with_empty_message_instead_of_editor() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);

    env.file("file.txt", "Some text");

    // Same commit as `--no-message --json`: JSON runs get no editor even if one is configured.
    env.but("commit --json")
        .env("GIT_EDITOR", "false")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
{
  "commitId": "ad3beae727eb9f82f063c32ccff084d97ad0fd5e",
  "changeId": "ssvtnomvyusxrxwspzwsqkssnkmsnylz",
  "branch": null
}

"#]]);
}

#[test]
fn single_head_with_message() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);

    env.file("file.txt", "Some text");

    env.but("commit -m 'add file.txt'").assert().success();

    env.but("status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [A]
┊●   ssv add file.txt
┊●   tpm add A
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);
}

#[test]
fn can_repeat_message() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);

    env.file("file.txt", "Some text");

    env.but("commit -m 'add file.txt' -m 'with more' -m 'text lines'")
        .assert()
        .success();

    env.but("status -v")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [A]
┊● ssv author 2000-01-01 00:00:00 +0000 (sha 7d7d2c3)
┊│     add file.txt  with more  text lines
┊● tpm author 2000-01-01 00:00:00 +0000 (sha 9477ae7)
┊│     add A 
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);

    env.but("show ssv")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
Commit:    7d7d2c3983374b1e495bcd9c01693c2aa5452592
Change-ID: ssvtnomvyusxrxwspzwsqkssnkmsnylz
Author:    author <author@example.com>
Date:      2000-01-02 00:00:00 +0000 ([Y] ago)
Committer: committer <committer@example.com>

add file.txt

with more

text lines

Files changed:
  A file.txt

"#]]);
}

#[test]
fn editor_user_writes_no_message() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);

    env.file("editor.sh", "printf '' > \"$1\"\n");
    let editor_path = env.projects_root().join("editor.sh");
    let editor_command = format!("sh {}", editor_path.display());

    env.file("file.txt", "Some text");

    env.but("commit")
        .env("GIT_EDITOR", editor_command)
        .assert()
        .success();

    env.but("status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [A]
┊●   pvt (no commit message)
┊●   tpm add A
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);
}

#[test]
fn editor_fails() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);

    env.file("editor.sh", "false");
    let editor_path = env.projects_root().join("editor.sh");
    let editor_command = format!("sh {}", editor_path.display());

    env.file("file.txt", "Some text");

    env.but("commit")
        .env("GIT_EDITOR", editor_command)
        .assert()
        .failure()
        .stdout_eq(snapbox::str![""])
        .stderr_eq(snapbox::str![[r#"
Error: Editor exited with non-zero status

"#]]);
}

#[test]
fn create_commit_on_new_branch() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("zero-stacks");
    env.setup_metadata(&[]);

    env.file("file.txt", "Some text");

    env.but("commit --no-message").assert().success();

    env.but("status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ br [a-branch-1]
┊●   ssn (no commit message)
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);
}

#[test]
fn selective_commits_keep_the_on_disk_index_in_sync_with_head() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("selective-commits");
    env.setup_metadata(&["A"]);

    let original_data = "enough\nlines\nto\ncreate\nmultiple\nhunks\nwhen\nediting";
    // Start from a clean index rather than seeding the stale state ourselves.
    snapbox::assert_data_eq!(env.invoke_git("status --porcelain"), snapbox::str![]);

    env.file("file", format!("first hunk\n{original_data}\nlast hunk"));
    // Change the size too, so second-resolution index stats cannot hide this edit.
    env.file("second", "modified second file\n");
    // Split an existing dirty file across commits on a new parallel branch,
    // combining its remaining hunk with another file in the second commit.
    env.but("commit -b feature -m 'first hunk' qs:5")
        .assert()
        .success();
    // Only the selected hunk is committed, not the other dirty content.
    snapbox::assert_data_eq!(
        env.invoke_git("show feature:file"),
        snapbox::str![[r#"
first hunk
enough
lines
to
create
multiple
hunks
when
editing"#]]
    );
    snapbox::assert_data_eq!(
        env.invoke_git("show feature:second"),
        snapbox::str!["original second"]
    );
    env.but("commit -b feature -m 'remaining changes' qs:0 second")
        .assert()
        .success();

    env.but("status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
...
"#]]);
    env.but("diff")
        .assert()
        .success()
        .stdout_eq(snapbox::str![]);
    // A clean worktree relative to HEAD is not enough: a stale index can show
    // staged reversions and equal-and-opposite unstaged changes for these files.
    snapbox::assert_data_eq!(env.invoke_git("diff HEAD"), snapbox::str![]);
    snapbox::assert_data_eq!(env.invoke_git("status --porcelain"), snapbox::str![]);
}

#[test]
fn create_commit_on_user_provided_branch() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("zero-stacks");
    env.setup_metadata(&[]);

    env.file("first", "Some text");

    env.but("commit -m 'add first' -b file").assert().success();

    env.but("status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ fi [file]
┊●   xsz add first
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);

    env.file("second", "change file");

    env.but("commit -m 'add second' -b file").assert().success();

    env.but("status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ fi [file]
┊●   pzu add second
┊●   xsz add first
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);

    env.file("third", "change file");

    env.but("commit -m 'add third' -b other").assert().success();

    env.but("status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ ot [other]
┊●   xlz add third
├╯
┊
┊╭┄ fi [file]
┊●   pzu add second
┊●   xsz add first
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);

    env.file("fourth", "change file");

    env.but("commit -m 'add fourth' -b other")
        .assert()
        .success();

    env.but("status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ ot [other]
┊●   ruw add fourth
┊●   xlz add third
├╯
┊
┊╭┄ fi [file]
┊●   pzu add second
┊●   xsz add first
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);
}

#[test]
fn create_commit_on_new_branch_with_canned_name() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);

    env.file("file.txt", "Some text");

    env.but("commit -m 'add file.txt' -b").assert().success();

    env.but("status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ br [a-branch-1]
┊●   ssn add file.txt
├╯
┊
┊╭┄ g0 [A]
┊●   tpm add A
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);
}

#[test]
fn create_commit_on_branch_that_is_not_applied_fails() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("zero-stacks");
    env.setup_metadata(&[]);

    env.invoke_git("branch existing");

    env.file("first", "Some text");

    env.but("commit -m 'add first' -b existing")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: A branch named 'existing' exists but is not applied

Hint: Pick another name, or run `but apply existing` if you meant that branch

"#]]);
}

#[test]
fn create_commit_on_branch_with_invalid_name_suggests_a_valid_one() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("zero-stacks");
    env.setup_metadata(&[]);

    env.file("first", "Some text");

    env.but("commit -m 'add first' -b 'bad name'")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: Bad input 'bad name'

Invalid branch name

Hint: Try 'bad-name' instead

"#]]);
}

#[test]
fn create_commit_on_branch_with_name_that_cannot_be_created_says_what_to_do() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("zero-stacks");
    env.setup_metadata(&[]);
    env.invoke_git("update-ref refs/remotes/origin/taken main");
    env.invoke_git("branch fix");

    env.file("first", "Some text");

    env.but("commit -m 'add first' -b taken")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: A branch named 'taken' exists on remote 'origin'

Hint: Pick another name, or run `but apply origin/taken` if you meant that branch

"#]]);

    env.but("commit -m 'add first' -b fix/first")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: Branch name 'fix/first' collides with existing branch 'fix'

Hint: Pick another name

"#]]);
}

#[test]
fn bails_on_rejected_specs() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("zero-stacks");
    env.setup_metadata(&[]);

    env.file("first", "Some text");

    env.but("commit -m 'add first' -b foo").assert().success();

    env.file("first", "changes");

    env.but("commit -m 'add first' -b bar")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: Cannot commit: 1 change could not be applied:
  first
    line 1 depends on foo (xsz)

Hint: to apply these changes, create bar stacked on top of foo and try again:
  but branch new bar --above foo

"#]]);
}

/// An uncommitted change to `first`, which came from foo, with `bar` on a stack of its own.
fn change_building_on_foo() -> Sandbox {
    let env = Sandbox::init_scenario_with_target_and_default_settings("zero-stacks");
    env.setup_metadata(&[]);
    env.file("first", "Some text");
    env.but("commit -m 'add first' -b foo").assert().success();
    env.file("second", "Other text");
    env.but("commit -m 'add second' -b bar").assert().success();
    env.file("first", "changes");
    env
}

#[test]
fn commit_to_another_branch_suggests_stacking_it_and_naming_it_in_full() {
    let env = change_building_on_foo();

    env.but("commit -m change -b bar")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: Cannot commit: 1 change could not be applied:
  first
    line 1 depends on foo (xsz)

Hint: to apply these changes, stack bar on top of foo and try again with its full name — commits already on the branch move with it:
  but move bar --above foo

"#]]);

    // Running what it suggests lets the same commit through.
    env.but("move bar --above foo").assert().success();
    env.but("commit -m change -b bar").assert().success();
    snapbox::assert_data_eq!(env.invoke_git("status --porcelain"), snapbox::str![]);
}

#[test]
fn commit_from_a_linked_worktree_suggests_stacking_the_branch() {
    let env = change_building_on_foo();
    env.but("worktree new lane --above foo").assert().success();
    // Only the lane has a change, which builds on foo there.
    env.file("first", "Some text");
    let lane = env.linked_worktree_root("lane");
    std::fs::write(lane.join("first"), "from the lane").expect("the lane has foo's file");

    env.but("commit -m change -b bar")
        .current_dir(&lane)
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: Cannot commit: 1 change could not be applied:
  first
    conflicts with commits on foo (edits touch the same file)

Hint: to apply these changes, stack bar on top of foo and try again with its full name — commits already on the branch move with it:
  but move bar --above foo

"#]]);

    // Running what it suggests lets the same commit through.
    env.but("move bar --above foo").assert().success();
    env.but("commit -m change -b bar")
        .current_dir(&lane)
        .assert()
        .success();
}

#[test]
fn commit_from_a_linked_worktree_that_stacking_would_not_unblock_suggests_nothing() {
    let env = change_building_on_foo();
    env.file("first", "Some text");
    env.but("worktree new lane").assert().success();
    let lane = env.linked_worktree_root("lane");
    let write = |text| std::fs::write(lane.join("first"), text).expect("the lane is writable");
    write("one");
    env.but("commit -m one")
        .current_dir(&lane)
        .assert()
        .success();
    write("two");

    // It builds on the lane's own commit. That foo has the same file is a coincidence.
    env.but("commit -m change -b bar")
        .current_dir(&lane)
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: Cannot commit: 1 change could not be applied:
  first
    conflicts with commits on foo (edits touch the same file)

"#]]);
}

#[test]
fn commit_from_a_linked_worktree_suggests_stacking_only_out_of_the_way_of_its_changes() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("three-stacks");
    env.setup_metadata(&["A", "B"]);
    env.but("move B --above A").assert().success();
    env.but("worktree new lane --above B").assert().success();
    let lane = env.linked_worktree_root("lane");
    let file = std::fs::read_to_string(lane.join("file")).expect("the lane has the file");
    let (rest, _) = (file.trim_end().rsplit_once('\n')).expect("the file has several lines");
    let write = |text: String| std::fs::write(lane.join("file"), text).expect("it's writable");

    // It changes B's line, so A has to go on top of B. The lane then loses A's lines.
    write(format!("{rest}\nlane\n"));
    env.but("commit -m change -b A")
        .current_dir(&lane)
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: Cannot commit: 1 change could not be applied:
  file
    conflicts with commits on B (edits touch the same file)

Hint: to apply these changes, stack A on top of B and try again with its full name — commits already on the branch move with it:
  but move A --above B

"#]]);

    // With one of those changed as well, the lane would be left with a conflict.
    let (_, rest) = rest.split_once('\n').expect("the file has several lines");
    write(format!("lane\n{rest}\nlane\n"));
    env.but("commit -m change -b A")
        .current_dir(&lane)
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: Cannot commit: 1 change could not be applied:
  file
    conflicts with commits on B (edits touch the same file)

"#]]);
}

#[test]
fn commit_from_a_linked_worktree_suggests_no_stacking_that_is_in_place() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("three-stacks");
    env.setup_metadata(&["A", "B"]);
    env.but("move B --above A").assert().success();
    for edit in ["s/^55$/lane/", "s/^lane$/B/"] {
        env.invoke_bash(format!("sed '{edit}' file >changed && mv changed file"));
        env.but("commit -m edit -b B").assert().success();
    }
    env.but("worktree new lane").assert().success();

    // B has the lane's change as well, but then changes that line again.
    let lane = env.linked_worktree_root("lane");
    let file = std::fs::read_to_string(lane.join("file")).expect("the lane has the file");
    std::fs::write(lane.join("file"), file.replace("\n55\n", "\nlane\n")).expect("it's writable");
    env.but("commit -m change -b B")
        .current_dir(&lane)
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: Cannot commit: 1 change could not be applied:
  file
    conflicts with commits on A (edits touch the same file)

"#]]);
}

#[test]
fn commit_suggests_stacking_only_out_of_the_way_of_a_worktrees_uncommitted_changes() {
    let env = change_building_on_foo();
    env.but("worktree new lane --above bar").assert().success();
    let lane = env.linked_worktree_root("lane");
    let write = |name, text| std::fs::write(lane.join(name), text).expect("the lane is writable");

    write("unrelated", "lane");
    env.but("commit -m change -b bar")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: Cannot commit: 1 change could not be applied:
  first
    line 1 depends on foo (xsz)

Hint: to apply these changes, stack bar on top of foo and try again with its full name — commits already on the branch move with it:
  but move bar --above foo

"#]]);

    // On top of foo, the lane gets that file as well.
    write("first", "lane");
    env.but("commit -m change -b bar")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: Cannot commit: 1 change could not be applied:
  first
    line 1 depends on foo (xsz)

"#]]);

    // It gets foo's version first, even if amending bar then makes the lane's change below it.
    write("first", "changes");
    env.but("amend -t bar")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: Cannot amend: 1 change could not be applied:
  first
    line 1 depends on foo (xsz)

"#]]);
}

#[test]
fn commit_suggests_no_move_of_the_branch_a_worktree_has_checked_out() {
    let env = change_building_on_foo();
    env.but("worktree new lane").assert().success();

    // The worktree would be left without a branch.
    env.but("commit -m change -b lane")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: Cannot commit: 1 change could not be applied:
  first
    line 1 depends on foo (xsz)

"#]]);
}

#[test]
fn commit_suggesting_stacking_names_the_pushed_branches_it_rewrites() {
    let env = change_building_on_foo();
    env.but("worktree new lane --above bar").assert().success();
    let lane = env.linked_worktree_root("lane");
    std::fs::write(lane.join("third"), "lane").expect("the lane is writable");
    env.but("commit -m 'add third'")
        .current_dir(&lane)
        .assert()
        .success();
    env.invoke_bash("git update-ref refs/remotes/origin/bar bar");
    env.invoke_bash("git update-ref refs/remotes/origin/lane lane");

    env.but("commit -m change -b bar")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: Cannot commit: 1 change could not be applied:
  first
    line 1 depends on foo (xsz)

Hint: to apply these changes, stack bar on top of foo and try again with its full name — commits already on the branch move with it. This rewrites pushed commits on bar, lane:
  but move bar --above foo

"#]]);
}

#[test]
fn commit_of_files_building_on_two_branches_names_both_and_suggests_what_unblocks_it() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("three-stacks");
    env.setup_metadata(&["A", "B", "C"]);
    env.file("added", "one");
    env.but("commit -m 'add a file' -b added")
        .assert()
        .success();
    env.file("added", "two");
    env.invoke_bash("sed '1s/.*/first/' file >changed && mv changed file");

    env.but("commit -m change -b new")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: Cannot commit: 2 changes could not be applied:
  added
    line 1 depends on added (ywu)
  file
    line 1 depends on A (psr)

Hint: to apply these changes, stack the branches they depend on, with new on top, and try again:
  but move added --above A
  but branch new new --above added

"#]]);

    // Running what it suggests lets the same commit through.
    env.but("move added --above A").assert().success();
    env.but("branch new new --above added").assert().success();
    env.but("commit -m change -b new").assert().success();
    snapbox::assert_data_eq!(env.invoke_git("status --porcelain"), snapbox::str![]);
}

#[test]
fn commit_of_an_edit_and_a_rename_building_on_one_branch_suggests_stacking_on_it() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("three-stacks");
    env.setup_metadata(&["A", "B", "C"]);
    env.file("added", "one");
    env.file("moved", "text\n");
    env.but("commit -m 'add files' -b added").assert().success();
    env.file("added", "two");
    env.invoke_bash("mv moved renamed");

    env.but("commit -m change -b new")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: Cannot commit: 2 changes could not be applied:
  added
    line 1 depends on added (smv)
  renamed
    conflicts with commits on added (edits touch the same file)

Hint: to apply these changes, create new stacked on top of added and try again:
  but branch new new --above added

"#]]);

    env.but("branch new new --above added").assert().success();
    env.but("commit -m change -b new").assert().success();
    snapbox::assert_data_eq!(env.invoke_git("status --porcelain"), snapbox::str![]);
}

#[test]
fn commit_suggests_stacking_next_to_a_commit_that_is_conflicted_already() {
    let env = super::util::sandbox_with_conflicted_commit();
    env.file("first", "Some text");
    env.but("commit first -m 'add first' -b foo")
        .assert()
        .success();
    env.file("first", "changes");

    env.but("commit first -m change -b bar")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: Cannot commit: 1 change could not be applied:
  first
    line 1 depends on foo (ryx)

Hint: to apply these changes, create bar stacked on top of foo and try again:
  but branch new bar --above foo

"#]]);
}

/// Three applied stacks, and an uncommitted change to lines of `file` that came from A and B.
fn change_building_on_two_stacks() -> Sandbox {
    let env = Sandbox::init_scenario_with_target_and_default_settings("three-stacks");
    env.setup_metadata(&["A", "B", "C"]);
    env.invoke_bash("sed -e '1s/.*/first/' -e '$s/.*/last/' file >changed && mv changed file");
    env
}

#[test]
fn commit_building_on_several_stacks_suggests_moves_that_unblock_it() {
    let env = change_building_on_two_stacks();

    env.but("commit -b new -m change")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: Cannot commit: 1 change could not be applied:
  file
    line 1 depends on A (psr)
    line 41 depends on B (ynm)

Hint: to apply these changes, stack the branches they depend on, with new on top, and try again:
  but move A --above B
  but branch new new --above A

"#]]);

    // Running what it suggests lets the same commit through.
    env.but("move A --above B").assert().success();
    env.but("branch new new --above A").assert().success();
    env.but("commit -b new -m change").assert().success();
    snapbox::assert_data_eq!(env.invoke_git("status --porcelain"), snapbox::str![]);
}

#[test]
fn change_for_existing_branch_building_on_several_stacks_names_pushed_branches_it_rewrites() {
    let env = change_building_on_two_stacks();
    env.invoke_bash(
        "git update-ref refs/remotes/origin/A A && git update-ref refs/remotes/origin/B B",
    );

    // C goes on top of both. A stays where it is, so only B is rewritten on the remote.
    env.but("commit -b C -m change")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: Cannot commit: 1 change could not be applied:
  file
    line 1 depends on A (psr)
    line 41 depends on B (ynm)

Hint: to apply these changes, stack the branches they depend on, with C on top, and try again with its full name. This rewrites pushed commits on B:
  but move B --above A
  but move C --above B

"#]]);
    env.but("amend file -t C")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: Cannot amend: 1 change could not be applied:
  file
    line 1 depends on A (psr)
    line 41 depends on B (ynm)

Hint: to apply these changes, stack the branches they depend on, with C on top, and try again with zmt. This rewrites pushed commits on B:
  but move B --above A
  but move C --above B

"#]]);

    env.but("move B --above A").assert().success();
    env.but("move C --above B").assert().success();
    env.but("amend file -t zmt").assert().success();
    snapbox::assert_data_eq!(env.invoke_git("status --porcelain"), snapbox::str![]);
}

#[test]
fn commit_building_on_its_own_branch_and_another_suggests_stacking_on_the_other() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("three-stacks");
    env.setup_metadata(&["A", "B", "C"]);
    let edit = |line: &str| {
        let file = std::fs::read_to_string(env.projects_root().join("file")).unwrap();
        env.file("file", file.replace(line, &format!("changed {line}")));
    };
    env.but("branch new above-a --above A").assert().success();
    edit("54\n");
    env.but("commit -b B -m 'Change 54'").assert().success();
    edit("56\n");
    env.but("commit -b above-a -m 'Change 56'")
        .assert()
        .success();

    // One hunk, with a line that B changed and one next to the line above-a changed.
    edit("54\n");
    edit("55\n");
    env.but("commit -b above-a -m change")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: Cannot commit: 1 change could not be applied:
  file
    lines 15–16 depends on B (nvm)
    lines 15–16 depends on above-a (zzy)

Hint: to apply these changes, stack above-a on top of B and try again with its full name — commits already on the branch move with it:
  but move above-a --above B

"#]]);

    env.but("amend file -t above-a")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: Cannot amend: 1 change could not be applied:
  file
    lines 15–16 depends on B (nvm)
    lines 15–16 depends on above-a (zzy)

Hint: to apply these changes, stack above-a on top of B and try again with zzy — commits already on the branch move with it:
  but move above-a --above B

"#]]);

    env.but("move above-a --above B").assert().success();
    env.but("commit -b above-a -m change").assert().success();
    snapbox::assert_data_eq!(env.invoke_git("status --porcelain"), snapbox::str![]);
}

/// Merging can see an entry removed from a list of similar ones a few lines away from where the diff
/// shows it.
#[test]
fn commit_names_the_lines_that_the_diff_shows() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("three-stacks");
    env.setup_metadata(&["A", "B", "C"]);
    let file = std::fs::read_to_string(env.projects_root().join("file")).unwrap();
    let list_below_55 = |names: &[&str]| {
        let entries: String = (names.iter())
            .map(|name| format!("{{\n  port: 80\n  name: {name}\n}}\n"))
            .collect();
        env.file("file", file.replace("55\n", &format!("55\n{entries}")));
    };
    list_below_55(&["a", "b", "c"]);
    env.but("commit -b B -m 'List servers'").assert().success();
    list_below_55(&["a", "c"]);

    snapbox::assert_data_eq!(
        env.invoke_git("diff --unified=0 gitbutler/workspace -- file"),
        snapbox::str![[r#"
diff --git a/file b/file
index 775333e..8cc5ec0 100644
--- a/file
+++ b/file
@@ -21,4 +20,0 @@
-{
-  port: 80
-  name: b
-}
"#]]
    );
    env.but("commit -b A -m change")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: Cannot commit: 1 change could not be applied:
  file
    around line 21 depends on B (mup)

Hint: to apply these changes, stack A on top of B and try again with its full name — commits already on the branch move with it:
  but move A --above B

"#]]);
}

#[test]
fn commit_building_on_several_stacks_suggests_moves_out_of_the_way_of_a_worktree() {
    let env = change_building_on_two_stacks();
    env.but("worktree new lane --above A").assert().success();
    let lane = env.linked_worktree_root("lane");
    std::fs::write(lane.join("file"), "lane").expect("the lane is writable");

    // A would move otherwise, and what the lane changes with it.
    env.but("commit -b new -m change")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: Cannot commit: 1 change could not be applied:
  file
    line 1 depends on A (psr)
    line 41 depends on B (ynm)

Hint: to apply these changes, stack the branches they depend on, with new on top, and try again:
  but move B --above A
  but branch new new --above B

"#]]);
}

#[test]
fn commit_that_stacking_would_not_unblock_suggests_no_moves() {
    let env = change_building_on_two_stacks();

    // Below A's commit, it is still without the line it changes.
    env.but("commit --below psr -m change")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: Cannot commit: 1 change could not be applied:
  file
    line 1 depends on A (psr)
    line 41 depends on B (ynm)

"#]]);
}

#[test]
fn commit_building_on_stacks_of_several_branches_suggests_no_moves() {
    let env = change_building_on_two_stacks();
    env.but("branch new above-a --above A").assert().success();
    env.but("branch new above-b --above B").assert().success();

    // Moving a stack one branch at a time can leave conflicts, so no commands are suggested.
    env.but("commit -b new -m change")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: Cannot commit: 1 change could not be applied:
  file
    line 1 depends on A (psr)
    line 41 depends on B (ynm)

"#]]);
}

#[test]
fn commit_bordering_lines_of_several_stacks_suggests_moves() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("three-stacks");
    env.setup_metadata(&["A", "B", "C"]);
    env.invoke_bash("sed 's/^52$/D/' file >changed && mv changed file");
    env.but("commit -b D -m D").assert().success();
    env.invoke_bash("sed 's/^58$/E/' file >changed && mv changed file");
    env.but("commit -b E -m E").assert().success();
    env.invoke_bash("awk '{ print } /^[DE]$/ { print \"new\" }' file >changed && mv changed file");

    // A and B changed the file too, but not next to these lines.
    env.but("commit -b new -m change")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: Cannot commit: 1 change could not be applied:
  file
    line 14 depends on D (kzp)
    line 21 depends on E (mnl)

Hint: to apply these changes, stack the branches they depend on, with new on top, and try again:
  but move D --above E
  but branch new new --above D

"#]]);
}

#[test]
fn rejected_specs_on_an_unnamed_new_branch_suggest_no_branch() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("zero-stacks");
    env.setup_metadata(&[]);

    env.file("first", "Some text");

    env.but("commit -m 'add first' -b foo").assert().success();

    env.file("first", "changes");

    // The made-up name the new branch would have had went with the rollback, so no command
    // can name it.
    env.but("commit -b -m 'add first'")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: Cannot commit: 1 change could not be applied:
  first
    line 1 depends on foo (xsz)

"#]]);
}

#[test]
fn commit_switch_with_head_detached_is_refused_and_keeps_the_changes() {
    let env = Sandbox::open_with_default_settings("single-branch-mode");
    env.file("first", "Some text\n");
    env.but("commit -b foo -m 'add first'").assert().success();
    env.invoke_git("checkout --detach");
    env.file("first", "changes\n");
    env.file("new.txt", "new content\n");

    // Without a branch checked out there's no workspace to set up, nor the checkpoint that
    // takes a failed switch back, so it doesn't start.
    env.but("commit --switch -b bar -m test sy")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: --switch needs a branch checked out (HEAD is detached)

"#]]);

    // No bar is made.
    snapbox::assert_data_eq!(env.invoke_git("branch --list bar"), snapbox::str![]);
    // Both changes stay uncommitted.
    snapbox::assert_data_eq!(
        env.invoke_git("status --porcelain"),
        snapbox::str![[r#"
M first
?? new.txt
"#]]
    );
}

#[test]
fn failed_commit_switch_preserves_selected_changes_in_single_branch_mode() {
    let env = Sandbox::open_with_default_settings("single-branch-mode");
    env.file("first", "Some text\n");
    env.but("commit -b foo -m 'add first'").assert().success();
    env.file("first", "changes\n");
    env.file("new.txt", "new content\n");

    // sy selects only new.txt; the modification to foo's file blocks checkout.
    env.but("commit --switch -b bar -m test sy")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: Uncommitted files would be overwritten by checkout: "first"

Hint: Run `but commit -b <branch> <file>` to keep those files or `but discard <file>` to drop them, then retry

"#]]);

    // Both the selected addition and the unselected modification must survive failure.
    env.but("diff")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
──────────────╮
 lz:7 M first │
──────────────╯

@@ -1,1 +1,1 @@
───────────────
1 ┊   │ -Some text
  ┊ 1 │ +changes

────────────────╮
 sy:a A new.txt │
────────────────╯

@@ -1,0 +1,1 @@
───────────────
  ┊ 1 │ +new content

"#]]);

    // Both files remain uncommitted on foo, without a new bar branch.
    env.but("status -f").assert().success().stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted]
┊   lz M first
┊   sy A new.txt
┊
┊╭┄ fo [foo] [HEAD]
┊●   ppu add first
┊│     ppu:l A first
├╯
┊
┴ b1540e5 (common base, main, origin/main) 2000-01-02 M

Hint: run `but diff` to see uncommitted changes and `but commit -b <branch> -m "message" <id>` to commit them

"#]]);
    // HEAD and foo's commit remain unchanged; no workspace or bar ref was left behind.
    snapbox::assert_data_eq!(
        env.git_log(),
        snapbox::str![[r#"
* 4db633b (HEAD -> foo) add first
* b1540e5 (origin/main, origin/HEAD, main, gitbutler/target) M
* e31e6ca add init

"#]]
    );
}

#[test]
fn failed_commit_switch_preserves_selected_changes_in_workspace_mode() {
    let env = Sandbox::open_with_default_settings("single-branch-mode");
    env.file("first", "Some text\n");
    env.but("commit -b foo -m 'add first'").assert().success();
    env.but("branch new other").assert().success();
    env.file("first", "changes\n");
    env.file("new.txt", "new content\n");

    // sy selects only new.txt; the modification to foo's file blocks checkout.
    env.but("commit --switch -b bar -m test sy")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: Uncommitted files would be overwritten by checkout: "first"

Hint: Run `but commit -b <branch> <file>` to keep those files or `but discard <file>` to drop them, then retry

"#]]);

    // Rollback must restore selected content even when starting in a managed workspace.
    env.but("diff")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
──────────────╮
 lz:7 M first │
──────────────╯

@@ -1,1 +1,1 @@
───────────────
1 ┊   │ -Some text
  ┊ 1 │ +changes

────────────────╮
 sy:a A new.txt │
────────────────╯

@@ -1,0 +1,1 @@
───────────────
  ┊ 1 │ +new content

"#]]);

    // The original workspace still has both branches and both uncommitted files.
    env.but("status -f").assert().success().stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted]
┊   lz M first
┊   sy A new.txt
┊
┊╭┄ ot [other] (no commits)
├╯
┊
┊╭┄ fo [foo]
┊●   ppu add first
┊│     ppu:l A first
├╯
┊
┴ b1540e5 (common base, main, origin/main) 2000-01-02 M

Hint: run `but diff` to see uncommitted changes and `but commit -b <branch> -m "message" <id>` to commit them

"#]]);
    // HEAD stays on the original workspace commit; bar must not survive the failure.
    snapbox::assert_data_eq!(
        env.git_log(),
        snapbox::str![[r#"
*   8267892 (HEAD -> gitbutler/workspace) GitButler Workspace Commit
|/  
| * 4db633b (foo) add first
|/  
* b1540e5 (origin/main, origin/HEAD, other, main, gitbutler/target) M
* e31e6ca add init

"#]]
    );
}

#[test]
fn failed_commit_switch_to_existing_branch_rolls_back_materialization() {
    let env = Sandbox::open_with_default_settings("single-branch-mode");
    env.file("first", "Some text\n");
    env.but("commit -b foo -m 'add first'").assert().success();
    env.but("branch new other").assert().success();
    env.file("first", "changes\n");
    env.file("new.txt", "new content\n");

    // sy selects new.txt, but the remaining modification prevents switching to other.
    env.but("commit --switch -b other -m test sy")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: Uncommitted files would be overwritten by checkout: "first"

Hint: Run `but commit -b <branch> <file>` to keep those files or `but discard <file>` to drop them, then retry

"#]]);

    // Both the selected addition and the unselected modification must survive failure.
    env.but("diff")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
──────────────╮
 lz:7 M first │
──────────────╯

@@ -1,1 +1,1 @@
───────────────
1 ┊   │ -Some text
  ┊ 1 │ +changes

────────────────╮
 sy:a A new.txt │
────────────────╯

@@ -1,0 +1,1 @@
───────────────
  ┊ 1 │ +new content

"#]]);
    // The existing destination stays empty, and both files remain uncommitted.
    env.but("status -f").assert().success().stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted]
┊   lz M first
┊   sy A new.txt
┊
┊╭┄ ot [other] (no commits)
├╯
┊
┊╭┄ fo [foo]
┊●   ppu add first
┊│     ppu:l A first
├╯
┊
┴ b1540e5 (common base, main, origin/main) 2000-01-02 M

Hint: run `but diff` to see uncommitted changes and `but commit -b <branch> -m "message" <id>` to commit them

"#]]);
    // Both the workspace commit and the existing destination ref must be restored.
    snapbox::assert_data_eq!(
        env.git_log(),
        snapbox::str![[r#"
*   8267892 (HEAD -> gitbutler/workspace) GitButler Workspace Commit
|/  
| * 4db633b (foo) add first
|/  
* b1540e5 (origin/main, origin/HEAD, other, main, gitbutler/target) M
* e31e6ca add init

"#]]
    );
}

#[test]
fn failed_commit_switch_restores_ad_hoc_stack_refs() {
    let env = Sandbox::open_with_default_settings("single-branch-mode");
    env.but("branch new bottom").assert().success();
    env.but("commit --empty -m bottom").assert().success();
    env.but("branch new middle --above bottom")
        .assert()
        .success();
    env.but("commit --empty -m middle").assert().success();
    env.but("branch new top --above middle").assert().success();
    env.file("first.txt", "original\n");
    env.but("commit -m 'add first'").assert().success();
    env.file("first.txt", "modified\n");
    env.file("new.txt", "new content\n");

    // sy selects new.txt; first.txt exists only on top and prevents checkout of bottom.
    env.but("commit --switch -b bottom -m test sy")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: Uncommitted files would be overwritten by checkout: "first.txt"

Hint: Run `but commit -b <branch> <file>` to keep those files or `but discard <file>` to drop them, then retry

"#]]);

    // Both the selected addition and the modification that blocked checkout survive.
    env.but("diff")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
──────────────────╮
 zo:f M first.txt │
──────────────────╯

@@ -1,1 +1,1 @@
───────────────
1 ┊   │ -original
  ┊ 1 │ +modified

────────────────╮
 sy:a A new.txt │
────────────────╯

@@ -1,0 +1,1 @@
───────────────
  ┊ 1 │ +new content

"#]]);
    // All three branches still form the original stack, without the rejected commit.
    env.but("status -f").assert().success().stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted]
┊   zo M first.txt
┊   sy A new.txt
┊
┊╭┄ to [top] [HEAD]
┊●   muz add first
┊│     muz:z A first.txt
┊│
┊├┄ mi [middle]
┊●   xpx middle (no changes)
┊│
┊├┄ bo [bottom]
┊●   lsm bottom (no changes)
├╯
┊
┴ b1540e5 (common base, main, origin/main) 2000-01-02 M

Hint: run `but diff` to see uncommitted changes and `but commit -b <branch> -m "message" <id>` to commit them

"#]]);
    // Every ref, including middle, returns to its original commit; no workspace exists.
    snapbox::assert_data_eq!(
        env.git_log(),
        snapbox::str![[r#"
* d607d72 (HEAD -> top) add first
* beaf835 (middle) middle
* 119880a (bottom) bottom
* b1540e5 (origin/main, origin/HEAD, main, gitbutler/target) M
* e31e6ca add init

"#]]
    );
}

#[test]
fn single_branch_rejected_commit_removes_new_workspace() {
    let env = Sandbox::open_with_default_settings("single-branch-mode");
    env.file("first", "Some text\n");
    env.but("commit -b foo -m 'add first'").assert().success();

    env.file("first", "changes\n");
    // Editing a file introduced on foo cannot be committed to an independent bar branch.
    env.but("commit -b bar -m change")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: Cannot commit: 1 change could not be applied:
  first
    line 1 depends on foo (ppu)

Hint: to apply these changes, create bar stacked on top of foo and try again:
  but branch new bar --above foo

"#]]);

    // The rejected change remains uncommitted on foo; bar was not added to the workspace.
    env.but("status -f").assert().success().stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted]
┊   lz M first
┊
┊╭┄ fo [foo] [HEAD]
┊●   ppu add first
┊│     ppu:l A first
├╯
┊
┴ b1540e5 (common base, main, origin/main) 2000-01-02 M

Hint: run `but diff` to see uncommitted changes and `but commit -b <branch> -m "message" <id>` to commit them

"#]]);

    // No workspace or destination branch remains, and foo is still checked out.
    snapbox::assert_data_eq!(
        env.git_log(),
        snapbox::str![[r#"
* 4db633b (HEAD -> foo) add first
* b1540e5 (origin/main, origin/HEAD, main, gitbutler/target) M
* e31e6ca add init

"#]]
    );
}

#[test]
fn single_branch_rejected_commit_preserves_existing_workspace() {
    let env = Sandbox::open_with_default_settings("single-branch-mode");
    env.file("first", "Some text\n");
    env.but("commit -b foo -m 'add first'").assert().success();
    env.but("branch new other").assert().success();
    env.invoke_git("checkout foo");

    env.file("first", "changes\n");
    // Reusing an existing workspace must still reject the cross-branch dependency.
    env.but("commit -b bar -m change")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: Cannot commit: 1 change could not be applied:
  first
    line 1 depends on foo (ppu)

Hint: to apply these changes, create bar stacked on top of foo and try again:
  but branch new bar --above foo

"#]]);

    // We remain in single-branch mode on foo with the rejected change still uncommitted.
    env.but("status -f").assert().success().stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted]
┊   lz M first
┊
┊╭┄ fo [foo] [HEAD]
┊●   ppu add first
┊│     ppu:l A first
├╯
┊
┴ b1540e5 (common base, main, origin/main) 2000-01-02 M

Hint: run `but diff` to see uncommitted changes and `but commit -b <branch> -m "message" <id>` to commit them

"#]]);

    // The old workspace survives unchanged, but HEAD stays on foo.
    snapbox::assert_data_eq!(
        env.git_log(),
        snapbox::str![[r#"
*   8267892 (gitbutler/workspace) GitButler Workspace Commit
|/  
| * 4db633b (HEAD -> foo) add first
|/  
* b1540e5 (origin/main, origin/HEAD, other, main, gitbutler/target) M
* e31e6ca add init

"#]]
    );
}

#[test]
fn rejected_commit_below_branch_preserves_requested_branch_name() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("zero-stacks");
    env.setup_metadata(&[]);

    env.file("first", "Some text");
    env.but("commit -m 'add first' -b foo").assert().success();
    env.file("first", "changes");

    // The rejected insertion must retain the explicit name in the recovery hint.
    env.but("commit -m 'change first' --below foo --branch bar")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: Cannot commit: 1 change could not be applied:
  first
    line 1 depends on foo (xsz)

Hint: to apply these changes, create bar stacked on top of foo and try again without --above or --below:
  but branch new bar --above foo

"#]]);

    // Running what it suggests lets the change through.
    env.but("branch new bar --above foo").assert().success();
    env.but("commit -m 'change first' -b bar")
        .assert()
        .success();
}

#[test]
fn newly_created_branches_are_included_in_json_output() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("zero-stacks");
    env.setup_metadata(&[]);

    env.file("first", "Some text");

    env.but("commit -m 'add first' -b foo --json")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
{
  "commitId": "8c943b731b5fd0ef35713335f5bf3eefd72438b7",
  "changeId": "xszxqqqtxkpszmvzupomruxpmqspsplz",
  "branch": "foo"
}

"#]]);
}

#[test]
fn empty_flag_to_force_empty_commit_when_changes_exist() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("zero-stacks");

    env.file(
        "changes",
        "Some changes that will not be included in commit",
    );

    env.but("commit -m 'empty commit despite changes in worktree' --empty")
        .assert()
        .success();

    env.but("status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted]
┊   vq A changes
┊
┊╭┄ br [a-branch-1]
┊●   tqv empty commit despite changes in worktree (no changes)
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but diff` to see uncommitted changes and `but commit -b <branch> -m "message" <id>` to commit them

"#]]);
}

#[test]
fn empty_commit_ignores_metadata_for_missing_branch() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("zero-stacks");
    env.setup_metadata(&["A"]);

    env.but("commit -m 'empty commit' --empty")
        .assert()
        .success();

    assert!(
        env.open_repo()
            .try_find_reference("refs/heads/A")
            .expect("reference lookup succeeds")
            .is_none(),
        "oplog preparation must not recreate a branch from stale metadata"
    );
}

#[test]
fn commit_empty_above_commit() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack-two-commits");
    env.setup_metadata(&["A"]);

    env.but("status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [A]
┊●   ywx add second
┊●   zll add first
├╯
┊
┴ 1bbc04b (common base, main, origin/main) 2000-01-02 add Base

Hint: run `but help` for all commands

"#]]);

    env.but("commit --no-message --above zll")
        .assert()
        .success();

    env.but("status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [A]
┊●   ywx add second
┊●   wmr (no commit message) (no changes)
┊●   zll add first
├╯
┊
┴ 1bbc04b (common base, main, origin/main) 2000-01-02 add Base

Hint: run `but help` for all commands

"#]]);
}

#[test]
fn commit_empty_below_commit() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack-two-commits");
    env.setup_metadata(&["A"]);

    env.but("status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [A]
┊●   ywx add second
┊●   zll add first
├╯
┊
┴ 1bbc04b (common base, main, origin/main) 2000-01-02 add Base

Hint: run `but help` for all commands

"#]]);

    env.but("commit --no-message --below zll")
        .assert()
        .success();

    env.but("status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [A]
┊●   ywx add second
┊●   zll add first
┊●   vlt (no commit message) (no changes)
├╯
┊
┴ 1bbc04b (common base, main, origin/main) 2000-01-02 add Base

Hint: run `but help` for all commands

"#]]);
}

#[test]
fn commit_above_commit() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack-two-commits");
    env.setup_metadata(&["A"]);

    env.file("file.txt", "Some changes");

    env.but("status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted]
┊   uv A file.txt
┊
┊╭┄ g0 [A]
┊●   ywx add second
┊●   zll add first
├╯
┊
┴ 1bbc04b (common base, main, origin/main) 2000-01-02 add Base

Hint: run `but diff` to see uncommitted changes and `but commit -b <branch> -m "message" <id>` to commit them

"#]]);

    env.but("commit -m 'add file.txt' --above zll")
        .assert()
        .success();

    env.but("status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [A]
┊●   ywx add second
┊●   nzt add file.txt
┊●   zll add first
├╯
┊
┴ 1bbc04b (common base, main, origin/main) 2000-01-02 add Base

Hint: run `but help` for all commands

"#]]);
}

#[test]
fn commit_above_branch() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);

    env.file("file.txt", "Some changes");

    env.but("status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted]
┊   uv A file.txt
┊
┊╭┄ g0 [A]
┊●   tpm add A
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but diff` to see uncommitted changes and `but commit -b <branch> -m "message" <id>` to commit them

"#]]);

    env.but("commit -m 'add file.txt' --above g0")
        .assert()
        .success();

    env.but("status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ br [a-branch-1]
┊●   zwq add file.txt
┊│
┊├┄ g0 [A]
┊●   tpm add A
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);
}

#[test]
fn commit_below_commit() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack-two-commits");
    env.setup_metadata(&["A"]);

    env.file("file.txt", "Some changes");

    env.but("status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted]
┊   uv A file.txt
┊
┊╭┄ g0 [A]
┊●   ywx add second
┊●   zll add first
├╯
┊
┴ 1bbc04b (common base, main, origin/main) 2000-01-02 add Base

Hint: run `but diff` to see uncommitted changes and `but commit -b <branch> -m "message" <id>` to commit them

"#]]);

    env.but("commit -m 'add file.txt' --below zll")
        .assert()
        .success();

    env.but("status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [A]
┊●   ywx add second
┊●   zll add first
┊●   xkx add file.txt
├╯
┊
┴ 1bbc04b (common base, main, origin/main) 2000-01-02 add Base

Hint: run `but help` for all commands

"#]]);
}

#[test]
fn commit_below_branch() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);

    env.file("file.txt", "Some changes");

    env.but("status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted]
┊   uv A file.txt
┊
┊╭┄ g0 [A]
┊●   tpm add A
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but diff` to see uncommitted changes and `but commit -b <branch> -m "message" <id>` to commit them

"#]]);

    env.but("commit -m 'add file.txt' --below g0")
        .assert()
        .success();

    env.but("status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [A]
┊●   tpm add A
┊│
┊├┄ br [a-branch-1]
┊●   xvw add file.txt
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);
}

#[test]
fn commit_below_branch_with_multiple_commits_treats_branch_as_bucket() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack-two-commits");
    env.setup_metadata(&["A"]);

    env.file("file.txt", "Some changes");

    env.but("status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted]
┊   uv A file.txt
┊
┊╭┄ g0 [A]
┊●   ywx add second
┊●   zll add first
├╯
┊
┴ 1bbc04b (common base, main, origin/main) 2000-01-02 add Base

Hint: run `but diff` to see uncommitted changes and `but commit -b <branch> -m "message" <id>` to commit them

"#]]);

    env.but("commit -m 'add file.txt' --below g0")
        .assert()
        .success();

    env.but("status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [A]
┊●   ywx add second
┊●   zll add first
┊│
┊├┄ br [a-branch-1]
┊●   xkx add file.txt
├╯
┊
┴ 1bbc04b (common base, main, origin/main) 2000-01-02 add Base

Hint: run `but help` for all commands

"#]]);
}

#[test]
fn commit_above_refuses_on_conflicts() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack-two-commits");
    env.setup_metadata(&["A"]);

    env.but("status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [A]
┊●   ywx add second
┊●   zll add first
├╯
┊
┴ 1bbc04b (common base, main, origin/main) 2000-01-02 add Base

Hint: run `but help` for all commands

"#]]);

    env.file("second", "Conflicting with commit 9ac4652");

    env.but("commit -m 'add second' --above zll")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: Cannot commit: 1 change could not be applied:
  second
    line 1 depends on A (ywx)

"#]]);
}

#[test]
fn commit_below_refuses_on_conflicts() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack-two-commits");
    env.setup_metadata(&["A"]);

    env.but("status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [A]
┊●   ywx add second
┊●   zll add first
├╯
┊
┴ 1bbc04b (common base, main, origin/main) 2000-01-02 add Base

Hint: run `but help` for all commands

"#]]);

    env.file("second", "Conflicting with commit 9ac4652");

    env.but("commit -m 'add second' --below ywx")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: Cannot commit: 1 change could not be applied:
  second
    line 1 depends on A (ywx)

"#]]);
}

#[test]
fn refuses_above_and_below() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("zero-stacks");
    env.setup_metadata(&["A"]);

    env.but("commit --above dontcare --below dontcare")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
error: the argument '--above <BRANCH_OR_COMMIT>' cannot be used with '--below <BRANCH_OR_COMMIT>'

Usage: but commit --above <BRANCH_OR_COMMIT> [CHANGES]...

For more information, try '--help'.

Examples:
  but commit -b <branch> -m "message"                    # commit onto a branch (created if needed)
  but commit -b <branch> -m "message" <file-or-hunk>...  # commit only the given changes
  but commit -m "message"                                # commit when only one stack is applied

"#]]);
}

#[test]
fn above_branch_not_in_workspace_returns_bad_input() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("two-stacks");
    env.setup_metadata(&["A", "B"]);

    env.but("unapply B").assert().success();

    env.but("commit --above B")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: Could not find target: 'B'

Hint: Target must be an applied branch or commit. Run `but status` for applicable targets.

"#]]);
}

#[test]
fn cannot_commit_to_main() {
    let env = Sandbox::open_with_default_settings("single-branch-mode");

    env.but("commit -b main --no-message")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: Cannot commit to 'main': it is the workspace target branch.

Hint: Commit to a feature branch instead: `but commit -b <branch>` and merge with `but merge <branch>`.

"#]]);
}

#[test]
fn cannot_commit_above_or_below_main() {
    let env = Sandbox::open_with_default_settings("single-branch-mode");

    env.but("commit --above main --no-message")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: Cannot commit above 'main': it is the workspace target branch.

Hint: Commit to a feature branch instead: `but commit -b <branch>` and merge with `but merge <branch>`.

"#]]);

    env.but("commit --below main --no-message")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: Cannot commit below 'main': it is the workspace target branch.

Hint: Commit to a feature branch instead: `but commit -b <branch>` and merge with `but merge <branch>`.

"#]]);

    // you also cannot apply main
    env.but("apply main")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: Cannot apply 'main': it is the workspace target branch.

Hint: Apply a feature branch instead.

"#]]);
}

#[test]
fn above_commit_not_in_workspace_returns_bad_input() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("two-stacks");
    env.setup_metadata(&["A", "B"]);

    env.but("status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [A]
┊●   tpm add A
├╯
┊
┊╭┄ h0 [B]
┊●   lrm add B
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);

    env.but("unapply B").assert().success();

    // Unapplied commits have no change ID in the workspace map, so use the commit ID intentionally.
    env.but("commit --above d3")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: Could not find target: 'd3'

Hint: Target must be an applied branch or commit. Run `but status` for applicable targets.

"#]]);
}

#[test]
fn above_non_branch_non_commit_target_returns_bad_input() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("zero-stacks");
    env.setup_metadata(&[]);

    env.but("commit --above @")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: Expected a commit or a branch, got uncommitted changes

Hint: Run `but status` to show applicable targets

"#]]);
}

#[test]
fn committing_specific_cli_ids() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);

    env.file("one", "content");
    env.file("two", "content");

    env.but("status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted]
┊   kl   A one
┊   twop A two
┊
┊╭┄ g0 [A]
┊●   tpm add A
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but diff` to see uncommitted changes and `but commit -b <branch> -m "message" <id>` to commit them

"#]]);

    env.but("commit --no-message kl").assert().success();

    env.but("status -f")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted]
┊   twop A two
┊
┊╭┄ g0 [A]
┊●   sor (no commit message)
┊│     sor:k A one
┊●   tpm add A
┊│     tpm:t A A
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but diff` to see uncommitted changes and `but commit -b <branch> -m "message" <id>` to commit them

"#]]);
}

#[test]
fn hunks_within_file_are_not_order_dependent() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);

    let original_data = "enough\nlines\nto\ncreate\nmultiple\nhunks\nwhen\nediting";

    env.file("file", original_data);

    env.but("commit --no-message").assert().success();

    env.file("file", format!("first hunk\n{original_data}\nlast hunk"));

    env.but("diff")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
─────────────╮
 qs:5 M file │
─────────────╯

@@ -1,3 +1,4 @@
───────────────
  ┊ 1 │ +first hunk
1 ┊ 2 │  enough
2 ┊ 3 │  lines
3 ┊ 4 │  to

─────────────╮
 qs:0 M file │
─────────────╯

@@ -5,4 +6,5 @@
───────────────
5 ┊  6 │  multiple
6 ┊  7 │  hunks
7 ┊  8 │  when
8 ┊    │ -editing
/ No newline at end of file
  ┊  9 │ +editing
  ┊ 10 │ +last hunk
/ No newline at end of file

"#]]);

    env.but("commit --no-message qs:5 qs:0").assert().success();

    env.but("status -f")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [A]
┊●   tnw (no commit message)
┊│     tnw:q M file
┊●   nrl (no commit message)
┊│     nrl:q A file
┊●   tpm add A
┊│     tpm:t A A
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);

    env.but("undo").assert().success();

    env.but("commit --no-message qs:0 qs:5").assert().success();

    env.but("status -f")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [A]
┊●   tnw (no commit message)
┊│     tnw:q M file
┊●   nrl (no commit message)
┊│     nrl:q A file
┊●   tpm add A
┊│     tpm:t A A
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);
}

#[test]
fn overlapping_changes_to_modified_file_are_deduplicated() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);

    let original_data = "enough\nlines\nto\ncreate\nmultiple\nhunks\nwhen\nediting";

    env.file("file", original_data);

    env.but("commit --no-message").assert().success();

    env.file("file", format!("first hunk\n{original_data}\nlast hunk"));

    env.but("diff")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
─────────────╮
 qs:5 M file │
─────────────╯

@@ -1,3 +1,4 @@
───────────────
  ┊ 1 │ +first hunk
1 ┊ 2 │  enough
2 ┊ 3 │  lines
3 ┊ 4 │  to

─────────────╮
 qs:0 M file │
─────────────╯

@@ -5,4 +6,5 @@
───────────────
5 ┊  6 │  multiple
6 ┊  7 │  hunks
7 ┊  8 │  when
8 ┊    │ -editing
/ No newline at end of file
  ┊  9 │ +editing
  ┊ 10 │ +last hunk
/ No newline at end of file

"#]]);

    env.but("commit --no-message qs:5 qs:0 qs:5")
        .assert()
        .success();

    env.but("status -f")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [A]
┊●   tnw (no commit message)
┊│     tnw:q M file
┊●   nrl (no commit message)
┊│     nrl:q A file
┊●   tpm add A
┊│     tpm:t A A
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);

    env.but("undo").assert().success();

    env.but("commit --no-message file qs:5").assert().success();

    env.but("status -f")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [A]
┊●   tnw (no commit message)
┊│     tnw:q M file
┊●   nrl (no commit message)
┊│     nrl:q A file
┊●   tpm add A
┊│     tpm:t A A
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);
}

#[test]
fn committing_something_that_isnt_a_cli_id() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);

    // The retired grammar's positional branch: teach `-b` targeting.
    env.but("commit --no-message A")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: Could not find uncommitted change: 'A'

Hint: 'A' is a branch. To commit onto it, run `but commit -b A -m "message" [<change>...]`

"#]]);

    // Anything that names no branch keeps the generic hint.
    env.but("commit --no-message notexist")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: Could not find uncommitted change: 'notexist'

Hint: Run `but diff` for the current change IDs; a hunk ID is `<file>:<hunk>`.

"#]]);
}

#[test]
fn can_commit_with_path_prefix() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);

    env.file("path/to/first.txt", "first");
    env.file("path/to/second.txt", "second");
    env.file("path/other/to/third.txt", "third");

    env.but("status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted]
┊   om A path/other/to/third.txt
┊   ms A path/to/first.txt
┊   rr A path/to/second.txt
┊
┊╭┄ g0 [A]
┊●   tpm add A
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but diff` to see uncommitted changes and `but commit -b <branch> -m "message" <id>` to commit them

"#]]);

    env.but("commit path/to/ --no-message").assert().success();

    env.but("status -f")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted]
┊   om A path/other/to/third.txt
┊
┊╭┄ g0 [A]
┊●   vnz (no commit message)
┊│     vnz:m A path/to/first.txt
┊│     vnz:r A path/to/second.txt
┊●   tpm add A
┊│     tpm:t A A
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but diff` to see uncommitted changes and `but commit -b <branch> -m "message" <id>` to commit them

"#]]);
}

#[test]
fn path_prefix_with_mix_of_modifications() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);

    env.file("dir/to_modify.txt", "first");
    env.file("dir/to_delete.txt", "second");
    env.file("dir/to_empty.txt", "third");

    env.but("commit --no-message").assert().success();

    std::fs::remove_file(env.projects_root().join("dir/to_delete.txt")).unwrap();
    env.file("dir/to_empty.txt", "");
    env.file(
        env.projects_root().join("dir/to_modify.txt"),
        "first\nnew line",
    );

    env.but("status -f")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted]
┊   lm D dir/to_delete.txt
┊   no M dir/to_empty.txt
┊   xv M dir/to_modify.txt
┊
┊╭┄ g0 [A]
┊●   oxm (no commit message)
┊│     oxm:l A dir/to_delete.txt
┊│     oxm:n A dir/to_empty.txt
┊│     oxm:x A dir/to_modify.txt
┊●   tpm add A
┊│     tpm:t A A
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but diff` to see uncommitted changes and `but commit -b <branch> -m "message" <id>` to commit them

"#]]);

    env.but("commit dir/ --no-message").assert().success();

    env.but("status -f")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [A]
┊●   wkl (no commit message)
┊│     wkl:l D dir/to_delete.txt
┊│     wkl:n M dir/to_empty.txt
┊│     wkl:x M dir/to_modify.txt
┊●   oxm (no commit message)
┊│     oxm:l A dir/to_delete.txt
┊│     oxm:n A dir/to_empty.txt
┊│     oxm:x A dir/to_modify.txt
┊●   tpm add A
┊│     tpm:t A A
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);

    env.but("diff wkl")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
───────────────────────────╮
 w:l:0 D dir/to_delete.txt │
───────────────────────────╯

@@ -1,1 +1,0 @@
───────────────
1 ┊   │ -second
/ No newline at end of file

──────────────────────────╮
 w:n:b M dir/to_empty.txt │
──────────────────────────╯

@@ -1,1 +1,0 @@
───────────────
1 ┊   │ -third
/ No newline at end of file

───────────────────────────╮
 w:x:9 M dir/to_modify.txt │
───────────────────────────╯

@@ -1,1 +1,2 @@
───────────────
1 ┊   │ -first
/ No newline at end of file
  ┊ 1 │ +first
  ┊ 2 │ +new line
/ No newline at end of file

"#]]);
}

#[test]
fn requires_specifying_stack_when_there_are_multiple() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("two-stacks");
    env.setup_metadata(&["A", "B"]);

    env.but("commit --empty --no-message")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: Unclear where to commit. Found more than one stack

Hint: You can specify where to commit with `--branch [<BRANCH>]`

"#]]);
}

#[test]
fn committing_above_an_empty_branch() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("zero-stacks");
    env.setup_metadata(&[]);

    env.file("one", "one content");

    env.but("branch new top").assert().success();
    env.but("commit one -m 'add one' --above top")
        .assert()
        .success();

    env.but("status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ br [a-branch-1]
┊●   onv add one
┊│
┊├┄ to [top] (no commits)
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);
}

#[test]
fn committing_below_empty_branch_with_empty_branch_below() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("zero-stacks");
    env.setup_metadata(&[]);

    env.file("one", "one content");

    env.but("branch new middle").assert().success();
    env.but("branch new --above middle top").assert().success();
    env.but("commit one -m 'add one' --below top")
        .assert()
        .success();

    env.but("status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ to [top] (no commits)
┊│
┊├┄ br [a-branch-1]
┊●   onv add one
┊│
┊├┄ mi [middle] (no commits)
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);
}

#[test]
fn committing_below_non_top_empty_branch() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("zero-stacks");
    env.setup_metadata(&[]);

    env.file("one", "one content");
    env.file("two", "two content");

    env.but("commit one -m 'add one' -b bottom")
        .assert()
        .success();
    env.but("branch new --above bottom middle")
        .assert()
        .success();
    env.but("branch new --above middle top").assert().success();
    env.but("commit two -m 'add two' --below middle")
        .assert()
        .success();

    env.but("status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ to [top] (no commits)
┊│
┊├┄ mi [middle] (no commits)
┊│
┊├┄ br [a-branch-1]
┊●   tpm add two
┊│
┊├┄ bo [bottom]
┊●   onv add one
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);
}

#[test]
fn committing_below_an_empty_branch() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("zero-stacks");
    env.setup_metadata(&[]);

    env.file("one", "one content");
    env.file("two", "two content");

    env.but("branch new top").assert().success();

    env.but("status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted]
┊   kl   A one
┊   twop A two
┊
┊╭┄ to [top] (no commits)
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but diff` to see uncommitted changes and `but commit -b <branch> -m "message" <id>` to commit them

"#]]);

    env.but("commit one -m 'add one' --below top")
        .assert()
        .success();

    env.but("status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted]
┊   twop A two
┊
┊╭┄ to [top] (no commits)
┊│
┊├┄ br [a-branch-1]
┊●   onv add one
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but diff` to see uncommitted changes and `but commit -b <branch> -m "message" <id>` to commit them

"#]]);

    env.but("reword a-branch-1 -m bottom").assert().success();

    env.but("commit two -m 'add two' --below top")
        .assert()
        .success();

    env.but("status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ to [top] (no commits)
┊│
┊├┄ br [a-branch-1]
┊●   tpm add two
┊│
┊├┄ bo [bottom]
┊●   onv add one
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);
}

#[test]
fn gives_good_error_when_your_terminal_doesnt_support_input() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("zero-stacks");
    env.setup_metadata(&[]);

    env.but("commit --interactive")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: Terminal doesn't support interactivity

"#]]);
}

#[test]
fn commit_to_existing_branch_via_short_code() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);

    env.but("commit -b g0 -m 'new commit'").assert().success();

    env.but("status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [A]
┊●   orn new commit (no changes)
┊●   tpm add A
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);
}

#[test]
fn commit_to_new_branch_with_same_name_as_file() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("zero-stacks");
    env.setup_metadata(&[]);

    env.file("file", "");

    env.but("commit -b file -m 'add file'").assert().success();

    env.but("status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ fi [file]
┊●   lys add file
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);
}

#[test]
fn can_overspecify_hunk_id() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("zero-stacks");
    env.setup_metadata(&[]);

    env.file("file", "hello");

    env.but("diff")
        .assert()
        .success()
        // Full ID is qs:a9226938ec3acfd20a50a35660ab6500bbb2a353
        .stdout_eq(snapbox::str![[r#"
─────────────╮
 qs:a A file │
─────────────╯

@@ -1,0 +1,1 @@
───────────────
  ┊ 1 │ +hello
/ No newline at end of file

"#]]);

    env.but("commit -m 'Add file' qs:a922").assert().success();

    env.but("status -f")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ br [a-branch-1]
┊●   lkv Add file
┊│     lkv:q A file
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);
}

#[test]
fn error_on_ambiguous_hunk_id() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("zero-stacks");
    env.setup_metadata(&[]);

    env.file(
        "file",
        "
1
2
3
4
5
6

1
2
3
4
5
6
",
    );

    env.but("commit -m 'Add file'").assert().success();

    env.file(
        "file",
        "
1
2
3
hellooo
4
5
6

1
2
3
hellooooo
4
5
6
",
    );

    env.but("diff")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
──────────────╮
 qs:79 M file │
──────────────╯

@@ -2,6 +2,7 @@
───────────────
2 ┊ 2 │  1
3 ┊ 3 │  2
4 ┊ 4 │  3
  ┊ 5 │ +hellooo
5 ┊ 6 │  4
6 ┊ 7 │  5
7 ┊ 8 │  6

──────────────╮
 qs:78 M file │
──────────────╯

@@ -9,6 +10,7 @@
────────────────
 9 ┊ 10 │  1
10 ┊ 11 │  2
11 ┊ 12 │  3
   ┊ 13 │ +hellooooo
12 ┊ 14 │  4
13 ┊ 15 │  5
14 ┊ 16 │  6

"#]]);

    env.but("commit --no-message qs:7")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: Ambiguous uncommitted change 'qs:7', matches multiple items

Hint: Use a longer ID to disambiguate. A path starting with `./` or `../` is read only from the current directory.

"#]]);
}

#[test]
fn commit_does_not_needlessly_touch_file() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);

    env.file("A", "new content");

    let old_time = std::fs::metadata(env.projects_root().join("A"))
        .unwrap()
        .modified()
        .unwrap();
    env.but("commit -m test").assert().success();
    let new_time = std::fs::metadata(env.projects_root().join("A"))
        .unwrap()
        .modified()
        .unwrap();

    assert_eq!(
        new_time, old_time,
        "time should be the same, because file should not have been modified"
    );
}

#[test]
fn new_branches_are_created_on_top() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);

    env.but("commit --no-message -b").assert().success();

    env.but("status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ br [a-branch-1]
┊●   tqv (no commit message) (no changes)
├╯
┊
┊╭┄ g0 [A]
┊●   tpm add A
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);
}

#[test]
fn committing_modified_and_renamed_file() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("zero-stacks");
    env.setup_metadata(&[]);

    env.file("file", "content");
    env.file("file-2", "content-2");

    env.but("commit -m 'add files'").assert().success();

    env.but("status -f")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ br [a-branch-1]
┊●   ouv add files
┊│     ouv:q A file
┊│     ouv:k A file-2
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);

    env.file("file-2", "new content");
    env.rename_file("file-2", "file");

    env.but("status -f")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted]
┊   qs M file
┊   kw D file-2
┊
┊╭┄ br [a-branch-1]
┊●   ouv add files
┊│     ouv:q A file
┊│     ouv:k A file-2
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but diff` to see uncommitted changes and `but commit -b <branch> -m "message" <id>` to commit them

"#]]);

    env.but("commit -m 'change file'").assert().success();

    env.but("status -f")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ br [a-branch-1]
┊●   kwv change file
┊│     kwv:q M file
┊│     kwv:k D file-2
┊●   ouv add files
┊│     ouv:q A file
┊│     ouv:k A file-2
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);
}

#[test]
fn branch_flag_rejects_merged_upstream_branch() {
    let env =
        Sandbox::init_scenario_with_target_and_default_settings("upstream-integrated-with-updates");
    env.setup_metadata_at_target(&["A", "B"], "refs/heads/base");
    env.file("file.txt", "Some text");

    env.but("commit --no-message --branch A")
        .env("NO_BG_TASKS", "1")
        .assert()
        .failure()
        .stdout_eq(snapbox::str![])
        .stderr_eq(snapbox::str![[r#"
Error: Branch 'A' is merged upstream

Hint: Most likely you want `but pull`, which updates the workspace and removes landed work. In rare cases `--allow-merged` can bypass this check

"#]]);
}

#[test]
fn default_target_skips_merged_upstream_branch() {
    let env =
        Sandbox::init_scenario_with_target_and_default_settings("upstream-integrated-with-updates");
    env.setup_metadata_at_target(&["A", "B"], "refs/heads/base");
    env.file("file.txt", "Some text");

    // A has landed upstream, so the commit goes to B without prompting.
    env.but("commit --no-message")
        .env("NO_BG_TASKS", "1")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
Created commit mst on branch 'B'

"#]]);
}

#[test]
fn default_target_creates_new_branch_when_all_branches_merged_upstream() {
    let env =
        Sandbox::init_scenario_with_target_and_default_settings("upstream-integrated-single-stack");
    env.setup_metadata_at_target(&["A"], "refs/heads/base");
    env.file("file.txt", "Some text");

    // The only branch has landed upstream, so the commit starts a new branch.
    env.but("commit --no-message")
        .env("NO_BG_TASKS", "1")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
Created commit zmn on new branch 'a-branch-1'

"#]]);
}

/// Git started it on what was last fetched, so nothing of it could have landed.
#[test]
fn a_branch_started_on_a_newer_target_takes_commits() {
    let env = clone_of_empty_repo_with_commit();
    env.but("push").assert().success();
    push_theirs(&env);
    env.invoke_git("fetch -q");
    env.invoke_git("switch -q -c mine origin/main");
    env.file("file.txt", "Some text");

    env.but("status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted]
┊   uv A file.txt
┊
┊╭┄ mi [mine] [HEAD]
┊●   [..] theirs (no changes)
├╯
┊
┊● [..] (upstream: origin/main) 1 new commit
├╯ [..] (common base, main) 2000-01-02 first

Hint: origin/main moved ahead; run `but pull` to update the workspace
Hint: run `but diff` to see uncommitted changes and `but commit -b <branch> -m "message" <id>` to commit them

"#]]);
    assert_eq!(
        status_json(&env)["stacks"][0]["branches"][0]["branchStatus"],
        "completelyUnpushed"
    );
    env.but("commit --no-message")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
Created commit [..] on branch 'mine'

"#]]);
}

#[test]
fn above_below_reject_merged_upstream_targets() {
    let env =
        Sandbox::init_scenario_with_target_and_default_settings("upstream-integrated-with-updates");
    env.setup_metadata_at_target(&["A", "B"], "refs/heads/base");
    env.file("file.txt", "Some text");

    // `nyq` is branch A's commit, whose content already landed on origin/main.
    env.but("commit --no-message --below nyq")
        .env("NO_BG_TASKS", "1")
        .assert()
        .failure()
        .stdout_eq(snapbox::str![])
        .stderr_eq(snapbox::str![[r#"
Error: Commit 756ee31 is merged upstream

Hint: Most likely you want `but pull`, which updates the workspace and removes landed work. In rare cases `--allow-merged` can bypass this check

"#]]);

    env.but("commit --no-message --above A")
        .env("NO_BG_TASKS", "1")
        .assert()
        .failure()
        .stdout_eq(snapbox::str![])
        .stderr_eq(snapbox::str![[r#"
Error: Branch 'A' is merged upstream

Hint: Most likely you want `but pull`, which updates the workspace and removes landed work. In rare cases `--allow-merged` can bypass this check

"#]]);
}

#[test]
fn branch_flag_with_allow_merged_permits_merged_upstream_branch() {
    let env =
        Sandbox::init_scenario_with_target_and_default_settings("upstream-integrated-with-updates");
    env.setup_metadata_at_target(&["A", "B"], "refs/heads/base");
    env.file("file.txt", "Some text");

    env.but("commit --no-message --branch A --allow-merged")
        .env("NO_BG_TASKS", "1")
        .assert()
        .success()
        .stderr_eq(snapbox::str![])
        .stdout_eq(snapbox::str![[r#"
Created commit vty on branch 'A'

"#]]);
}

#[test]
fn partially_integrated_stack_guards_only_the_landed_commit() {
    let env = Sandbox::init_scenario_with_target_and_default_settings(
        "pull-partially-integrated-multi-branch-stack",
    );
    env.setup_single_stack_metadata_at_target(&["A", "C"], "refs/heads/base");
    env.file("file.txt", "Some text");

    // Branch C at the bottom has landed; branch A on top is live. Committing
    // to the live tip must still work.
    env.but("commit --no-message --branch A")
        .env("NO_BG_TASKS", "1")
        .assert()
        .success()
        .stderr_eq(snapbox::str![])
        .stdout_eq(snapbox::str![[r#"
Created commit rox on branch 'A'

"#]]);

    // The landed bottom branch stays refused.
    env.but("commit --no-message --branch C")
        .env("NO_BG_TASKS", "1")
        .assert()
        .failure()
        .stdout_eq(snapbox::str![])
        .stderr_eq(snapbox::str![[r#"
Error: Branch 'C' is merged upstream

Hint: Most likely you want `but pull`, which updates the workspace and removes landed work. In rare cases `--allow-merged` can bypass this check

"#]]);
}

#[test]
fn branch_flag_rejects_empty_merged_upstream_branch() {
    let env =
        Sandbox::init_scenario_with_target_and_default_settings("upstream-merged-empty-branch");

    env.but("apply origin/document-but-pr-skill")
        .env("NO_BG_TASKS", "1")
        .assert()
        .success();
    env.file("file.txt", "Some text");

    // The applied branch has no local commits, but its remote tip has been
    // merged into the target; status marks it `(merged upstream)`.
    env.but("commit --no-message --branch document-but-pr-skill")
        .env("NO_BG_TASKS", "1")
        .assert()
        .failure()
        .stdout_eq(snapbox::str![])
        .stderr_eq(snapbox::str![[r#"
Error: Branch 'document-but-pr-skill' is merged upstream

Hint: Most likely you want `but pull`, which updates the workspace and removes landed work. In rare cases `--allow-merged` can bypass this check

"#]]);
}

#[test]
fn branch_flag_rejects_empty_merged_branch_when_local_target_lags() {
    let env =
        Sandbox::init_scenario_with_target_and_default_settings("upstream-merged-empty-branch");
    env.but("apply origin/document-but-pr-skill")
        .env("NO_BG_TASKS", "1")
        .assert()
        .success();
    env.invoke_git("update-ref refs/heads/main origin/main^");
    env.file("file.txt", "Some text");

    env.but("commit --no-message --branch document-but-pr-skill")
        .env("NO_BG_TASKS", "1")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: Branch 'document-but-pr-skill' is merged upstream

Hint: Most likely you want `but pull`, which updates the workspace and removes landed work. In rare cases `--allow-merged` can bypass this check

"#]]);
}

#[test]
fn branch_flag_allows_empty_branch_without_target_upstream() {
    let env =
        Sandbox::init_scenario_with_target_and_default_settings("upstream-merged-empty-branch");
    env.but("apply origin/document-but-pr-skill")
        .env("NO_BG_TASKS", "1")
        .assert()
        .success();
    env.invoke_git("config branch.main.remote missing");
    env.file("file.txt", "Some text");

    // Local main contains the branch, but without an upstream that is not evidence of landing.
    env.but("commit --no-message --branch document-but-pr-skill")
        .env("NO_BG_TASKS", "1")
        .assert()
        .success();

    env.but("status -f")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ do [document-but-pr-skill]
┊●   opz (no commit message)
┊│     opz:u A file.txt
├╯
┊
┴ 080592b (common base) 2000-01-02 add document-but-pr-skill

Hint: run `but help` for all commands

"#]]);
}

#[test]
fn retired_syntax_is_translated_and_hinted() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("zero-stacks");
    env.setup_metadata(&[]);

    env.file("one", "one content");
    env.file("two", "two content");
    env.file("three", "three content");

    // The pre-revamp syntax: positional branch, `-c` to create it, and
    // `--changes` with a comma-separated list.
    env.but("commit my-branch -c -m 'add one and two' --changes one,two")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
Created commit mrr on new branch 'my-branch'

"#]])
        .stderr_eq(snapbox::str![[r#"

note: this invocation used retired `but commit` syntax. The modern form is:

    but commit -b <branch> -m "message" <change>...

See `but commit --help` for details.

"#]]);

    // Only the selected changes were committed; `three` stays uncommitted.
    env.but("status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted]
┊   or A three
┊
┊╭┄ my [my-branch]
┊●   mrr add one and two
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but diff` to see uncommitted changes and `but commit -b <branch> -m "message" <id>` to commit them

"#]]);
}

#[test]
fn retired_syntax_with_unsafe_changes_value_refuses_and_hints() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("zero-stacks");
    env.setup_metadata(&[]);

    env.file("one", "one content");

    // An empty `--changes` value must not silently become "commit
    // everything"; translation is refused, and the hint precedes the original
    // parse error.
    env.but("commit my-branch -c -m 'add nothing' --changes ''")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"

note: this invocation used retired `but commit` syntax. The modern form is:

    but commit -b <branch> -m "message" <change>...

See `but commit --help` for details.
error: unexpected argument '-c' found

  tip: to pass '-c' as a value, use '-- -c'

Usage: but commit [OPTIONS] [CHANGES]...

For more information, try '--help'.

"#]]);

    // A missing `--changes` value fails even the retired grammar, exactly as
    // the retired binary did; the original error surfaces with no hint.
    env.but("commit my-branch -c -m 'add nothing' --changes --json")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
error: unexpected argument '-c' found

  tip: to pass '-c' as a value, use '-- -c'

Usage: but commit [OPTIONS] [CHANGES]...

For more information, try '--help'.

Examples:
  but commit -b <branch> -m "message"                    # commit onto a branch (created if needed)
  but commit -b <branch> -m "message" <file-or-hunk>...  # commit only the given changes
  but commit -m "message"                                # commit when only one stack is applied

"#]]);

    // Nothing was committed by either refused invocation.
    env.but("status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted]
┊   kl A one
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but branch new` to create a new branch to work on

"#]]);
}

#[test]
fn retired_syntax_without_modern_equivalent_hints_and_fails() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("zero-stacks");
    env.setup_metadata(&[]);

    env.file("one", "one content");

    // `--no-hooks` has no modern equivalent, so the command still fails with
    // the original error — but the hint teaches the new syntax first.
    env.but("commit my-branch -c -m 'add one' --no-hooks --changes one")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"

note: this invocation used retired `but commit` syntax. The modern form is:

    but commit -b <branch> -m "message" <change>...

See `but commit --help` for details.
error: unexpected argument '-c' found

  tip: to pass '-c' as a value, use '-- -c'

Usage: but commit [OPTIONS] [CHANGES]...

For more information, try '--help'.

"#]]);
}

/// A worktree file's ID commits that change onto a workspace branch: it lands
/// as a commit there and leaves the worktree's uncommitted area, whose checkout
/// is updated so the change does not reappear.
#[test]
fn commit_a_file_from_a_linked_worktree() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("two-stacks");
    env.setup_metadata(&["A", "B"]);
    env.but("status").assert().success();
    add_dirty_worktree(&env, "wt-feature", "A");

    env.but("status")
        .assert()
        .success()
        .stderr_eq(snapbox::str![])
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊ ╭┄ wt:@ [uncommitted] {wt-feature}
┊ ┊   nl A note.txt
┊ ├┄ wt [wt-feature] (no commits)
┊╭╯
┊├┄ g0 [A]
┊●   tpm add A
├╯
┊
┊╭┄ h0 [B]
┊●   lrm add B
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);

    env.but("commit nl -b A -m 'note from worktree'")
        .assert()
        .success()
        .stderr_eq(snapbox::str![])
        .stdout_eq(snapbox::str![[r#"
Created commit lpo on branch 'A'

"#]]);

    // The change moved: committed on A, gone from the worktree's area.
    env.but("status -f")
        .assert()
        .success()
        .stderr_eq(snapbox::str![])
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [A]
┊●   lpo note from worktree
┊│     lpo:u A note.txt
┊┊
┊┊╭┄ wt:@ [uncommitted] {wt-feature} (no changes)
┊┊├┄ wt [wt-feature] (no commits)
┊├╯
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
}

/// The worktree's own ID names its whole uncommitted area, so committing it
/// works like a bare `but commit` for that checkout.
#[test]
fn commit_a_worktrees_whole_uncommitted_area() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("two-stacks");
    env.setup_metadata(&["A", "B"]);
    env.but("status").assert().success();
    add_dirty_worktree(&env, "wt-feature", "A");

    env.but("commit wt:@ -b B -m 'everything from the worktree'")
        .assert()
        .success()
        .stderr_eq(snapbox::str![])
        .stdout_eq(snapbox::str![[r#"
Created commit ulz on branch 'B'

"#]]);

    env.but("status -f")
        .assert()
        .success()
        .stderr_eq(snapbox::str![])
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊ ╭┄ wt:@ [uncommitted] {wt-feature} (no changes)
┊ ├┄ wt [wt-feature] (no commits)
┊╭╯
┊├┄ g0 [A]
┊●   tpm add A
┊│     tpm:t A A
├╯
┊
┊╭┄ h0 [B]
┊●   ulz everything from the worktree
┊│     ulz:u A note.txt
┊●   lrm add B
┊│     lrm:p A B
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);
}

/// Changes dirty in different checkouts cannot go into one commit: they are
/// read from and cancelled out of different repositories.
#[test]
fn commit_refuses_changes_from_several_checkouts() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("two-stacks");
    env.setup_metadata(&["A", "B"]);
    env.but("status").assert().success();
    add_dirty_worktree(&env, "wt-feature", "A");
    env.file("main.txt", "dirty in the main worktree\n");

    env.but("commit main.txt wt-feature:note.txt -b A -m 'mixed'")
        .assert()
        .failure()
        .stdout_eq(snapbox::str![])
        .stderr_eq(snapbox::str![[r#"
Error: Cannot use changes from the uncommitted area and worktree wt-feature together

Hint: An operation can only take changes from one checkout at a time

"#]]);
}

/// `@` names the main checkout's whole uncommitted area, so committing it means the same
/// as a bare `but commit`, and an empty area is refused rather than committed.
#[test]
fn commit_the_uncommitted_area_by_id() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);
    env.file("one.txt", "first\n");
    env.file("two.txt", "second\n");

    env.but("commit @ -m 'everything at once'")
        .assert()
        .success()
        .stderr_eq(snapbox::str![])
        .stdout_eq(snapbox::str![[r#"
Created commit vvy on branch 'A'

"#]]);

    // Both files went into the commit, leaving the area empty.
    env.but("status -f")
        .assert()
        .success()
        .stderr_eq(snapbox::str![])
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [A]
┊●   vvy everything at once
┊│     vvy:z A one.txt
┊│     vvy:p A two.txt
┊●   tpm add A
┊│     tpm:t A A
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);

    // An empty area has nothing to commit.
    env.but("commit @ -m 'nothing'")
        .assert()
        .failure()
        .stdout_eq(snapbox::str![])
        .stderr_eq(snapbox::str![[r#"
Error: No changes to commit

Hint: Run `but status` to show applicable targets

"#]]);
}

/// `--below` a worktree heading commits to the tip of the branch that worktree has checked
/// out, mirroring `but move`, and the checkouts follow: the change leaves the main worktree
/// for the linked one.
#[test]
fn commit_below_a_worktree_targets_its_branch_tip() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("two-stacks");
    env.setup_metadata(&["A", "B"]);
    env.but("status").assert().success();
    let wt_dir = crate::command::util::add_worktree_with_commit(&env, "wt-inside", "A");
    env.file("main.txt", "from the main checkout\n");

    env.but("commit --below wt -m 'onto the worktree branch'")
        .assert()
        .success()
        .stderr_eq(snapbox::str![])
        .stdout_eq(snapbox::str![[r#"
Created commit nuy on branch 'wt-inside'

"#]]);

    // The commit sits on wt-inside's tip outside the workspace; A and B stayed put.
    snapbox::assert_data_eq!(
        env.git_log(),
        snapbox::str![[r#"
*   b963596 (HEAD -> gitbutler/workspace) GitButler Workspace Commit
|/  
| * d3e2ba3 (B) add B
| | * efe5cc8 (wt-inside) onto the worktree branch
| | * 580bef0 add W
| |/  
|/|   
* | 9477ae7 (A) add A
|/  
* 0dc3733 (origin/main, origin/HEAD, main, gitbutler/target) add M

"#]]
    );
    // The change followed the commit into the worktree's checkout.
    assert!(
        wt_dir.join("main.txt").exists(),
        "the committed file landed in the worktree checkout"
    );
}

/// Above a worktree heading is its uncommitted area, which cannot hold a commit.
#[test]
fn commit_above_a_worktree_is_refused() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("two-stacks");
    env.setup_metadata(&["A", "B"]);
    env.but("status").assert().success();
    crate::command::util::add_worktree_with_commit(&env, "wt-inside", "A");

    env.but("commit --above wt -m 'nope'")
        .assert()
        .failure()
        .stdout_eq(snapbox::str![])
        .stderr_eq(snapbox::str![[r#"
Error: Bad input 'wt' for '--above'

Cannot place a commit above a worktree

Hint: Use `--below` to target the tip of the worktree's branch

"#]]);
}

/// A worktree ID is a valid `--branch` target, meaning the branch checked out there.
#[test]
fn commit_b_targets_a_worktree_by_id() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("two-stacks");
    env.setup_metadata(&["A", "B"]);
    env.but("status").assert().success();
    crate::command::util::add_worktree_with_commit(&env, "wt-inside", "A");
    env.file("main.txt", "from the main checkout\n");

    env.but("commit -b wt -m 'by worktree id'")
        .assert()
        .success()
        .stderr_eq(snapbox::str![])
        .stdout_eq(snapbox::str![[r#"
Created commit nuy on branch 'wt-inside'

"#]]);
}

/// The branch checked out in a linked worktree is a valid `--branch` target even when it
/// does not share the worktree's name: the commit goes to its tip instead of the name
/// misrouting to branch creation.
#[test]
fn commit_b_targets_a_worktrees_branch_by_name() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("two-stacks");
    env.setup_metadata(&["A", "B"]);
    env.but("status").assert().success();
    let wt = env.app_data_dir().join("worktrees");
    but_testsupport::invoke_bash_at_dir(
        &format!(
            r#"git worktree add -q -b wt-branch "{wt}/wt-checkout" A"#,
            wt = wt.display()
        ),
        env.projects_root(),
    );
    env.file("main.txt", "from the main checkout\n");

    env.but("commit -b wt-branch -m 'by branch name'")
        .assert()
        .success()
        .stderr_eq(snapbox::str![])
        .stdout_eq(snapbox::str![[r#"
Created commit szp on branch 'wt-branch'

"#]]);
}

/// With no explicit target, changes read from a worktree default to that worktree's own
/// branch, like the TUI's heading gesture - even with several stacks applied, which would
/// make a main-checkout commit ask for a target.
#[test]
fn commit_from_a_worktree_defaults_to_its_own_branch() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("two-stacks");
    env.setup_metadata(&["A", "B"]);
    env.but("status").assert().success();
    let wt_dir = crate::command::util::add_worktree_with_commit(&env, "wt-feature", "A");
    std::fs::write(wt_dir.join("note.txt"), "dirty\n").unwrap();

    env.but("commit wt:@ -m 'note from the worktree'")
        .assert()
        .success()
        .stderr_eq(snapbox::str![])
        .stdout_eq(snapbox::str![[r#"
Created commit vzp on branch 'wt-feature'

"#]]);

    // Only the worktree's branch moved; A stayed put and the workspace does not
    // contain the new commit.
    snapbox::assert_data_eq!(
        env.git_log(),
        snapbox::str![[r#"
*   b963596 (HEAD -> gitbutler/workspace) GitButler Workspace Commit
|/  
| * d3e2ba3 (B) add B
| | * 7551b20 (wt-feature) note from the worktree
| | * 580bef0 add W
| |/  
|/|   
* | 9477ae7 (A) add A
|/  
* 0dc3733 (origin/main, origin/HEAD, main, gitbutler/target) add M

"#]]
    );

    env.but("status -f")
        .assert()
        .success()
        .stderr_eq(snapbox::str![])
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊ ╭┄ wt:@ [uncommitted] {wt-feature} (no changes)
┊ ├┄ wt [wt-feature]
┊ ●   vzp note from the worktree
┊ │     vzp:u A note.txt
┊ ●   nsn add W
┊ │     nsn:m A wt-file.txt
┊╭╯
┊├┄ g0 [A]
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
}

#[test]
fn bare_commit_in_a_linked_worktree_commits_its_changes_to_its_branch() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("two-stacks");
    env.setup_metadata(&["A", "B"]);
    env.but("status").assert().success();
    let wt_dir = add_dirty_worktree(&env, "wt-feature", "A");
    env.file("main-file.txt", "main change");

    env.but("commit -m 'note from the worktree'")
        .current_dir(&wt_dir)
        .assert()
        .success()
        .stderr_eq(snapbox::str![])
        .stdout_eq(snapbox::str![[r#"
Created commit lpo on branch 'wt-feature'

"#]]);

    // The worktree's change went onto its branch; the main worktree's change is untouched.
    env.but("status -f")
        .assert()
        .success()
        .stderr_eq(snapbox::str![])
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted]
┊   nu A main-file.txt
┊
┊ ╭┄ wt:@ [uncommitted] {wt-feature} (no changes)
┊ ├┄ wt [wt-feature]
┊ ●   lpo note from the worktree
┊ │     lpo:u A note.txt
┊╭╯
┊├┄ g0 [A]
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
}

#[test]
fn commit_to_a_new_branch_in_a_linked_worktree_is_refused() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("two-stacks");
    env.setup_metadata(&["A", "B"]);
    env.but("status").assert().success();
    let wt_dir = add_dirty_worktree(&env, "wt-feature", "A");

    for command in ["commit -b fresh -m 'from wt'", "commit -b -m 'from wt'"] {
        env.but(command)
            .current_dir(&wt_dir)
            .assert()
            .failure()
            .stdout_eq(snapbox::str![])
            .stderr_eq(snapbox::str![[r#"
Error: Cannot commit to an unstacked branch from worktree wt-feature

Hint: Omit `-b` to commit to wt-feature, the branch this worktree has checked out

"#]]);
    }
    assert!(
        wt_dir.join("note.txt").exists(),
        "the worktree keeps its change"
    );

    // The hinted way commits to the worktree's own branch.
    env.but("commit -m 'from wt'")
        .current_dir(&wt_dir)
        .assert()
        .success()
        .stderr_eq(snapbox::str![])
        .stdout_eq(snapbox::str![[r#"
Created commit lpo on branch 'wt-feature'

"#]]);
    env.but("status -f")
        .assert()
        .success()
        .stderr_eq(snapbox::str![])
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊ ╭┄ wt:@ [uncommitted] {wt-feature} (no changes)
┊ ├┄ wt [wt-feature]
┊ ●   lpo from wt
┊ │     lpo:u A note.txt
┊╭╯
┊├┄ g0 [A]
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
}

#[test]
fn empty_commit_in_a_linked_worktree_goes_to_its_branch() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("two-stacks");
    env.setup_metadata(&["A", "B"]);
    env.but("status").assert().success();
    let wt_dir = add_dirty_worktree(&env, "wt-feature", "A");

    env.but("commit --empty -m 'placeholder'")
        .current_dir(&wt_dir)
        .assert()
        .success()
        .stderr_eq(snapbox::str![])
        .stdout_eq(snapbox::str![[r#"
Created commit orn on branch 'wt-feature'

"#]]);

    // Without a worktree to default to, two applied stacks would have left no default target.
    env.but("status")
        .assert()
        .success()
        .stderr_eq(snapbox::str![])
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊ ╭┄ wt:@ [uncommitted] {wt-feature}
┊ ┊   nl A note.txt
┊ ├┄ wt [wt-feature]
┊ ●   orn placeholder (no changes)
┊╭╯
┊├┄ g0 [A]
┊●   tpm add A
├╯
┊
┊╭┄ h0 [B]
┊●   lrm add B
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);
}

#[test]
fn bare_commit_in_an_unmanaged_worktree_is_refused() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("two-stacks");
    env.setup_metadata(&["A", "B"]);
    let wt_dir = super::util::add_unmanaged_worktree(&env, "wt-feature");
    env.file("main-file.txt", "main change");

    env.but("commit -m 'not from here'")
        .current_dir(&wt_dir)
        .assert()
        .failure()
        .stdout_eq(snapbox::str![])
        .stderr_eq(snapbox::str![[r#"
Error: Worktree wt-feature is not managed by GitButler

Hint: Run `but worktree list` to see the worktrees GitButler manages

"#]]);
}

#[test]
fn empty_commit_with_a_target_works_from_an_unmanaged_worktree() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("two-stacks");
    env.setup_metadata(&["A", "B"]);
    let wt_dir = super::util::add_unmanaged_worktree(&env, "wt-feature");

    env.but("commit --empty -b B -m 'placeholder'")
        .current_dir(&wt_dir)
        .assert()
        .success()
        .stderr_eq(snapbox::str![])
        .stdout_eq(snapbox::str![[r#"
Created commit tux on branch 'B'

"#]]);
}

/// A worktree freshly checked out at a stack branch's tip starts as its own fork that
/// merely shares that commit: being checked out is transient state and never couples
/// identities. So committing from the worktree only fast-forwards its own branch onto
/// the new commit; the stack branch it forked from stays put. Existing editor semantics,
/// namely the TUI's heading gesture and an explicit `-b <worktree>`, behave the same;
/// pinned here so a deliberate change to it shows up.
#[test]
fn commit_from_a_worktree_sharing_its_branch_tip_advances_only_the_worktree() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("two-stacks");
    env.setup_metadata(&["A", "B"]);
    env.but("status").assert().success();
    add_dirty_worktree(&env, "wt-feature", "A");

    env.but("commit wt:@ -m 'note from the worktree'")
        .assert()
        .success()
        .stderr_eq(snapbox::str![])
        .stdout_eq(snapbox::str![[r#"
Created commit lpo on branch 'wt-feature'

"#]]);

    // Only wt-feature advances onto the new commit; A, the branch it forked from,
    // stays on its old tip.
    snapbox::assert_data_eq!(
        env.git_log(),
        snapbox::str![[r#"
*   b963596 (HEAD -> gitbutler/workspace) GitButler Workspace Commit
|/  
| * d3e2ba3 (B) add B
| | * 0a6784b (wt-feature) note from the worktree
| |/  
|/|   
* | 9477ae7 (A) add A
|/  
* 0dc3733 (origin/main, origin/HEAD, main, gitbutler/target) add M

"#]]
    );
}

/// Changes from a worktree with a detached HEAD have no branch to default to.
#[test]
fn commit_from_a_detached_worktree_is_refused() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("two-stacks");
    env.setup_metadata(&["A", "B"]);
    env.but("status").assert().success();
    add_dirty_detached_worktree(&env, "wt-detached", "B");

    env.but("commit wt-detached:@ -m 'nowhere to go'")
        .assert()
        .failure()
        .stdout_eq(snapbox::str![])
        .stderr_eq(snapbox::str![[r#"
Error: Worktree wt-detached has a detached HEAD, so there is no branch to commit to

Hint: Run `but commit -b <new-branch>` inside that worktree to commit on a new branch at its HEAD

"#]]);
}

/// Inside a detached worktree, `-b` names the branch it lacks: the branch starts at `HEAD`,
/// is checked out there, and takes the commit, like `git switch -c` followed by a commit.
#[test]
fn commit_to_a_new_branch_in_a_detached_worktree_checks_it_out_there() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("two-stacks");
    env.setup_metadata(&["A", "B"]);
    env.but("status").assert().success();
    let wt_dir = add_dirty_detached_worktree(&env, "wt-detached", "B");

    env.but("commit -b fresh -m 'from wt'")
        .current_dir(&wt_dir)
        .assert()
        .success()
        .stderr_eq(snapbox::str![])
        .stdout_eq(snapbox::str![[r#"
Created commit ulz on new branch 'fresh'

"#]]);

    // The worktree now has `fresh` checked out, holding the commit, with nothing left uncommitted.
    env.but("status -f")
        .assert()
        .success()
        .stderr_eq(snapbox::str![])
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [A]
┊●   tpm add A
┊│     tpm:t A A
├╯
┊
┊ ╭┄ fr:@ [uncommitted] {wt-detached} (no changes)
┊ ├┄ fr [fresh]
┊ ●   ulz from wt
┊ │     ulz:u A note.txt
┊╭╯
┊├┄ h0 [B]
┊●   lrm add B
┊│     lrm:p A B
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);

    // Undo can't detach the worktree again, so it refuses rather than claim a restore.
    env.but("undo")
        .assert()
        .failure()
        .stdout_eq(snapbox::str![])
        .stderr_eq(snapbox::str![[r#"
Error: Cannot restore branch 'fresh' because it is checked out in worktrees: [..]

Hint: Reverse the operation with its inverse instead, such as `but move <commit> --branch <branch>`, `but reword <commit>` or `but uncommit <commit>`

"#]]);
}

/// A worktree detached at the workspace commit has every applied branch below its `HEAD`, so a
/// branch started there would carry them all and is refused.
#[test]
fn commit_to_a_new_branch_in_a_worktree_detached_at_the_workspace_commit_is_refused() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("two-stacks");
    env.setup_metadata(&["A", "B"]);
    env.but("status").assert().success();
    let wt_dir = add_dirty_detached_worktree(&env, "wt-detached", "gitbutler/workspace");

    env.but("commit -b fresh -m 'from wt'")
        .current_dir(&wt_dir)
        .assert()
        .failure()
        .stdout_eq(snapbox::str![])
        .stderr_eq(snapbox::str![[r#"
Error: Worktree wt-detached is detached at a GitButler workspace commit, so a new branch there would contain every applied branch

Hint: Run `but -C [..] commit wt-detached:@ -b <new-branch>` to commit its changes to a new branch in the workspace instead

"#]]);
    assert!(
        env.invoke_git("branch --list fresh").is_empty(),
        "no branch is created"
    );

    // The hinted command, run in the main worktree, puts the changes on a new workspace branch.
    env.but("commit wt-detached:@ -b fresh -m 'from wt'")
        .assert()
        .success()
        .stderr_eq(snapbox::str![])
        .stdout_eq(snapbox::str![[r#"
Created commit xol on new branch 'fresh'

"#]]);
}

/// A merged branch is guarded the same whichever way it is spelled: naming the worktree that
/// has it checked out cannot bypass the refusal that `-b <branch>` gives.
#[test]
fn commit_to_a_worktree_on_a_merged_branch_is_refused() {
    let env =
        Sandbox::init_scenario_with_target_and_default_settings("upstream-integrated-with-updates");
    env.setup_metadata_at_target(&["A", "B"], "refs/heads/base");
    env.but("status").env("NO_BG_TASKS", "1").assert().success();
    let wt = env.app_data_dir().join("worktrees");
    but_testsupport::invoke_bash_at_dir(
        &format!(
            r#"git worktree add -q "{wt}/wt-merged" A"#,
            wt = wt.display()
        ),
        env.projects_root(),
    );
    env.file("file.txt", "Some text");

    env.but("commit -b wt-merged -m 'onto merged'")
        .env("NO_BG_TASKS", "1")
        .assert()
        .failure()
        .stdout_eq(snapbox::str![])
        .stderr_eq(snapbox::str![[r#"
Error: Branch 'A' is merged upstream

Hint: Most likely you want `but pull`, which updates the workspace and removes landed work. In rare cases `--allow-merged` can bypass this check

"#]]);

    env.but("commit --below wt-merged -m 'onto merged'")
        .env("NO_BG_TASKS", "1")
        .assert()
        .failure()
        .stdout_eq(snapbox::str![])
        .stderr_eq(snapbox::str![[r#"
Error: Branch 'A' is merged upstream

Hint: Most likely you want `but pull`, which updates the workspace and removes landed work. In rare cases `--allow-merged` can bypass this check

"#]]);
}

/// A worktree has the lower branch `A` of a stack checked out, and the target fast-forwarded
/// over it. `A` landed, so it is refused although its commits now show under `B`.
#[test]
fn commit_to_a_worktree_on_a_landed_lower_branch_is_refused() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);
    env.but("branch new -A A B").assert().success();
    env.file("b.txt", "b");
    env.but("commit -b B -m 'on B'").assert().success();
    env.invoke_git("update-ref refs/remotes/origin/main A");
    let wt = env.app_data_dir().join("worktrees");
    but_testsupport::invoke_bash_at_dir(
        &format!(
            r#"git worktree add -q "{wt}/wt-lower" A"#,
            wt = wt.display()
        ),
        env.projects_root(),
    );
    env.file("file.txt", "Some text");

    env.but("commit -b wt-lower -m 'onto landed'")
        .env("NO_BG_TASKS", "1")
        .assert()
        .failure()
        .stdout_eq(snapbox::str![])
        .stderr_eq(snapbox::str![[r#"
Error: Branch 'A' is merged upstream

Hint: Most likely you want `but pull`, which updates the workspace and removes landed work. In rare cases `--allow-merged` can bypass this check

"#]]);
}

/// A worktree has the pushed and landed `A` checked out while the empty `B` names the same commit
/// in the workspace. That doesn't make `A` a new branch, so it is still refused.
#[test]
fn commit_to_a_worktree_on_a_landed_branch_below_an_empty_one_is_refused() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);
    env.but("branch new -A A B").assert().success();
    env.invoke_git("update-ref refs/remotes/origin/A A");
    env.invoke_git("update-ref refs/remotes/origin/main A");
    let wt = env.app_data_dir().join("worktrees").join("wt-landed");
    but_testsupport::invoke_bash_at_dir(
        &format!(
            r#"git worktree add -q "{wt}" A && echo new >"{wt}/new.txt""#,
            wt = wt.display()
        ),
        env.projects_root(),
    );

    env.but("commit -m 'onto landed'")
        .current_dir(&wt)
        .env("NO_BG_TASKS", "1")
        .assert()
        .failure()
        .stdout_eq(snapbox::str![])
        .stderr_eq(snapbox::str![[r#"
Error: Branch 'A' is merged upstream

Hint: Most likely you want `but pull`, which updates the workspace and removes landed work. In rare cases `--allow-merged` can bypass this check

"#]]);
}

/// The target fast-forwarded over stack `A`, so a new branch made on `A`'s tip rests on the
/// target with nothing of its own that landed, and taking commits isn't refused.
#[test]
fn commit_to_a_new_worktree_branch_on_a_landed_stack_tip() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);
    env.invoke_git("update-ref refs/remotes/origin/main A");
    let wt = env.app_data_dir().join("worktrees").join("wt-fresh");
    but_testsupport::invoke_bash_at_dir(
        &format!(
            r#"git worktree add -q -b fresh "{wt}" A && echo new >"{wt}/new.txt""#,
            wt = wt.display()
        ),
        env.projects_root(),
    );

    env.but("commit -m 'onto landed'")
        .current_dir(&wt)
        .env("NO_BG_TASKS", "1")
        .assert()
        .success()
        .stderr_eq(snapbox::str![])
        .stdout_eq(snapbox::str![[r#"
Created commit usl on branch 'fresh'

"#]]);
}

/// A dirty file literally named `@` competes with the uncommitted area instead of silently
/// shadowing it, the same way a file sharing a worktree's name does.
#[test]
fn commit_uncommitted_area_with_a_file_named_at_is_ambiguous() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);
    env.file("@", "contents\n");
    env.file("other.txt", "more\n");

    env.but("commit @ -m 'which one'")
        .assert()
        .failure()
        .stdout_eq(snapbox::str![])
        .stderr_eq(snapbox::str![[r#"
Error: Ambiguous uncommitted change '@', matches multiple items

Hint: Use a longer ID to disambiguate. A path starting with `./` or `../` is read only from the current directory.

"#]]);
}

// regression test for https://linear.app/gitbutler/issue/GB-1948/repo-borked-after-committing-in-sbm
#[test]
fn committing_twice_to_checked_out_workspace_branch_in_single_branch_mode_keeps_status_valid() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);

    env.but("switch A").assert().success();

    env.but("commit --no-message -b A").assert().success();

    // One commit on the checked-out branch leaves the workspace commit stale by one.
    env.but("status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [A] [HEAD]
┊●   orn (no commit message) (no changes)
┊●   tpm add A
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);

    env.but("commit --no-message -b A").assert().success();

    // The second commit puts the branch two ahead of the workspace commit, the shape that
    // used to corrupt the graph.
    env.but("status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [A] [HEAD]
┊●   mwn (no commit message) (no changes)
┊●   orn (no commit message) (no changes)
┊●   tpm add A
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);
}

#[test]
fn committing_above_another_branch_and_naming_the_new_branch() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);

    env.but("commit --above A --no-message -b top")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
Created commit orn on new branch 'top'

"#]]);

    env.but("status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ to [top]
┊●   orn (no commit message) (no changes)
┊│
┊├┄ g0 [A]
┊●   tpm add A
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);

    env.but("commit --below A --no-message -b bottom")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
Created commit tqv on new branch 'bottom'

"#]]);

    env.but("status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ to [top]
┊●   orn (no commit message) (no changes)
┊│
┊├┄ g0 [A]
┊●   tpm add A
┊│
┊├┄ bo [bottom]
┊●   tqv (no commit message) (no changes)
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);
}

#[test]
fn committing_above_another_branch_and_naming_the_new_branch_with_invalid_name() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("two-stacks");
    env.setup_metadata(&["A", "B"]);

    env.but("commit --above A --no-message -b B")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: A branch named 'B' is already applied

Hint: Pick another name

"#]]);

    env.but("unapply B").assert().success();

    env.but("commit --above A --no-message -b B")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: A branch named 'B' exists but is not applied

Hint: Pick another name, or run `but apply B` if you meant that branch

"#]]);
}

#[test]
fn cannot_split_stack_by_committing_above_on_new_branch() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("zero-stacks");
    env.setup_metadata(&[]);

    env.but("commit -m 'one'").assert().success();
    env.but("commit -m 'two'").assert().success();

    env.but("status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ br [a-branch-1]
┊●   nxy two (no changes)
┊●   tqv one (no changes)
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);

    env.but("commit --no-message --above tqv -b new-branch")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: Cannot use `-b/--branch` when committing relative to commits

"#]]);

    env.but("commit --no-message --above tqv -b")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: Cannot use `-b/--branch` when committing relative to commits

"#]]);
}

#[test]
fn cannot_split_worktree_by_committing_above_on_new_branch() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("zero-stacks");
    env.setup_metadata(&[]);

    env.but("wt new").assert().success();

    env.but("status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ br:@ [uncommitted] {a-branch-1} (no changes)
┊├┄ br [a-branch-1] (no commits)
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but branch new` to create a new branch to work on

"#]]);

    env.but("commit --no-message --below br -b new-branch")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: Cannot use `-b/--branch` when committing relative to worktrees

"#]]);

    env.but("commit --no-message --below br -b")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: Cannot use `-b/--branch` when committing relative to worktrees

"#]]);
}

/// A branch below a worktree's checkout is a `--branch` target of its own, like a stack's
/// lower branch: the commit lands on its tip and the checkout's commit is rebased on top.
#[test]
fn commit_b_targets_a_lower_worktree_branch() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("two-stacks");
    env.setup_metadata(&["A", "B"]);
    env.but("status").assert().success();
    crate::command::util::add_worktree_with_lower_branch(&env, "wt-inside", "A");
    env.file("main.txt", "from the main checkout\n");

    env.but("commit -b wt-lower -m 'onto the lower branch'")
        .assert()
        .stderr_eq(snapbox::str![])
        .stdout_eq(snapbox::str![[r#"
Created commit nuy on branch 'wt-lower'

"#]]);
    snapbox::assert_data_eq!(
        env.git_log(),
        snapbox::str![[r#"
*   b963596 (HEAD -> gitbutler/workspace) GitButler Workspace Commit
|/  
| * d3e2ba3 (B) add B
| | * d1e317c (wt-inside) add W2
| | * 83e1b27 (wt-lower) onto the lower branch
| | * 580bef0 add W
| |/  
|/|   
* | 9477ae7 (A) add A
|/  
* 0dc3733 (origin/main, origin/HEAD, main, gitbutler/target) add M

"#]]
    );
}

/// Below a lower worktree branch means a new branch there, like below a stack's branch, ordered
/// within the worktree's lane rather than at the tip of the worktree's checkout.
#[test]
fn commit_below_a_lower_worktree_branch() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("two-stacks");
    env.setup_metadata(&["A", "B"]);
    env.but("status").assert().success();
    crate::command::util::add_worktree_with_lower_branch(&env, "wt-inside", "A");
    env.file("main.txt", "from the main checkout\n");

    env.but("commit --below wt-lower -m 'below the lower branch'")
        .assert()
        .success()
        .stderr_eq(snapbox::str![])
        .stdout_eq(snapbox::str![[r#"
Created commit szp on new branch 'a-branch-1'

"#]]);
    snapbox::assert_data_eq!(
        env.git_log(),
        snapbox::str![[r#"
*   b963596 (HEAD -> gitbutler/workspace) GitButler Workspace Commit
|/  
| * d3e2ba3 (B) add B
| | * 74136d7 (wt-inside) add W2
| | * 49b730a (wt-lower) add W
| | * dd4ddaf (a-branch-1) below the lower branch
| |/  
|/|   
* | 9477ae7 (A) add A
|/  
* 0dc3733 (origin/main, origin/HEAD, main, gitbutler/target) add M

"#]]
    );
    env.but("status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊ ╭┄ wt:@ [uncommitted] {wt-inside} (no changes)
┊ ├┄ wt [wt-inside]
┊ ●   ntk add W2
┊ │
┊ ├┄ lo [wt-lower]
┊ ●   nsn add W
┊ │
┊ ├┄ br [a-branch-1]
┊ ●   szp below the lower branch
┊╭╯
┊├┄ g0 [A]
┊●   tpm add A
├╯
┊
┊╭┄ h0 [B]
┊●   lrm add B
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);
}

#[test]
fn single_branch_mode_committing_to_new_branches() {
    let env = Sandbox::open_with_default_settings("single-branch-mode");

    // committing creates a new unstacked branch
    // without entering workspace
    env.but("commit -b middle -m 'on middle'")
        .assert()
        .success();

    env.but("status -f")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ mi [middle] [HEAD]
┊●   lsm on middle (no changes)
├╯
┊
┴ b1540e5 (common base, main, origin/main) 2000-01-02 M

Hint: run `but help` for all commands

"#]]);

    snapbox::assert_data_eq!(
        env.git_log(),
        snapbox::str![[r#"
* 8b08d79 (HEAD -> middle) on middle
* b1540e5 (origin/main, origin/HEAD, main, gitbutler/target) M
* e31e6ca add init

"#]]
    );

    // we can continue committing to the same branch
    env.but("commit -b middle -m 'also on middle'")
        .assert()
        .success();

    env.but("status -f")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ mi [middle] [HEAD]
┊●   qzl also on middle (no changes)
┊●   lsm on middle (no changes)
├╯
┊
┴ b1540e5 (common base, main, origin/main) 2000-01-02 M

Hint: run `but help` for all commands

"#]]);

    snapbox::assert_data_eq!(
        env.git_log(),
        snapbox::str![[r#"
* d91fc46 (HEAD -> middle) also on middle
* 8b08d79 on middle
* b1540e5 (origin/main, origin/HEAD, main, gitbutler/target) M
* e31e6ca add init

"#]]
    );

    // we can commit to a new branch above
    env.but("commit -b top --above middle -m 'on top'")
        .assert()
        .success();

    env.but("status -f")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ to [top] [HEAD]
┊●   prq on top (no changes)
┊│
┊├┄ mi [middle]
┊●   qzl also on middle (no changes)
┊●   lsm on middle (no changes)
├╯
┊
┴ b1540e5 (common base, main, origin/main) 2000-01-02 M

Hint: run `but help` for all commands

"#]]);

    snapbox::assert_data_eq!(
        env.git_log(),
        snapbox::str![[r#"
* 7c680a7 (HEAD -> top) on top
* d91fc46 (middle) also on middle
* 8b08d79 on middle
* b1540e5 (origin/main, origin/HEAD, main, gitbutler/target) M
* e31e6ca add init

"#]]
    );

    // we can commit to a new branch below
    env.but("commit -b bottom --below middle -m 'on bottom'")
        .assert()
        .success();

    env.but("status -f")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ to [top] [HEAD]
┊●   prq on top (no changes)
┊│
┊├┄ mi [middle]
┊●   qzl also on middle (no changes)
┊●   l#0 on middle (no changes)
┊│
┊├┄ bo [bottom]
┊●   l#1 on bottom (no changes)
├╯
┊
┴ b1540e5 (common base, main, origin/main) 2000-01-02 M

Hint: run `but help` for all commands

"#]]);

    snapbox::assert_data_eq!(
        env.git_log(),
        snapbox::str![[r#"
* 2388a3a (HEAD -> top) on top
* 1c81de8 (middle) also on middle
* 2596ebb on middle
* ff665ad (bottom) on bottom
* b1540e5 (origin/main, origin/HEAD, main, gitbutler/target) M
* e31e6ca add init

"#]]
    );

    // committing to a new unstacked branch enters workspace
    env.but("commit -b my-second-branch -m 'on new branch'")
        .assert()
        .success();

    env.but("status -f")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ my [my-second-branch]
┊●   l#0 on new branch (no changes)
├╯
┊
┊╭┄ to [top]
┊●   prq on top (no changes)
┊│
┊├┄ mi [middle]
┊●   qzl also on middle (no changes)
┊●   l#1 on middle (no changes)
┊│
┊├┄ bo [bottom]
┊●   l#2 on bottom (no changes)
├╯
┊
┴ b1540e5 (common base, main, origin/main) 2000-01-02 M

Hint: run `but help` for all commands

"#]]);

    snapbox::assert_data_eq!(
        env.git_log(),
        snapbox::str![[r#"
*   91864f5 (HEAD -> gitbutler/workspace) GitButler Workspace Commit
|/  
| * 2388a3a (top) on top
| * 1c81de8 (middle) also on middle
| * 2596ebb on middle
| * ff665ad (bottom) on bottom
* | f194feb (my-second-branch) on new branch
|/  
* b1540e5 (origin/main, origin/HEAD, main, gitbutler/target) M
* e31e6ca add init

"#]]
    );
}

#[test]
fn single_branch_mode_committing_and_switching_to_new_branches() {
    let env = Sandbox::open_with_default_settings("single-branch-mode");

    // create the first branch, this should automatically switch
    env.but("commit -b one -m 'on one'").assert().success();

    env.but("status -f")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ on [one] [HEAD]
┊●   lsm on one (no changes)
├╯
┊
┴ b1540e5 (common base, main, origin/main) 2000-01-02 M

Hint: run `but help` for all commands

"#]]);

    snapbox::assert_data_eq!(
        env.git_log(),
        snapbox::str![[r#"
* 26559e2 (HEAD -> one) on one
* b1540e5 (origin/main, origin/HEAD, main, gitbutler/target) M
* e31e6ca add init

"#]]
    );

    // create a second branch and switch to it, without entering workspace
    env.but("commit --switch -b two -m 'on two'")
        .assert()
        .success();

    env.but("status -f")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ tw [two] [HEAD]
┊●   lsm on two (no changes)
├╯
┊
┴ b1540e5 (common base, main, origin/main) 2000-01-02 M

Hint: run `but help` for all commands

"#]]);

    snapbox::assert_data_eq!(
        env.git_log(),
        snapbox::str![[r#"
* 26559e2 (one) on one
| * 5ec2cd8 (HEAD -> two) on two
|/  
* b1540e5 (origin/main, origin/HEAD, main, gitbutler/target) M
* e31e6ca add init

"#]]
    );

    // enter workspace
    env.but("apply one").assert().success();

    env.but("status -f")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ tw [two]
┊●   l#0 on two (no changes)
├╯
┊
┊╭┄ on [one]
┊●   l#1 on one (no changes)
├╯
┊
┴ b1540e5 (common base, main, origin/main) 2000-01-02 M

Hint: run `but help` for all commands

"#]]);

    snapbox::assert_data_eq!(
        env.git_log(),
        snapbox::str![[r#"
*   df3d65b (HEAD -> gitbutler/workspace) GitButler Workspace Commit
|/  
| * 26559e2 (one) on one
* | 5ec2cd8 (two) on two
|/  
* b1540e5 (origin/main, origin/HEAD, main, gitbutler/target) M
* e31e6ca add init

"#]]
    );

    // create a third branch and switch to it
    env.but("commit --switch -b three -m 'on three'")
        .assert()
        .success();

    env.but("status -f")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ th [three] [HEAD]
┊●   lsm on three (no changes)
├╯
┊
┴ b1540e5 (common base, main, origin/main) 2000-01-02 M

Hint: run `but help` for all commands

"#]]);

    snapbox::assert_data_eq!(
        env.git_log(),
        snapbox::str![[r#"
*   df3d65b (gitbutler/workspace) GitButler Workspace Commit
|/  
| * 26559e2 (one) on one
* | 5ec2cd8 (two) on two
|/  
| * 6e48c63 (HEAD -> three) on three
|/  
* b1540e5 (origin/main, origin/HEAD, main, gitbutler/target) M
* e31e6ca add init

"#]]
    );

    // can switch back to the workspace
    env.but("switch --workspace").assert().success();

    env.but("status -f")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ tw [two]
┊●   l#0 on two (no changes)
├╯
┊
┊╭┄ on [one]
┊●   l#1 on one (no changes)
├╯
┊
┊╭┄ th [three]
┊●   l#2 on three (no changes)
├╯
┊
┴ b1540e5 (common base, main, origin/main) 2000-01-02 M

Hint: run `but help` for all commands

"#]]);

    snapbox::assert_data_eq!(
        env.git_log(),
        snapbox::str![[r#"
*-.   e637f72 (HEAD -> gitbutler/workspace) GitButler Workspace Commit
|/ /  
| | * 6e48c63 (three) on three
| * | 26559e2 (one) on one
| |/  
* / 5ec2cd8 (two) on two
|/  
* b1540e5 (origin/main, origin/HEAD, main, gitbutler/target) M
* e31e6ca add init

"#]]
    );

    // can commit to an existing branch and switch to it
    env.but("commit --switch -b one -m 'new commit on one'")
        .assert()
        .success();

    env.but("status -f")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ on [one] [HEAD]
┊●   mmx new commit on one (no changes)
┊●   lsm on one (no changes)
├╯
┊
┴ b1540e5 (common base, main, origin/main) 2000-01-02 M

Hint: run `but help` for all commands

"#]]);

    snapbox::assert_data_eq!(
        env.git_log(),
        snapbox::str![[r#"
*-.   d6c3a92 (gitbutler/workspace) GitButler Workspace Commit
|/ /  
| | * 6e48c63 (three) on three
| * | 9791c42 (HEAD -> one) new commit on one
| * | 26559e2 on one
| |/  
* / 5ec2cd8 (two) on two
|/  
* b1540e5 (origin/main, origin/HEAD, main, gitbutler/target) M
* e31e6ca add init

"#]]
    );

    // cannot commit to branches that aren't applied to switched to
    env.but("commit --switch -b two -m 'new commit on two'")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: A branch named 'two' exists but is not applied

Hint: Pick another name, or run `but apply two` if you meant that branch

"#]]);
}

#[test]
fn single_branch_mode_committing_above_a_lower_branch() {
    let env = Sandbox::open_with_default_settings("single-branch-mode");

    env.but("commit -b bottom -m 'on bottom'")
        .assert()
        .success();
    env.but("commit -b top --above bottom -m 'on top'")
        .assert()
        .success();
    env.but("commit -b middle --above bottom -m 'on middle'")
        .assert()
        .success();

    assert_eq!(
        env.invoke_git("symbolic-ref --short HEAD"),
        "top",
        "creating a branch above a lower branch must preserve the checked-out branch"
    );

    env.but("status -f")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ to [top] [HEAD]
┊●   y#0 on top (no changes)
┊│
┊├┄ mi [middle]
┊●   y#1 on middle (no changes)
┊│
┊├┄ bo [bottom]
┊●   lsm on bottom (no changes)
├╯
┊
┴ b1540e5 (common base, main, origin/main) 2000-01-02 M

Hint: run `but help` for all commands

"#]]);

    snapbox::assert_data_eq!(
        env.git_log(),
        snapbox::str![[r#"
* 29f7e52 (HEAD -> top) on top
* c5ca33e (middle) on middle
* ff665ad (bottom) on bottom
* b1540e5 (origin/main, origin/HEAD, main, gitbutler/target) M
* e31e6ca add init

"#]]
    );
}

#[test]
fn single_branch_mode_cannot_committing_above_branch_with_switch() {
    let env = Sandbox::open_with_default_settings("single-branch-mode");

    env.but("commit -b middle -m 'on middle'")
        .assert()
        .success();

    env.but("commit --switch -b top --above middle -m 'on middle'")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
error: the argument '--switch' cannot be used with '--above <BRANCH_OR_COMMIT>'

...
"#]]);
    env.but("branch new --switch top --above middle")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
error: the argument '--switch' cannot be used with '--above <BRANCH_OR_COMMIT>'

...
"#]]);
}

#[test]
fn message_from_file() -> anyhow::Result<()> {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);
    env.file("file.txt", "Some text");
    // Outside the worktree, as a message file inside it would be committed too.
    let message_dir = tempfile::tempdir()?;
    let message_file = message_dir.path().join("msg.txt");
    std::fs::write(&message_file, "subject\n\nbody line\n\n")?;

    env.but("commit -F").arg(&message_file).assert().success();

    // Surrounding blank lines are trimmed, and the message file is not part of the commit.
    env.but("show ssv")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
Commit:    59f9100b55ead469f581c03150de0cf0bddb10f0
Change-ID: ssvtnomvyusxrxwspzwsqkssnkmsnylz
Author:    author <author@example.com>
Date:      2000-01-02 00:00:00 +0000 ([Y] ago)
Committer: committer <committer@example.com>

subject

body line

Files changed:
  A file.txt

"#]]);
    Ok(())
}

#[test]
fn message_from_stdin() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);
    env.file("file.txt", "Some text");

    env.but("commit -F -")
        .stdin("from stdin\n")
        .assert()
        .success();

    // `-` reads the message from stdin.
    env.but("show ssv")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
Commit:    502eb89b82cb51905d5532aaf6df58f4f1ba991e
Change-ID: ssvtnomvyusxrxwspzwsqkssnkmsnylz
Author:    author <author@example.com>
Date:      2000-01-02 00:00:00 +0000 ([Y] ago)
Committer: committer <committer@example.com>

from stdin

Files changed:
  A file.txt

"#]]);
}

#[test]
fn message_file_missing_is_bad_input() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);
    env.file("file.txt", "Some text");

    // The path is shown as typed; the OS error text varies by platform.
    env.but("commit -F nope.txt")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: Bad input for '--file'

Could not read message from 'nope.txt': [..]

"#]]);
}

#[test]
fn message_file_conflicts_with_message() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);

    // Like `git commit`, only one message source may be given.
    env.but("commit -F msg.txt -m x")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
error: the argument '--file <FILE>' cannot be used with '--message <MESSAGE>'

Usage: but commit --file <FILE> [CHANGES]...

For more information, try '--help'.

Examples:
  but commit -b <branch> -m "message"                    # commit onto a branch (created if needed)
  but commit -b <branch> -m "message" <file-or-hunk>...  # commit only the given changes
  but commit -m "message"                                # commit when only one stack is applied

"#]]);
}

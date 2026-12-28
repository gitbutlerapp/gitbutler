use anyhow::Context as _;
use snapbox::{IntoData as _, str};

use super::util::enter_edit_mode_with_conflicted_commit;
use crate::{
    command::util::{conflicted_commit_cli_id, sandbox_with_conflicted_commit},
    utils::{CommandExt, Sandbox},
};

fn current_branch_name(env: &Sandbox) -> String {
    let repo = env.open_repo();
    repo.rev_parse_single("HEAD")
        .context("HEAD should resolve")
        .unwrap();
    repo.head_name()
        .unwrap()
        .map(|name| name.as_ref().shorten().to_string())
        .context("HEAD should point to a branch")
        .unwrap()
}

#[test]
fn resolve_status_and_finish_work_in_edit_mode() {
    let env = enter_edit_mode_with_conflicted_commit();

    env.but("resolve status")
        .assert()
        .success()
        .stderr_eq(str![""]);

    env.file("file.txt", "resolved content\n");
    env.invoke_git("add file.txt");

    env.but("resolve finish")
        .assert()
        .success()
        .stderr_eq(str![""])
        .stdout_eq(str![[r#"
✓ Conflict resolution finalized successfully!
The commit has been updated with your resolved changes.
No conflict markers remain in the resolved files.
Workspace restored; uncommitted changes intact: uncommitted.txt
No conflicted commits remain.

"#]]);

    assert_eq!(current_branch_name(&env), "gitbutler/workspace");
}

#[test]
fn resolve_is_refused_before_it_starts_if_a_branch_is_damaged() {
    let env = sandbox_with_conflicted_commit();
    let commit = conflicted_commit_cli_id(&env);
    env.file(".git/refs/heads/damaged", "");
    (env.but("resolve").arg(&commit).assert())
        .failure()
        .stderr_eq(str![[r#"
...
[..]The reference at "refs/heads/damaged" could not be decoded[..]
...
"#]]);
    assert_eq!(
        current_branch_name(&env),
        "gitbutler/workspace",
        "it didn't start, so the workspace stays checked out"
    );
}

#[test]
fn resolve_finish_reports_leftover_markers_and_uncommitted_paths() {
    let env = enter_edit_mode_with_conflicted_commit();

    // A "resolution" that leaves conflict markers behind.
    env.file(
        "file.txt",
        "<<<<<<< ours\nline 2\n=======\nline two\n>>>>>>> theirs\n",
    );
    env.invoke_git("add file.txt");

    env.but("resolve finish")
        .assert()
        .success()
        .stderr_eq(str![""])
        .stdout_eq(str![[r#"
✓ Conflict resolution finalized successfully!
The commit has been updated with your resolved changes.
✗ file.txt still contains conflict markers — resolve it again if that was not intentional
Workspace restored; uncommitted changes intact: uncommitted.txt
No conflicted commits remain.

"#]]);

    assert_eq!(current_branch_name(&env), "gitbutler/workspace");
}

#[test]
fn resolve_finish_reports_every_remaining_conflicted_commit() {
    let env = Sandbox::init_scenario_with_target_and_default_settings(
        "pull-conflicts-in-both-branches-of-stack",
    );
    env.setup_metadata_at_target(&["A"], "main");
    env.but("pull").assert().success();

    let status = super::util::status_json(&env);
    let conflicted_bottom_commit = status["stacks"]
        .as_array()
        .context("status stacks should be an array")
        .unwrap()
        .iter()
        .flat_map(|stack| stack["branches"].as_array().into_iter().flatten())
        .flat_map(|branch| branch["commits"].as_array().into_iter().flatten())
        .find(|commit| {
            commit["conflicted"].as_bool() == Some(true)
                && commit["message"].as_str() == Some("bottom change")
        })
        .and_then(|commit| commit["cliId"].as_str())
        .context("should find the conflicted bottom commit")
        .unwrap();

    env.but(format!("resolve {conflicted_bottom_commit}"))
        .assert()
        .success();
    env.file("bottom.txt", "resolved bottom\n");
    env.invoke_git("add bottom.txt");

    env.but("resolve finish")
        .assert()
        .success()
        .stderr_eq(str![""])
        .stdout_eq(str![[r#"
✓ Conflict resolution finalized successfully!
The commit has been updated with your resolved changes.
No conflict markers remain in the resolved files.
Workspace restored; no uncommitted changes.

Remaining conflicted commits (oldest first):
  Branch: A
    ● [..] [conflict] top change
Resolve the next commit with but resolve [..].

"#]]);
}

/// A worktree's conflict is seen from edit mode too, so it isn't new when finishing, and it is
/// left to resolve with the command that can reach it.
#[test]
fn resolve_finish_lists_a_worktree_conflict_as_remaining_not_new() {
    let env = Sandbox::open_scenario_with_target_and_default_settings(
        "two-conflicted-commits-in-one-branch",
    );
    // The first read archives every worktree already on disk.
    env.but("status").assert().success();
    env.invoke_bash(format!(
        r#"
        git worktree add -q -b 0-worktree "{wt}" main~1
        (cd "{wt}" && echo worktree >shared.txt && git commit -q -am "worktree change")
        "#,
        wt = env.app_data_dir().join("worktrees/0-worktree").display()
    ));
    env.but("pull").assert().success().stdout_eq(str![[r#"
...
To resolve conflicts:
  `0-worktree` is in a worktree. Run `but resolve conflicts 0-worktree`, then `but resolve apply <path>:<N> --commit 0-worktree`
  1. Start with: `but resolve tnr`. Worktree files show no conflict markers until this checks the commit out
...
"#]]);

    env.but("resolve tnr").assert().success();
    env.but("resolve conflicts 0-worktree")
        .assert()
        .success()
        .stdout_eq(str![[r#"
Conflicts in commit [..] on branch 0-worktree
...
"#]]);
    env.file("shared.txt", "resolved\n");
    env.invoke_git("add shared.txt");
    env.but("resolve finish")
        .assert()
        .success()
        .stdout_eq(str![[r#"
✓ Conflict resolution finalized successfully!
The commit has been updated with your resolved changes.
No conflict markers remain in the resolved files.
Workspace restored; no uncommitted changes.

Remaining conflicted commits (oldest first):
  Branch: 0-worktree
    ● [..] worktree change
  Branch: A
    ● run [conflict] newer change
Resolve the next commit with but resolve run.

"#]]);

    env.but("resolve run").assert().success();
    env.file("shared.txt", "resolved\n");
    env.invoke_git("add shared.txt");
    env.but("resolve finish")
        .assert()
        .success()
        .stdout_eq(str![[r#"
...
Remaining conflicted commits (oldest first):
  Branch: 0-worktree
    ● [..] worktree change
Resolve the next commit with but resolve conflicts [..].

"#]]);
}

/// A worktree can rest on a stack, whose conflicts then have to go first: resolving them can
/// conflict the worktree's commit again.
#[test]
fn resolve_conflicts_starts_with_the_stack_a_worktree_rests_on() {
    let env = Sandbox::open_scenario_with_target_and_default_settings(
        "two-conflicted-commits-in-one-branch",
    );
    // The first read archives every worktree already on disk.
    env.but("status").assert().success();
    env.invoke_bash(format!(
        r#"
        git worktree add -q -b 0-worktree "{wt}" A
        (cd "{wt}" && echo worktree >shared.txt && git commit -q -am "worktree change")
        "#,
        wt = env.app_data_dir().join("worktrees/0-worktree").display()
    ));
    env.but("pull").assert().success();

    env.but("resolve conflicts")
        .assert()
        .success()
        .stdout_eq(str![[r#"
Conflicts in commit [..] on branch A
...
"#]]);
}

#[test]
fn resolve_finish_json_deduplicates_shared_conflicts() {
    let env = Sandbox::init_scenario_with_target_and_default_settings(
        "pull-conflicts-in-both-branches-of-stack",
    );
    env.setup_metadata_at_target(&["A"], "main");
    env.but("pull").assert().success();

    let status = super::util::status_json(&env);
    let branch = super::util::find_branch(&status, "A");
    let conflicted_top_commit = branch["commits"]
        .as_array()
        .context("branch commits should be an array")
        .unwrap()
        .iter()
        .find(|commit| {
            commit["conflicted"].as_bool() == Some(true)
                && commit["message"].as_str() == Some("top change")
        })
        .and_then(|commit| commit["cliId"].as_str())
        .context("should find the conflicted top commit")
        .unwrap();

    env.but(format!("resolve {conflicted_top_commit}"))
        .assert()
        .success();
    env.file("top.txt", "resolved top\n");
    env.invoke_git("add top.txt");

    let output = super::util::but_std_cmd(&env, "resolve --json finish")
        .output()
        .unwrap();
    assert!(output.status.success(), "resolve finish should succeed");
    let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        json["total_remaining_conflicted_commits"], 1,
        "the shared bottom conflict should be counted once"
    );
    assert_eq!(
        json["resolution_queue"]
            .as_array()
            .context("resolution_queue should be an array")
            .unwrap()
            .len(),
        1,
        "the resolution queue should contain unique commits"
    );
    assert_eq!(
        json["count"], 0,
        "an existing conflict should not be classified as new"
    );
    assert_eq!(
        json["newly_conflicted_commits"]
            .as_array()
            .context("newly_conflicted_commits should be an array")
            .unwrap()
            .len(),
        0,
        "the legacy newly-conflicted field should remain present"
    );
}

#[test]
fn agent_resolve_finish_json_includes_result_and_status() {
    let env = enter_edit_mode_with_conflicted_commit();
    env.file("file.txt", "resolved content\n");
    env.invoke_git("add file.txt");

    let output = env
        .but("resolve --json finish --status-after")
        .as_agent()
        .allow_json()
        .assert()
        .success();
    let json: serde_json::Value = serde_json::from_slice(&output.get_output().stdout).unwrap();
    assert!(
        json["result"].is_object(),
        "agent output should retain the resolve result"
    );
    assert!(
        json["status"]["stacks"].is_array(),
        "agent output should include resulting workspace status"
    );
}

#[test]
fn agent_resolve_finish_json_status_tracks_rebased_conflict_queue() {
    let env = Sandbox::init_scenario_with_target_and_default_settings(
        "pull-conflicts-in-both-branches-of-stack",
    );
    env.setup_metadata_at_target(&["A"], "main");
    env.but("pull").assert().success();

    let status = super::util::status_json(&env);
    let branch = super::util::find_branch(&status, "A");
    let commits = branch["commits"]
        .as_array()
        .context("branch commits should be an array")
        .unwrap();
    let conflicted_top_commit = commits
        .iter()
        .find(|commit| {
            commit["conflicted"].as_bool() == Some(true)
                && commit["message"].as_str() == Some("top change")
        })
        .context("should find the conflicted top commit")
        .unwrap();
    let top_commit_id_before = conflicted_top_commit["commitId"]
        .as_str()
        .context("top commit should have a full commit ID")
        .unwrap()
        .to_owned();
    let conflicted_bottom_commit = status["stacks"]
        .as_array()
        .context("status stacks should be an array")
        .unwrap()
        .iter()
        .flat_map(|stack| stack["branches"].as_array().into_iter().flatten())
        .flat_map(|branch| branch["commits"].as_array().into_iter().flatten())
        .find(|commit| {
            commit["conflicted"].as_bool() == Some(true)
                && commit["message"].as_str() == Some("bottom change")
        })
        .and_then(|commit| commit["cliId"].as_str())
        .context("should find the conflicted bottom commit")
        .unwrap()
        .to_owned();

    env.but(format!("resolve {conflicted_bottom_commit}"))
        .assert()
        .success();
    env.file("bottom.txt", "resolved bottom\n");
    env.invoke_git("add bottom.txt");

    let output = env
        .but("resolve --json finish --status-after")
        .as_agent()
        .allow_json()
        .assert()
        .success();
    let json: serde_json::Value = serde_json::from_slice(&output.get_output().stdout).unwrap();

    let queue = json["result"]["resolution_queue"]
        .as_array()
        .context("resolution_queue should be an array")
        .unwrap();
    assert_eq!(
        queue.len(),
        1,
        "only the rebased top conflict should remain"
    );
    let queued_top = &queue[0];
    assert!(
        queued_top["commit_message"]
            .as_str()
            .is_some_and(|message| message.ends_with("top change")),
        "the queue should identify the remaining top conflict"
    );
    assert_ne!(
        queued_top["commit_id"].as_str(),
        Some(top_commit_id_before.as_str()),
        "finishing the bottom conflict should rebase the top commit"
    );
    assert_eq!(
        json["result"]["total_remaining_conflicted_commits"], 1,
        "the result should count the remaining top conflict once"
    );

    let status_branch = super::util::find_branch(&json["status"], "A");
    let status_top = status_branch["commits"]
        .as_array()
        .context("status branch commits should be an array")
        .unwrap()
        .iter()
        .find(|commit| {
            commit["message"]
                .as_str()
                .is_some_and(|message| message.ends_with("top change"))
        })
        .context("status should contain the rebased top commit")
        .unwrap();
    assert_eq!(
        status_top["conflicted"].as_bool(),
        Some(true),
        "the rebased top commit should remain conflicted"
    );
    assert_eq!(
        status_top["commitId"], queued_top["commit_id"],
        "status and the result queue should expose the same fresh commit ID"
    );
    assert_eq!(
        status_top["cliId"], queued_top["commit_short_id"],
        "status and the result queue should expose the same actionable selector"
    );
}

#[test]
fn resolve_of_a_commit_says_so_in_edit_mode() {
    let env = enter_edit_mode_with_conflicted_commit();

    // Commits can't be looked up in this mode, which would otherwise be the error.
    env.but("resolve d5fa75c")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: You are in conflict resolution mode. Finish with `but resolve finish` or cancel with `but resolve cancel` first.

"#]]);
}

#[test]
fn resolve_cancel_works_in_edit_mode() {
    let env = enter_edit_mode_with_conflicted_commit();

    env.but("resolve cancel --force")
        .assert()
        .stderr_eq(str![""])
        .success();
    assert_eq!(current_branch_name(&env), "gitbutler/workspace");
}

#[test]
fn resolve_cancel_prints_json() {
    let env = enter_edit_mode_with_conflicted_commit();

    env.but("resolve cancel --force --json")
        .allow_json()
        .assert()
        .success()
        .stderr_eq(str![""])
        .stdout_eq(str![[r#"
{
  "cancelled": true
}

"#]]);
    assert_eq!(current_branch_name(&env), "gitbutler/workspace");
}

#[test]
fn resolve_cancel_requires_force_when_changes_were_made() {
    let env = enter_edit_mode_with_conflicted_commit();

    env.file("file.txt", "resolved content with additional edits\n");

    env.but("resolve cancel")
        .assert()
        .failure()
        .stderr_eq(str![[r#"
There are changes that differ from the original commit you were editing. Canceling will drop those changes.

If you want to go through with this, please re-run with `--force`.

If you want to keep the changes you have made, consider finishing the resolution and then moving the changes with `but squash`.

"#]]);

    env.but("resolve cancel --force")
        .assert()
        .success()
        .stderr_eq(str![""]);

    assert_eq!(current_branch_name(&env), "gitbutler/workspace");
}

/// A sandbox with real checkout-produced conflicts on `commit.txt` and `second.txt`
/// (`UU`) and an unrelated uncommitted change to `other.txt`.
fn sandbox_with_conflicted_uncommitted_files() -> Sandbox {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);
    env.file("commit.txt", "first\n");
    env.file("second.txt", "first\n");
    env.but("commit -b A -m first").assert().success();
    env.file("commit.txt", "second\n");
    env.file("second.txt", "second\n");
    env.but("commit -b A -m second").assert().success();
    let commit_id = env.invoke_git("rev-parse refs/heads/A");
    env.file("commit.txt", "would conflict\n");
    env.file("second.txt", "would conflict\n");
    env.but(format!("discard {commit_id}")).assert().success();
    env.file("other.txt", "unrelated\n");
    assert_eq!(
        env.invoke_git("ls-files --unmerged").lines().count(),
        6,
        "both files carry base/ours/theirs stages"
    );
    env
}

#[test]
fn resolve_marks_several_conflicted_files_resolved_including_deleted() {
    let env = sandbox_with_conflicted_uncommitted_files();
    env.remove_file("commit.txt");
    env.file("second.txt", "resolved\n");

    env.but("resolve commit.txt second.txt --json")
        .assert()
        .success()
        .stdout_eq(str![[r#"
{
  "resolved_files": [
    "commit.txt",
    "second.txt"
  ]
}

"#]]);
    assert_eq!(
        env.invoke_git("ls-files --unmerged"),
        "",
        "no unmerged entries are left"
    );
    env.but("status")
        .assert()
        .success()
        .stdout_eq(str![[r#"
╭┄ @ [uncommitted]
┊   ts D commit.txt
┊   xw A other.txt
┊   or M second.txt
┊
┊╭┄ g0 [A] [HEAD]
┊●   sxy first
┊●   tpm add A
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but diff` to see uncommitted changes and `but commit -b <branch> -m "message" <id>` to commit them

"#]]);
}

#[test]
fn resolve_refuses_mixed_and_ai_targets_for_conflicted_files() {
    let env = sandbox_with_conflicted_uncommitted_files();

    env.but("resolve commit.txt other.txt")
        .assert()
        .failure()
        .stderr_eq(str![[r#"
'other.txt' is not a conflicted uncommitted file; `but resolve` takes either one commit or only conflicted files (see `but status`).

"#]]);
    env.but("resolve commit.txt --ai")
        .assert()
        .failure()
        .stderr_eq(str![[r#"
Conflicted uncommitted files can only be marked as resolved: `but resolve <path>...`

"#]]);
    assert_eq!(
        env.invoke_git("ls-files --unmerged").lines().count(),
        6,
        "nothing was resolved"
    );
}

#[test]
fn resolve_refuses_files_that_still_have_conflict_markers() {
    let env = sandbox_with_conflicted_uncommitted_files();
    env.file("commit.txt", "resolved\n");

    // second.txt still has the markers the conflicting checkout wrote.
    env.but("resolve commit.txt second.txt")
        .assert()
        .failure()
        .stderr_eq(str![[r#"
Error: Conflict markers are still in second.txt, so nothing was marked resolved

Hint: Edit second.txt to the wanted content, then run `but resolve commit.txt second.txt` again

"#]]);
    assert_eq!(
        env.invoke_git("ls-files --unmerged").lines().count(),
        6,
        "neither file was marked resolved"
    );
}

#[test]
fn resolve_points_apply_at_uncommitted_conflicts_and_accepts_dot_slash_paths() {
    let env = sandbox_with_conflicted_uncommitted_files();

    env.but("resolve apply commit.txt --ours")
        .assert()
        .failure()
        .stderr_eq(str![[r#"
Error: Can't rewrite commits while uncommitted files are conflicted: commit.txt second.txt

Hint: Edit them to the wanted content, then run `but resolve commit.txt second.txt`

"#]]);
    env.file("commit.txt", "resolved\n");
    env.but("resolve ./commit.txt")
        .assert()
        .success()
        .stdout_eq(str![[r#"
✓ Marked as resolved: commit.txt

"#]]);
    assert_eq!(
        env.invoke_git("ls-files --unmerged").lines().count(),
        3,
        "only second.txt keeps its base/ours/theirs stages"
    );
}

/// Enter edit mode on branch A's commit after integrating the target of `scenario`
/// conflicted it on submodule `sm`. Entering edit mode removes the `sm` worktree.
fn enter_edit_mode_with_submodule_conflict(scenario: &str) -> Sandbox {
    let env = Sandbox::init_scenario_with_target_and_default_settings_slow(scenario);
    env.setup_metadata_at_target(&["A"], "refs/heads/base");
    env.invoke_git("remote set-url origin .");
    env.but("pull").assert().success();
    let conflicted = env.invoke_git("rev-parse A");
    env.but(format!("resolve {conflicted}")).assert().success();
    assert_eq!(current_branch_name(&env), "gitbutler/edit");
    env
}

/// Check out the submodule commit at `branch` of its source into `sm`.
fn check_out_submodule(env: &Sandbox, branch: &str) -> String {
    let commit = env.invoke_git(&format!("-C sm-source rev-parse {branch}"));
    env.file("sm/.git", "gitdir: ../.git/modules/sm\n");
    env.invoke_git(&format!("-C sm checkout -q -f {commit}"));
    commit
}

/// The conflicted and resolved paths `but resolve status` reports.
fn resolve_status_paths(env: &Sandbox) -> (Vec<String>, Vec<String>) {
    let output = env.but("resolve --json status").assert().success();
    let json: serde_json::Value = serde_json::from_slice(&output.get_output().stdout).unwrap();
    let paths = |key: &str| -> Vec<String> {
        serde_json::from_value(json[key].clone()).expect("status lists paths")
    };
    (paths("conflicted_files"), paths("resolved_files"))
}

/// The refs, HEAD, index, worktree, edit-mode metadata and branch metadata a refused finish
/// must leave alone.
fn repo_state(env: &Sandbox) -> String {
    let mut state = [
        "symbolic-ref HEAD",
        "for-each-ref",
        "ls-files --stage",
        "status --porcelain --ignore-submodules=none",
    ]
    .map(|args| env.invoke_git(args))
    .join("\n");
    let storage_dir = env.projects_root().join(".git/gitbutler");
    state += &std::fs::read_to_string(storage_dir.join("edit_mode_metadata.toml"))
        .expect("GitButler keeps its edit-mode metadata in .git/gitbutler");
    let db = but_db::DbHandle::open_existing_read_only_in_directory(&storage_dir)
        .expect("the project database opens read-only")
        .expect("GitButler keeps its branch metadata in .git/gitbutler/but.sqlite");
    state += &format!(
        "{:?}",
        db.virtual_branches()
            .get_snapshot()
            .expect("the branch metadata reads")
    );
    state
}

#[test]
fn resolve_finish_refuses_unresolved_submodule_conflict() {
    let env = enter_edit_mode_with_submodule_conflict("resolve-submodule-conflict");
    assert_eq!(
        env.invoke_git("ls-files --stage -- sm")
            .lines()
            .map(|line| line.split_whitespace().next().unwrap())
            .collect::<Vec<_>>(),
        ["160000"; 3],
        "the edit-mode index carries base, ours and theirs gitlink stages"
    );
    env.file("README", "resolved\n");
    let before = repo_state(&env);

    env.but("resolve finish")
        .assert()
        .failure()
        .stdout_eq(str![""])
        .stderr_eq(str![[r#"
Unresolved submodule conflicts: "sm"
Put the wanted submodule commit or file at each path and run `git add -- <path>`, remove it with `git rm -- <path>`, or discard the resolution with `but resolve cancel --force`.

"#]]);
    env.but("resolve --json finish")
        .assert()
        .failure()
        .stdout_eq(str![""])
        .stderr_eq(str![[r#"
Unresolved submodule conflicts: "sm"
...
"#]]);

    assert_eq!(repo_state(&env), before, "a refused finish changes nothing");
    assert_eq!(
        resolve_status_paths(&env),
        (vec!["sm".into()], vec!["README".into()]),
        "status reports what finish refuses on, and README as resolved by its edit"
    );

    let tip = env.invoke_git("rev-parse A");
    env.but("resolve cancel").assert().failure();
    env.but("resolve cancel --force").assert().success();
    assert_eq!(
        (current_branch_name(&env), env.invoke_git("rev-parse A")),
        ("gitbutler/workspace".into(), tip),
        "the escape the refusal names leaves edit mode and keeps the commit"
    );
}

#[test]
fn resolve_finish_records_the_selected_submodule_side() {
    let env = enter_edit_mode_with_submodule_conflict("resolve-submodule-conflict");
    let upstream_side = check_out_submodule(&env, "b");
    env.but("resolve finish").assert().failure();
    env.invoke_git("add -- sm");
    env.file("README", "resolved\n");
    assert_eq!(
        resolve_status_paths(&env),
        (vec![], vec!["README".into(), "sm".into()]),
        "a staged gitlink is resolved"
    );

    env.but("resolve finish").assert().success();
    assert_eq!(current_branch_name(&env), "gitbutler/workspace");
    assert_eq!(
        env.invoke_git("rev-parse A:sm"),
        upstream_side,
        "the selected upstream submodule commit is recorded"
    );
}

#[test]
fn resolve_finish_keeps_the_branch_submodule_side_and_warns_about_text_markers() {
    let env = enter_edit_mode_with_submodule_conflict("resolve-submodule-conflict");
    let branch_side = check_out_submodule(&env, "c");
    env.invoke_git("add -- sm");
    assert_eq!(
        resolve_status_paths(&env),
        (vec!["README".into()], vec!["sm".into()]),
        "only README still has conflict markers"
    );

    env.but("resolve finish")
        .assert()
        .success()
        .stderr_eq(str![""])
        .stdout_eq(str![[r#"
✓ Conflict resolution finalized successfully!
The commit has been updated with your resolved changes.
✗ README still contains conflict markers — resolve it again if that was not intentional
...
"#]]);
    assert_eq!(
        env.invoke_git("rev-parse A:sm"),
        branch_side,
        "the selected branch submodule commit is recorded"
    );
}

#[test]
fn resolve_finish_refuses_empty_or_missing_submodule_until_removal_is_staged() {
    let env = enter_edit_mode_with_submodule_conflict("resolve-submodule-conflict");
    env.file("README", "resolved\n");
    let tip = env.invoke_git("rev-parse A");

    std::fs::create_dir(env.projects_root().join("sm")).unwrap();
    env.invoke_git_fails(
        "add -- sm",
        "Git does not stage a submodule without a commit",
    );
    env.but("resolve finish").assert().failure();
    std::fs::remove_dir(env.projects_root().join("sm")).unwrap();
    env.but("resolve finish").assert().failure();
    assert_eq!(
        (current_branch_name(&env), env.invoke_git("rev-parse A")),
        ("gitbutler/edit".into(), tip),
        "the refusals stay in edit mode and keep the commit"
    );

    env.invoke_git("rm -q -- sm");
    assert_eq!(resolve_status_paths(&env).0, Vec::<String>::new());
    env.but("resolve finish").assert().success();
    assert_eq!(
        env.invoke_git("ls-tree --name-only A"),
        ".gitmodules\nREADME",
        "the staged removal is recorded"
    );
}

#[test]
fn resolve_finish_refuses_file_vs_submodule_conflict_until_staged() {
    let env = enter_edit_mode_with_submodule_conflict("resolve-file-vs-submodule-conflict");
    assert!(
        !env.projects_root().join("sm").exists(),
        "nothing is checked out at the conflicted path"
    );
    assert_eq!(resolve_status_paths(&env).0, ["sm"]);
    env.but("resolve finish").assert().failure();

    env.file("sm", "file-on-A\n");
    env.but("resolve finish").assert().failure();
    env.invoke_git("add -- sm");
    assert_eq!(resolve_status_paths(&env), (vec![], vec!["sm".into()]));
    env.but("resolve finish").assert().success();
    assert_eq!(
        env.invoke_git("cat-file -p A:sm"),
        "file-on-A",
        "the staged file side is recorded"
    );
}

#[test]
fn resolve_finish_checks_submodule_conflicts_under_the_worktree_lock() {
    let env = enter_edit_mode_with_submodule_conflict("resolve-submodule-conflict");
    let branch_side = check_out_submodule(&env, "c");
    env.invoke_git("add -- sm");
    env.file("README", "resolved\n");
    let tip = env.invoke_git("rev-parse A");

    // Hold the inter-process write lock as another GitButler operation would.
    let mut lock = but_core::sync::LockFile::open(
        env.projects_root()
            .join(".git/gitbutler/gitbutler.write-lock"),
    )
    .unwrap();
    lock.lock().unwrap();
    let finish = super::util::but_std_cmd(&env, "resolve finish")
        .spawn()
        .unwrap();
    // Give finish time to get as far as it can without the lock; the outcome
    // must not depend on how far that is.
    std::thread::sleep(std::time::Duration::from_secs(1));
    let (base, upstream) = (
        env.invoke_git("-C sm-source rev-parse main"),
        env.invoke_git("-C sm-source rev-parse b"),
    );
    env.invoke_bash(format!(
        "printf '0 {zero} 0\\tsm\\n160000 {base} 1\\tsm\\n160000 {upstream} 2\\tsm\\n160000 {branch_side} 3\\tsm\\n' | git update-index --index-info",
        zero = "0".repeat(40)
    ));
    lock.unlock().unwrap();

    let output = finish.wait_with_output().unwrap();
    assert!(
        !output.status.success(),
        "finish checks the conflicts it saves under one lock"
    );
    assert_eq!(
        (current_branch_name(&env), env.invoke_git("rev-parse A")),
        ("gitbutler/edit".into(), tip),
        "the refusal stays in edit mode and keeps the commit"
    );
}

#[test]
fn resolve_keeps_submodule_paths_that_differ_in_non_utf8_bytes_apart() {
    let env = enter_edit_mode_with_submodule_conflict("resolve-submodule-conflict");
    env.file("README", "resolved\n");
    // `but` cannot create conflicts at non-UTF-8 paths, so write their stages directly.
    let commit = env.invoke_git("-C sm-source rev-parse b");
    env.invoke_bash(format!(
        "for p in $'sm\\xfe' $'sm\\xff'; do printf '160000 {commit} 2\\t%s\\n' \"$p\"; done | git update-index --index-info"
    ));
    let before = repo_state(&env);

    env.but("resolve finish")
        .assert()
        .failure()
        .stderr_eq(str![[r#"
Unresolved submodule conflicts: "sm", "sm\xfe", "sm\xff"
Put the wanted submodule commit or file at each path and run `git add -- <path>`, remove it with `git rm -- <path>`, or discard the resolution with `but resolve cancel --force`.

"#]].raw());
    assert_eq!(repo_state(&env), before, "a refused finish changes nothing");
    assert_eq!(
        resolve_status_paths(&env).0.len(),
        3,
        "each conflicted submodule is listed once"
    );
}

#[test]
fn resolve_status_keeps_unreadable_text_conflicts_remaining() {
    let env = enter_edit_mode_with_conflicted_commit();
    env.remove_file("file.txt");
    env.file("file.txt/nested", "nested\n");

    assert_eq!(
        resolve_status_paths(&env).0,
        ["file.txt"],
        "a directory at a conflicted file path is not a resolution"
    );
}

#[test]
fn cannot_checkout_a_conflicted_commit_in_single_branch_mode() {
    let env = sandbox_with_conflicted_commit();

    env.but("status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [A]
┊◐   nyo A-change (no changes) {conflicted}
├╯
┊
┴ bdfcf28 (common base, main, origin/main) 2000-01-02 main-change

Hint: run `but help` for all commands

"#]]);

    let head_before = env.invoke_git("rev-parse HEAD");
    let head_ref_before = env.invoke_git("symbolic-ref HEAD");

    env.but("switch A")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: Cannot check out a conflicted commit.

Hint: Run `but switch --workspace` and start conflict resolution with `but resolve`

"#]]);

    assert_eq!(
        env.invoke_git("rev-parse HEAD"),
        head_before,
        "rejecting a conflicted checkout leaves the HEAD commit unchanged"
    );
    assert_eq!(
        env.invoke_git("symbolic-ref HEAD"),
        head_ref_before,
        "rejecting a conflicted checkout leaves the checked-out branch unchanged"
    );
}

#[test]
fn but_resolve_apply_without_workspace_reference() {
    let env = Sandbox::open_scenario_with_target_and_default_settings(
        "single-branch-conflict-in-bottom-commit",
    );

    // we should have no workspace commit to begin with
    snapbox::assert_data_eq!(
        env.git_log(),
        snapbox::str![[r#"
* ba7878f (HEAD -> A) top change
* ff53bff bottom change
| * 7f73771 (origin/main, origin/HEAD, main) upstream change
|/  
* 8fa27c9 base

"#]]
    );

    env.but("pull").assert().success();

    env.but("status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [A] [HEAD]
┊◐   rvk top change
┊◐   rou bottom change (no changes) {conflicted}
├╯
┊
┴ 7f73771 (common base, main, origin/main) 2000-01-02 upstream change

Hint: run `but help` for all commands

"#]]);

    // make sure `but resolve` gives a decent error message...
    env.but("resolve rou")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: `but resolve` does not support a checked-out branch. A GitButler workspace is required.

Hint: Enter workspace with `but switch --workspace` then re-run `but resolve rou`

"#]]);

    // ...also for agents
    env.but("resolve rou")
        .as_agent()
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: `but resolve` does not support a checked-out branch. A GitButler workspace is required.

Hint: Use `but resolve apply` to resolve conflicts without changing HEAD. As a fallback use `but switch --workspace`

"#]]);

    env.but("resolve conflicts A")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
Conflicts in commit d5fa75c on branch A

shared.txt
── conflict 1 of 1
<<< ours (new base)
upstream
||| base
base
>>> theirs (this commit)
bottom

Resolve with `but resolve apply <path>[:<N>] --ours|--theirs` or pipe mixed content into `but resolve apply <path>:<N>`. `but resolve --ai` resolves everything at once.

"#]]);

    env.but("resolve apply shared.txt:1 --commit rou --ours")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
✓ Resolved 1 conflict in shared.txt — d5fa75c → d081020
All conflicts in this commit are resolved.
The commit is now empty — the kept content matches its parent.
If this isn't right, run `but undo` to revert it.

"#]]);

    // The resolve loop ends by asking for the branch's conflicts again; none left is a success.
    env.but("resolve conflicts A")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
Branch "A" has no conflicted commits.

"#]]);

    // With nothing left to resolve on the branch, `apply` still refuses.
    env.but("resolve apply shared.txt --commit A --ours")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: Branch "A" has no conflicted commits.

Hint: Run `but status` to see which commits are conflicted

"#]]);

    env.but("status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [A] [HEAD]
┊◐   rvk top change
┊◐   rou bottom change (no changes)
├╯
┊
┴ 7f73771 (common base, main, origin/main) 2000-01-02 upstream change

Hint: run `but help` for all commands

"#]]);

    // and there should be no workspace commit when we're done
    snapbox::assert_data_eq!(
        env.git_log(),
        snapbox::str![[r#"
* c7222b6 (HEAD -> A) top change
* d081020 bottom change
* 7f73771 (origin/main, origin/HEAD, main, gitbutler/target) upstream change
| * ba7878f (origin/A) top change
| * ff53bff bottom change
|/  
* 8fa27c9 base

"#]]
    );
}

#[test]
fn resolve_apply_reports_mistakes_as_bad_input_and_reads_stdin() {
    let env = Sandbox::open_scenario_with_target_and_default_settings(
        "single-branch-conflict-in-bottom-commit",
    );
    env.but("pull").assert().success();

    // top.txt is clean in the conflicted commit, so the error names what still conflicts there.
    env.but("resolve apply top.txt --commit A --ours")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: "top.txt" is not conflicted in commit d5fa75c on branch A, which still has conflicts in: shared.txt

Hint: Run `but resolve conflicts A` to see what is left

"#]]);
    env.but("resolve apply shared.txt:2 --commit A --ours")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: "shared.txt" has 1 conflict, but conflict 2 was addressed

Hint: Conflicts are renumbered after each apply; run `but resolve conflicts A` to see the current numbers

"#]]);

    // `-F -` reads the replacement content from stdin, as `but commit -F -` does.
    env.but("resolve apply shared.txt:1 --commit A -F -")
        .stdin("merged\n")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
✓ Resolved 1 conflict in shared.txt — d5fa75c → 9bb401e
All conflicts in this commit are resolved.
If this isn't right, run `but undo` to revert it.

"#]]);
    assert_eq!(
        env.invoke_git("show A~1:shared.txt"),
        "merged",
        "the bottom commit took the piped content"
    );
}

#[test]
fn pull_keeps_both_sides_of_a_file_with_the_union_merge_driver() {
    let env = Sandbox::open_scenario_with_target_and_default_settings(
        "single-branch-conflict-in-bottom-commit",
    );
    env.invoke_bash("mkdir -p .git/info && echo 'shared.txt merge=union' >.git/info/attributes");
    env.but("pull").assert().success();

    env.but("status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [A] [HEAD]
┊◐   rvk top change
┊◐   rou bottom change
├╯
┊
┴ 7f73771 (common base, main, origin/main) 2000-01-02 upstream change

Hint: run `but help` for all commands

"#]]);
    // Upstream's line comes first, as with `git rebase`.
    snapbox::assert_data_eq!(
        env.invoke_git("show A~1:shared.txt"),
        snapbox::str![[r#"
upstream
bottom
"#]]
    );
}

/// A plain branch is checked out, so this can't go through resolution mode.
#[test]
fn resolve_finishes_a_conflicted_commit_that_merges_cleanly_now() {
    let env = Sandbox::open_scenario_with_target_and_default_settings(
        "single-branch-conflict-in-bottom-commit",
    );
    env.but("pull").assert().success();
    env.invoke_bash("mkdir -p .git/info && echo 'shared.txt merge=union' >.git/info/attributes");

    env.but("resolve conflicts A")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
Commit d5fa75c merges cleanly now.
Run `but resolve d5fa75c` to make it a normal commit with the changes of both sides.
If you moved or discarded a commit below it, check that its lines didn't come back.

"#]]);
    env.but("resolve apply shared.txt --theirs")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: Commit d5fa75c merges cleanly now, so there is no conflict to apply this to

Hint: Run `but resolve d5fa75c` to make it a normal commit

"#]]);
    env.but("resolve d5fa75c")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
✓ Merged cleanly — d5fa75c → 926f297
All conflicts in this commit are resolved.
If you moved or discarded a commit below it, check that its lines didn't come back.
If this isn't right, run `but undo` to revert it.

"#]]);

    env.but("undo").assert().success();
    env.but("resolve d5fa75c --json")
        .allow_json()
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
{
  "commit_id": "d5fa75c9d2578de2d1056e5c54a4309b567cd19a",
  "new_commit_id": "926f297a47f2116e3e3ee8039a227dff73229f63",
  "resolved": 0,
  "commit_emptied": false,
  "remaining": [],
  "manual": []
}

"#]]);

    env.but("resolve conflicts")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
No conflicted commits found.

"#]]);
}

/// A directory is split in two, and another commit adds a file to it. No file holds that conflict.
#[test]
fn resolve_enters_edit_mode_for_a_conflict_that_is_not_in_any_file() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);
    env.invoke_bash("mkdir d && seq 1 9 >d/a && seq 11 19 >d/b");
    env.but("commit -b A -m directory").assert().success();
    env.invoke_bash("echo new >d/c");
    env.but("commit -b A -m new").assert().success();
    let new = env.invoke_git("rev-parse A");
    env.invoke_bash("mkdir x y && mv d/a x/a && mv d/b y/b");
    env.but("commit -b A -m split").assert().success();
    let split = env.invoke_git("rev-parse A");
    env.but(format!("move {split} --below {new}"))
        .assert()
        .success();

    env.but("resolve conflicts")
        .assert()
        .failure()
        .stderr_eq(str![[r#"
The conflicts of commit [..] are not in any file

"#]]);
    let conflicted = env.invoke_git("rev-parse A");
    env.but(format!("resolve {conflicted}")).assert().success();
    assert_eq!(
        current_branch_name(&env),
        "gitbutler/edit",
        "it doesn't count as a commit that merges cleanly now"
    );
}

#[test]
fn resolve_conflicts_prints_an_apply_that_targets_the_listed_commit() {
    let env = Sandbox::open_scenario_with_target_and_default_settings(
        "two-conflicted-commits-in-one-branch",
    );
    env.but("pull").assert().success();

    // `--commit A` would select A's oldest conflicted commit, not the newer one listed here.
    env.but("resolve conflicts run")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
Conflicts in commit [..] on branch A

shared.txt
── conflict 1 of 1
<<< ours (new base)
upstream
||| base
older
>>> theirs (this commit)
newer

1 other conflicted commit exists — scope with `but resolve conflicts <branch>`.
Resolve with `but resolve apply <path>[:<N>] --commit run --ours|--theirs` or pipe mixed content into `but resolve apply <path>:<N> --commit run`. `but resolve --ai` resolves everything at once.

"#]]);

    // The branch name does select the oldest one, so its hint keeps the name.
    env.but("resolve conflicts A")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
...
Resolve with `but resolve apply <path>[:<N>] --commit A --ours|--theirs` or pipe mixed content into `but resolve apply <path>:<N> --commit A`. `but resolve --ai` resolves everything at once.

"#]]);

    // The printed command resolves the listed commit and leaves the older one conflicted.
    env.but("resolve apply shared.txt:1 --commit run --ours")
        .assert()
        .success();
    env.but("status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [A]
┊◐   run newer change (no changes)
┊◐   tnr older change (no changes) {conflicted}
├╯
┊
┴ 7f73771 (common base, main, origin/main) 2000-01-02 upstream change

Hint: run `but help` for all commands

"#]]);
}

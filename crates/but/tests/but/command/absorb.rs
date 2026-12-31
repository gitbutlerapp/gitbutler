use bstr::ByteSlice;
use snapbox::str;

use crate::{
    command::util::{self, commit_file_with_worktree_changes_as_two_hunks},
    utils::{CommandExt, Sandbox},
};

fn find_uncommitted_cli_id(status: &serde_json::Value, path: &str) -> Option<String> {
    status["uncommittedChanges"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|change| change["filePath"].as_str() == Some(path))
        .and_then(|change| change["cliId"].as_str().map(ToOwned::to_owned))
}

#[test]
fn unresolvable_source_errors_instead_of_absorbing_everything() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("two-stacks");

    env.setup_metadata_at_target(&["A", "B"], "origin/main");
    commit_file_with_worktree_changes_as_two_hunks(&env, "A", "a.txt");

    // A source that resolves to nothing must fail loudly. It used to be
    // swallowed, silently degrading `absorb <id>` to absorb-everything.
    env.but("absorb zq")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: Source 'zq' not found. If you just performed a Git operation (squash, rebase, etc.), try running 'but status' to refresh the current state.

"#]]);

    // The worktree change is untouched.
    let status = util::status_json(&env);
    assert!(
        find_uncommitted_cli_id(&status, "a.txt").is_some(),
        "nothing was absorbed by the failed command"
    );
}

#[test]
fn ambiguous_source_errors_instead_of_absorbing_an_arbitrary_match() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("two-stacks");

    env.setup_metadata_at_target(&["A", "B"], "origin/main");
    commit_file_with_worktree_changes_as_two_hunks(&env, "A", "a.txt");
    // "foo23" and "foo242" share the reverse-hex ID prefix "kp".
    env.file("foo23", "data\n");
    env.file("foo242", "data\n");

    env.but("absorb kp")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: 'kp' is ambiguous - it matches more than one uncommitted change. Use more characters to disambiguate.

"#]]);

    // Nothing was absorbed by the ambiguous selector.
    let status = util::status_json(&env);
    assert!(
        find_uncommitted_cli_id(&status, "a.txt").is_some(),
        "the ambiguous command must not touch any commit"
    );
}

#[test]
fn uncommitted_file() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("two-stacks");

    env.setup_metadata_at_target(&["A", "B"], "origin/main");
    commit_file_with_worktree_changes_as_two_hunks(&env, "A", "a.txt");

    env.but("status --json -f")
        .allow_json()
        .assert()
        .success()
        .stderr_eq(snapbox::str![])
        .stdout_eq(snapbox::str![[r#"
{
  "uncommittedChanges": [
    {
      "cliId": "nk",
      "filePath": "a.txt",
      "changeType": "modified"
    }
  ],
...
"#]]);

    env.but("absorb")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
Found 1 changed file to absorb:

Absorbed to commit: pxx a.txt
  (files locked to commit due to hunk range overlap)
    a.txt @1,4 +1,4
    a.txt @6,4 +6,4


Hint: you can run `but undo` to undo these changes

"#]])
        .stderr_eq(str![""]);

    // Change was absorbed
    let repo = env.open_repo();
    let blob = repo.rev_parse_single(b"A:a.txt").unwrap().object().unwrap();
    snapbox::assert_data_eq!(
        blob.data.as_bstr().to_string(),
        snapbox::str![[r#"
firsta
line
line
line
line
line
line
line
lasta

"#]]
    );

    // Status is clean
    env.but("status --json -f")
        .allow_json()
        .assert()
        .success()
        .stderr_eq(snapbox::str![])
        .stdout_eq(snapbox::str![[r#"
{
  "uncommittedChanges": [],
...

"#]]);
}

#[test]
fn uncommitted_hunk() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("two-stacks");

    env.setup_metadata_at_target(&["A", "B"], "origin/main");
    commit_file_with_worktree_changes_as_two_hunks(&env, "A", "a.txt");

    // Verify that the first hunk is nk:2, and absorb it.
    env.but("diff a.txt")
        .assert()
        .success()
        .stderr_eq(snapbox::str![])
        .stdout_eq(snapbox::str![[r#"
──────────────╮
 nk:2 M a.txt │
──────────────╯

@@ -1,4 +1,4 @@
───────────────
1 ┊   │ -first
  ┊ 1 │ +firsta
2 ┊ 2 │  line
3 ┊ 3 │  line
4 ┊ 4 │  line

──────────────╮
 nk:e M a.txt │
──────────────╯

@@ -6,4 +6,4 @@
───────────────
 6 ┊  6 │  line
 7 ┊  7 │  line
 8 ┊  8 │  line
 9 ┊    │ -last
   ┊  9 │ +lasta

"#]]);
    env.but("absorb nk:2")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
Found 1 changed file to absorb:

Absorbed to commit: pxx a.txt
  (files locked to commit due to hunk range overlap)
    a.txt @1,4 +1,4


Hint: you can run `but undo` to undo these changes

"#]])
        .stderr_eq(str![""]);

    // Change was partially absorbed
    let repo = env.open_repo();
    let blob = repo.rev_parse_single(b"A:a.txt").unwrap().object().unwrap();
    snapbox::assert_data_eq!(
        blob.data.as_bstr().to_string(),
        snapbox::str![[r#"
firsta
line
line
line
line
line
line
line
last

"#]]
    );

    // Status is not clean
    env.but("status --json -f")
        .allow_json()
        .assert()
        .success()
        .stderr_eq(snapbox::str![])
        .stdout_eq(snapbox::str![[r#"
{
  "uncommittedChanges": [
    {
      "cliId": "nk",
      "filePath": "a.txt",
      "changeType": "modified"
    }
  ],
...

"#]]);
}

#[test]
fn committed_hunk() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("two-stacks");

    env.setup_metadata_at_target(&["A", "B"], "origin/main");
    commit_file_with_worktree_changes_as_two_hunks(&env, "A", "a.txt");

    env.but("diff a.txt")
        .assert()
        .success()
        .stderr_eq(snapbox::str![])
        .stdout_eq(snapbox::str![[r#"
──────────────╮
 nk:2 M a.txt │
──────────────╯

@@ -1,4 +1,4 @@
───────────────
1 ┊   │ -first
  ┊ 1 │ +firsta
2 ┊ 2 │  line
3 ┊ 3 │  line
4 ┊ 4 │  line

──────────────╮
 nk:e M a.txt │
──────────────╯

@@ -6,4 +6,4 @@
───────────────
 6 ┊  6 │  line
 7 ┊  7 │  line
 8 ┊  8 │  line
 9 ┊    │ -last
   ┊  9 │ +lasta

"#]]);

    env.but("commit -b A -m 'partial change to a.txt 1'")
        .assert()
        .success();

    let context_distance = (env.app_settings().context_lines * 2 + 1) as usize;

    // Change the file at the top & commit
    env.file(
        "a.txt",
        format!("first\n{}lasta\n", "line\n".repeat(context_distance)),
    );

    // Verify the hunks
    env.but("diff a.txt")
        .assert()
        .success()
        .stderr_eq(snapbox::str![])
        .stdout_eq(snapbox::str![[r#"
──────────────╮
 nk:f M a.txt │
──────────────╯

@@ -1,4 +1,4 @@
───────────────
1 ┊   │ -firsta
  ┊ 1 │ +first
2 ┊ 2 │  line
3 ┊ 3 │  line
4 ┊ 4 │  line

"#]]);

    env.but("commit -b A -m 'partial change to a.txt 2'")
        .assert()
        .success();

    // Change the file at the bottom & commit
    env.file(
        "a.txt",
        format!("first\n{}last\n", "line\n".repeat(context_distance)),
    );

    // Verify the hunks
    env.but("diff a.txt")
        .assert()
        .success()
        .stderr_eq(snapbox::str![])
        .stdout_eq(snapbox::str![[r#"
──────────────╮
 nk:1 M a.txt │
──────────────╯

@@ -6,4 +6,4 @@
───────────────
 6 ┊  6 │  line
 7 ┊  7 │  line
 8 ┊  8 │  line
 9 ┊    │ -lasta
   ┊  9 │ +last

"#]]);

    env.but("commit -b A -m 'partial change to a.txt 3'")
        .assert()
        .success();

    // Change the file at the top & bottom & absorb
    env.file(
        "a.txt",
        format!("first new\n{}last new\n", "line\n".repeat(context_distance)),
    );

    // Verify the hunks
    env.but("diff a.txt")
        .assert()
        .success()
        .stderr_eq(snapbox::str![])
        .stdout_eq(snapbox::str![[r#"
──────────────╮
 nk:b M a.txt │
──────────────╯

@@ -1,4 +1,4 @@
───────────────
1 ┊   │ -first
  ┊ 1 │ +first new
2 ┊ 2 │  line
3 ┊ 3 │  line
4 ┊ 4 │  line

──────────────╮
 nk:5 M a.txt │
──────────────╯

@@ -6,4 +6,4 @@
───────────────
 6 ┊  6 │  line
 7 ┊  7 │  line
 8 ┊  8 │  line
 9 ┊    │ -last
   ┊  9 │ +last new

"#]]);

    env.but("stf")
        .assert()
        .success()
        .stderr_eq(snapbox::str![])
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted]
┊   nk M a.txt
┊
┊╭┄ g0 [A]
┊●   sll partial change to a.txt 3
┊│     sll:n M a.txt
┊●   sol partial change to a.txt 2
┊│     sol:n M a.txt
┊●   rzm partial change to a.txt 1
┊│     rzm:n M a.txt
┊●   pxx a.txt
┊│     pxx:n A a.txt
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

    env.but("absorb")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
Found 1 changed file to absorb:

Absorbed to commit: sol partial change to a.txt 2
  (files locked to commit due to hunk range overlap)
    a.txt @1,4 +1,4

Absorbed to commit: sll partial change to a.txt 3
  (files locked to commit due to hunk range overlap)
    a.txt @6,4 +6,4


Hint: you can run `but undo` to undo these changes

"#]])
        .stderr_eq(str![""]);

    env.but("stf")
        .assert()
        .success()
        .stderr_eq(snapbox::str![])
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [A]
┊●   sll partial change to a.txt 3
┊│     sll:n M a.txt
┊●   sol partial change to a.txt 2
┊│     sol:n M a.txt
┊●   rzm partial change to a.txt 1
┊│     rzm:n M a.txt
┊●   pxx a.txt
┊│     pxx:n A a.txt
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

    // Change was full absorbed
    let repo = env.open_repo();
    let blob = repo.rev_parse_single(b"A:a.txt").unwrap().object().unwrap();
    snapbox::assert_data_eq!(
        blob.data.as_bstr().to_string(),
        snapbox::str![[r#"
first new
line
line
line
line
line
line
line
last new

"#]]
    );
}

#[test]
fn concurrent_absorb_of_independent_files_succeeds() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("two-stacks");
    env.setup_metadata(&["A", "B"]);

    commit_file_with_worktree_changes_as_two_hunks(&env, "A", "a.txt");
    commit_file_with_worktree_changes_as_two_hunks(&env, "B", "b.txt");

    let status = util::status_json(&env);
    let id_a = find_uncommitted_cli_id(&status, "a.txt").expect("should find a.txt CLI ID");
    let id_b = find_uncommitted_cli_id(&status, "b.txt").expect("should find b.txt CLI ID");

    let child_a = util::but_std_cmd(&env, &format!("absorb {id_a}"))
        .spawn()
        .unwrap();
    let child_b = util::but_std_cmd(&env, &format!("absorb {id_b}"))
        .spawn()
        .unwrap();

    let out_a = child_a.wait_with_output().unwrap();
    let out_b = child_b.wait_with_output().unwrap();

    assert!(
        out_a.status.success(),
        "absorb a.txt failed: {}",
        out_a.stderr.as_bstr()
    );
    assert!(
        out_b.status.success(),
        "absorb b.txt failed: {}",
        out_b.stderr.as_bstr()
    );

    let status = util::status_json(&env);
    assert_eq!(
        status["uncommittedChanges"]
            .as_array()
            .map(|changes| changes.len())
            .unwrap_or(0),
        0,
        "both files should be absorbed from the worktree"
    );
}

#[test]
fn dry_run_shows_plan_without_changes() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("two-stacks");

    env.setup_metadata_at_target(&["A", "B"], "origin/main");
    commit_file_with_worktree_changes_as_two_hunks(&env, "A", "a.txt");

    // Get initial status
    let initial_status = env
        .but("status --json -f")
        .allow_json()
        .output()
        .unwrap()
        .stdout;

    // Run absorb with dry-run flag
    env.but("absorb --dry-run")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
Found 1 changed file to absorb:

Absorbed to commit: pxx a.txt
  (files locked to commit due to hunk range overlap)
    a.txt @1,4 +1,4
    a.txt @6,4 +6,4

Dry run complete. No changes were made.

"#]])
        .stderr_eq(str![""]);

    // Verify that no changes were actually made - status should be unchanged
    let post_dry_run_status = env
        .but("status --json -f")
        .allow_json()
        .output()
        .unwrap()
        .stdout;
    assert_eq!(
        initial_status, post_dry_run_status,
        "Status should be unchanged after dry-run"
    );

    // Also verify the workspace commit did NOT change during dry-run
    let repo = env.open_repo();
    let ws_id = repo
        .rev_parse_single(b"gitbutler/workspace")
        .unwrap()
        .detach();
    // Re-run dry-run and confirm workspace is still the same
    env.but("absorb --dry-run").assert().success();
    let ws_id_after = repo
        .rev_parse_single(b"gitbutler/workspace")
        .unwrap()
        .detach();
    assert_eq!(ws_id, ws_id_after, "dry-run must not touch workspace HEAD");

    // Verify the file content wasn't actually changed
    let repo = env.open_repo();
    let blob = repo.rev_parse_single(b"A:a.txt").unwrap().object().unwrap();
    snapbox::assert_data_eq!(
        blob.data.as_bstr().to_string(),
        snapbox::str![[r#"
first
line
line
line
line
line
line
line
last

"#]]
    );

    // Verify there are still uncommitted changes
    env.but("status --json -f")
        .allow_json()
        .assert()
        .success()
        .stderr_eq(snapbox::str![])
        .stdout_eq(snapbox::str![[r#"
{
  "uncommittedChanges": [
    {
      "cliId": "nk",
      "filePath": "a.txt",
      "changeType": "modified"
    }
  ],
...

"#]]);
}

/// Regression test for https://github.com/gitbutlerapp/gitbutler/issues/12750
/// After absorb, the `gitbutler/workspace` HEAD must be refreshed so that
/// tools inspecting HEAD (e.g. pre-push hooks that stash against it) see
/// an up-to-date synthetic commit rather than a stale one.
#[test]
fn workspace_head_is_refreshed_after_absorb() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("two-stacks");

    env.setup_metadata_at_target(&["A", "B"], "origin/main");
    commit_file_with_worktree_changes_as_two_hunks(&env, "A", "a.txt");

    // Record the workspace commit *before* absorb.
    let repo = env.open_repo();
    let ws_before = repo
        .rev_parse_single(b"gitbutler/workspace")
        .unwrap()
        .detach();

    env.but("absorb").assert().success().stderr_eq(str![""]);

    // After absorb the workspace commit must have changed.
    let ws_after = repo
        .rev_parse_single(b"gitbutler/workspace")
        .unwrap()
        .detach();

    assert_ne!(
        ws_before, ws_after,
        "gitbutler/workspace HEAD should be refreshed after absorb"
    );
    // The refreshed workspace commit merges the rewritten stack tips.
    let mut parents: Vec<_> = repo
        .find_commit(ws_after)
        .unwrap()
        .parent_ids()
        .map(|id| id.detach())
        .collect();
    let mut tips =
        ["A", "B"].map(|branch| repo.rev_parse_single(branch.as_bytes()).unwrap().detach());
    parents.sort();
    tips.sort();
    assert_eq!(
        parents, tips,
        "workspace commit parents must be the current stack tips"
    );
    // The workspace tree carries the absorbed content, so tools inspecting
    // HEAD see the amended state rather than a stale one.
    let blob = repo
        .rev_parse_single(b"gitbutler/workspace:a.txt")
        .unwrap()
        .object()
        .unwrap();
    snapbox::assert_data_eq!(
        blob.data.as_bstr().to_string(),
        snapbox::str![[r#"
firsta
line
line
line
line
line
line
line
lasta

"#]]
    );
}

#[test]
fn absorb_skips_merged_upstream_commits() {
    let env =
        Sandbox::init_scenario_with_target_and_default_settings("upstream-integrated-with-updates");
    env.setup_metadata_at_target(&["A", "B"], "refs/heads/base");

    // This change depends on branch A's commit, whose content already landed
    // on origin/main; absorb must not amend it.
    env.file("file-a.txt", "change-A-modified\n");

    env.but("absorb")
        .env("NO_BG_TASKS", "1")
        .assert()
        .success()
        .stdout_eq(str![[r#"
Skipped: not absorbing into 756ee31 A-change: commit is merged upstream
Hint: most likely you want `but pull`, which removes landed work; in rare cases pass --allow-merged to absorb anyway
Nothing left to absorb

"#]]);
}

#[test]
fn absorb_json_reports_skipped_merged_upstream_commits_on_stderr() {
    let env =
        Sandbox::init_scenario_with_target_and_default_settings("upstream-integrated-with-updates");
    env.setup_metadata_at_target(&["A", "B"], "refs/heads/base");
    env.file("file-a.txt", "change-A-modified\n");

    env.but("absorb --json")
        .allow_json()
        .env("NO_BG_TASKS", "1")
        .assert()
        .success()
        .stdout_eq(str![[r#"
{
  "ok": false,
  "skippedMergedUpstream": [
    "756ee31783c2adf1542abe10ea254866d1464983"
  ]
}

"#]])
        .stderr_eq(str![[r#"
warning: skipped absorbing into 1 merged-upstream commit(s): 756ee31. Run `but pull` to update the workspace, or pass --allow-merged to absorb anyway.

"#]]);
}

#[test]
fn absorb_json_reports_partially_skipped_merged_upstream_commits() {
    let env =
        Sandbox::init_scenario_with_target_and_default_settings("upstream-integrated-with-updates");
    env.setup_metadata_at_target(&["A", "B"], "refs/heads/base");
    // file-a.txt depends on branch A's landed commit (skipped); file-b.txt on
    // branch B's live commit (absorbed).
    env.file("file-a.txt", "change-A-modified\n");
    env.file("file-b.txt", "change-B-modified\n");

    env.but("absorb --json")
        .allow_json()
        .env("NO_BG_TASKS", "1")
        .assert()
        .success()
        .stdout_eq(str![[r#"
{
  "ok": true,
  "rejected": 0,
  "plan": {
    "total_files": 1,
    "commits": [
      {
        "commit_id": "536958e9343fce0fa27fd4d51f88317cca5ff78f",
        "commit_summary": "B-change",
        "reason": "hunk_dependency",
        "reason_description": "files locked to commit due to hunk range overlap",
        "files": [
          {
            "path": "file-b.txt",
            "hunks": [
              "@1,1 +1,1"
            ]
          }
        ]
      }
    ]
  },
  "skippedMergedUpstream": [
    "756ee31783c2adf1542abe10ea254866d1464983"
  ]
}

"#]])
        .stderr_eq(str![[r#"
warning: skipped absorbing into 1 merged-upstream commit(s): 756ee31. Run `but pull` to update the workspace, or pass --allow-merged to absorb anyway.

"#]]);
}

/// Regression test for GB-1534: in single-branch mode absorb must amend the
/// checked-out branch without recreating `gitbutler/workspace` and moving
/// `HEAD` onto it.
#[test]
fn single_branch_absorb_keeps_head_on_branch() {
    let env = Sandbox::open_with_default_settings("single-branch-mode");
    env.but("branch new feature").assert().success();
    env.file("file.txt", "a\nb\nc\n");
    env.but("commit -m 'change b'").assert().success();
    env.file("file.txt", "a\nB\nc\n");

    env.but("absorb").assert().success().stderr_eq(str![""]);

    let repo = env.open_repo();
    let blob = repo
        .rev_parse_single(b"feature:file.txt")
        .unwrap()
        .object()
        .unwrap();
    // The change was absorbed into the branch commit.
    snapbox::assert_data_eq!(
        blob.data.as_bstr().to_string(),
        snapbox::str![[r#"
a
B
c

"#]]
    );
    assert_eq!(
        env.invoke_git("symbolic-ref --short HEAD"),
        "feature",
        "absorb must leave HEAD on the checked-out branch"
    );
    assert!(
        repo.try_find_reference("refs/heads/gitbutler/workspace")
            .unwrap()
            .is_none(),
        "absorb must not create a workspace ref in single-branch mode"
    );
}

#[test]
fn absorbing_a_linked_worktrees_changes_is_refused() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("two-stacks");
    env.setup_metadata(&["A", "B"]);
    env.but("status").assert().success();
    let wt_dir = util::add_dirty_worktree(&env, "wt-feature", "A");
    env.file("main.txt", "dirty in main\n");

    env.but("absorb")
        .current_dir(&wt_dir)
        .assert()
        .failure()
        .stdout_eq(str![])
        .stderr_eq(str![[r#"
Error: Cannot absorb uncommitted changes in worktree wt-feature yet

"#]]);

    env.but("absorb nl")
        .assert()
        .failure()
        .stdout_eq(str![])
        .stderr_eq(str![[r#"
Error: Cannot absorb uncommitted changes in worktree wt-feature yet

"#]]);

    // Neither checkout's changes were absorbed.
    env.but("status")
        .assert()
        .success()
        .stderr_eq(str![])
        .stdout_eq(str![[r#"
╭┄ @ [uncommitted]
┊   qy A main.txt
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

Hint: run `but diff` to see uncommitted changes and `but commit -b <branch> -m "message" <id>` to commit them

"#]]);
}

#[test]
fn bare_absorb_in_an_unmanaged_worktree_is_refused() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("two-stacks");
    env.setup_metadata(&["A", "B"]);
    let wt_dir = util::add_unmanaged_worktree(&env, "wt-feature");
    env.file("main.txt", "dirty in main\n");

    env.but("absorb")
        .current_dir(&wt_dir)
        .assert()
        .failure()
        .stdout_eq(str![])
        .stderr_eq(str![[r#"
Error: Worktree wt-feature is not managed by GitButler

Hint: Run `but worktree list` to see the worktrees GitButler manages

"#]]);
}

/// A rewrite of `file` that builds on both A and B, which no single commit can take.
fn change_no_commit_can_take() -> Sandbox {
    let env = Sandbox::init_scenario_with_target_and_default_settings("three-stacks");
    env.setup_metadata(&["A", "B", "C"]);
    env.file("file", "rewritten\n");
    env
}

#[test]
fn absorbing_nothing_fails() {
    let env = change_no_commit_can_take();

    env.but("absorb")
        .assert()
        .failure()
        .stdout_eq(str![])
        .stderr_eq(str![[r#"
Error: Cannot absorb: 1 change could not be applied:
  file
    line 1 depends on A (psr)
    line 1 depends on B (tlv)
    line 1 depends on B (ynm)

Hint: run `but amend <file> -t <commit>` to try another commit from `but status`

"#]]);
    env.but("absorb --json")
        .allow_json()
        .assert()
        .failure()
        .stdout_eq(str![[r#"
{
  "ok": false,
  "rejected": 1,
  "plan": {
    "total_files": 1,
    "commits": [
      {
        "commit_id": "add59d26b2ffd7468fcb44c2db48111dd8f481e5",
        "commit_summary": "A: 10 lines on top",
        "reason": "hunk_dependency",
        "reason_description": "files locked to commit due to hunk range overlap",
        "files": [
          {
            "path": "file",
            "hunks": [
              "@1,41 +1,1"
            ]
          }
        ]
      }
    ]
  }
}

"#]])
        .stderr_eq(str![]);
}

#[test]
fn absorbing_only_some_changes_fails_and_names_the_rest() {
    let env = change_no_commit_can_take();
    env.file("new.txt", "new\n");

    env.but("absorb --status-after")
        .assert()
        .failure()
        .stdout_eq(str![[r#"

╭┄ @ [uncommitted]
┊   qs M file
┊
┊╭┄ g0 [A]
┊● psr author 2000-01-01 00:00:00 +0000 (sha d854a4c)
┊│     A: 10 lines on top 
┊│     psr:q M file
┊│     psr:s A new.txt
├╯
┊
┊╭┄ h0 [B]
┊● ynm author 2000-01-01 00:00:00 +0000 (sha a748762)
┊│     B: another 10 lines at the bottom 
┊│     ynm:q M file
┊● tlv author 2000-01-01 00:00:00 +0000 (sha 62e05ba)
┊│     B: 10 lines at the bottom 
┊│     tlv:q M file
├╯
┊
┊╭┄ i0 [C]
┊● zmt author 2000-01-01 00:00:00 +0000 (sha 930563a)
┊│     C: add another 10 lines to new file 
┊│     zmt:t M new-file
┊● xkt author 2000-01-01 00:00:00 +0000 (sha 68a2fc3)
┊│     C: add 10 lines to new file 
┊│     xkt:t M new-file
┊● sxz author 2000-01-01 00:00:00 +0000 (sha 984fd1c)
┊│     C: new file with 10 lines 
┊│     sxz:t A new-file
├╯
┊
┴ 8f0d338 (common base, main, origin/main) 2000-01-02 base

Hint: run `but diff` to see uncommitted changes and `but commit -b <branch> -m "message" <id>` to commit them

"#]])
        .stderr_eq(str![[r#"
Found 1 changed file to absorb:

Absorbed to commit: psr A: 10 lines on top
  (files locked to commit due to hunk range overlap)
    new.txt +1,1


Hint: you can run `but undo` to undo these changes

Error: Cannot absorb: 1 change could not be applied:
  file
    line 1 depends on A (psr)
    line 1 depends on B (tlv)
    line 1 depends on B (ynm)

Hint: run `but amend <file> -t <commit>` to try another commit from `but status`

"#]]);
}

/// Without an unchanged line between them, an edit of a line and an insertion right above it
/// conflict, so the edit has to go into the commit with the insertion.
#[test]
fn an_edit_right_below_a_later_insertion_goes_into_the_later_commit() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("three-stacks");
    env.setup_metadata(&["A", "B", "C"]);
    let file = std::fs::read_to_string(env.projects_root().join("file")).unwrap();
    let add_below_55 = |lines: &str| {
        env.file("file", file.replace("55\n", &format!("55\n{lines}")));
    };
    add_below_55("port = 80\n");
    env.but("commit -b B -m 'Add the port'").assert().success();
    add_below_55("host = localhost\nport = 80\n");
    env.but("commit -b B -m 'Add the host'").assert().success();
    add_below_55("host = localhost\nport = 8080\n");

    env.but("absorb")
        .assert()
        .success()
        .stdout_eq(str![[r#"
Found 1 changed file to absorb:

Absorbed to commit: xpq Add the host
  (files locked to commit due to hunk range overlap)
    file @15,7 +15,7


Hint: you can run `but undo` to undo these changes

"#]])
        .stderr_eq(str![]);
}

/// Among repeated lines, a diff that is made to read well can show a removed entry a few lines away
/// from where merging sees it, and it is merging that can't take the edit below that commit.
#[test]
fn an_edit_next_to_a_removed_entry_goes_into_the_commit_that_removed_it() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("three-stacks");
    env.setup_metadata(&["A", "B", "C"]);
    let file = std::fs::read_to_string(env.projects_root().join("file")).unwrap();
    let list_below_55 = |names: &[&str]| {
        let entries: String = (names.iter())
            .map(|name| format!("{{\n  name: {name}\n  port: 80\n}}\n"))
            .collect();
        env.file("file", file.replace("55\n", &format!("55\n{entries}")));
    };
    list_below_55(&["a", "b", "c"]);
    env.but("commit -b B -m 'List servers'").assert().success();
    list_below_55(&["a", "c"]);
    env.but("commit -b B -m 'Remove b'").assert().success();
    list_below_55(&["a", "changed"]);

    env.but("absorb")
        .assert()
        .success()
        .stdout_eq(str![[r#"
Found 1 changed file to absorb:

Absorbed to commit: nqk Remove b
  (files locked to commit due to hunk range overlap)
    file @19,7 +19,7


Hint: you can run `but undo` to undo these changes

"#]])
        .stderr_eq(str![]);
}

/// Merging sees such an entry start at its second line, as the entry below starts with the same one.
#[test]
fn a_line_above_an_added_entry_goes_into_the_commit_that_added_it() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("three-stacks");
    env.setup_metadata(&["A", "B", "C"]);
    let file = std::fs::read_to_string(env.projects_root().join("file")).unwrap();
    let tests_below_55 = |tests: &str| {
        env.file("file", file.replace("55\n", &format!("55\n{tests}")));
    };
    tests_below_55("#[test]\nfn a() {\n}\n\n#[test]\nfn c() {\n}\n\n");
    env.but("commit -b B -m 'Add tests'").assert().success();
    tests_below_55("#[test]\nfn a() {\n}\n\n#[test]\nfn b() {\n}\n\n#[test]\nfn c() {\n}\n\n");
    env.but("commit -b B -m 'Test b'").assert().success();
    tests_below_55(
        "#[test]\nfn a() {\n}\n\n/// Note\n#[test]\nfn b() {\n}\n\n#[test]\nfn c() {\n}\n\n",
    );

    env.but("absorb").assert().success();
    assert_eq!(
        env.invoke_git("log --format=%s -S Note B -- file"),
        "Test b"
    );
    assert_eq!(env.invoke_git("status --short"), "");
}

/// The diff shows the later entry right below the line, and merging further down, so the commit that
/// wrote the line can still take the edit.
#[test]
fn the_last_line_of_an_entry_goes_into_the_commit_that_wrote_it() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("three-stacks");
    env.setup_metadata(&["A", "B", "C"]);
    let file = std::fs::read_to_string(env.projects_root().join("file")).unwrap();
    let uploads_below_55 = |names: &[&str]| {
        let steps: String = (names.iter())
            .map(|name| format!("- uses: upload\n  with:\n    name: {name}\n"))
            .collect();
        env.file("file", file.replace("55\n", &format!("55\n{steps}")));
    };
    uploads_below_55(&["dist"]);
    env.but("commit -b B -m 'Upload dist'").assert().success();
    uploads_below_55(&["docs", "dist"]);
    env.but("commit -b B -m 'Upload docs'").assert().success();
    uploads_below_55(&["docs", "logs", "dist"]);
    env.but("commit -b B -m 'Upload logs'").assert().success();
    uploads_below_55(&["changed", "logs", "dist"]);

    env.but("absorb").assert().success();
    assert_eq!(
        env.invoke_git("log --format=%s -S changed B -- file"),
        "Upload docs"
    );
    assert_eq!(env.invoke_git("status --short"), "");
}

/// The diff shows the entry right below a line of `A`, and merging one line further down, so only
/// `B` has to take it.
#[test]
fn a_removed_entry_next_to_a_line_of_another_branch_goes_into_the_commit_that_added_it() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("three-stacks");
    env.setup_metadata(&["A", "B", "C"]);
    let file = std::fs::read_to_string(env.projects_root().join("file")).unwrap();
    env.file("file", file.replace("50\n", "50\n  entry\n50\n"));
    env.but("commit -b B -m 'Add an entry'").assert().success();
    env.file("file", &file);

    env.but("absorb").assert().success().stdout_eq(str![[r#"
Found 1 changed file to absorb:

Absorbed to commit: tyo Add an entry
  (files locked to commit due to hunk range overlap)
    file @8,8 +8,6


Hint: you can run `but undo` to undo these changes

"#]]);
    assert_eq!(env.invoke_git("status --short"), "");
}

/// The diff shows the added line above the first one like it, and merging below, right above a line
/// of a later commit.
#[test]
fn a_repeated_line_goes_into_the_commit_that_merging_sees_it_next_to() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("three-stacks");
    env.setup_metadata(&["A", "B", "C"]);
    let file = std::fs::read_to_string(env.projects_root().join("file")).unwrap();
    let lines_below_55 = |lines: &str| {
        env.file("file", file.replace("55\n", &format!("55\n{lines}")));
    };
    lines_below_55("}\n  a\n}\n  a\n}\n");
    env.but("commit -b B -m 'Add lines'").assert().success();
    lines_below_55("}\n  b\n  a\n}\n  a\n}\n");
    env.but("commit -b B -m 'Add b'").assert().success();
    lines_below_55("}\n}\n  b\n  a\n}\n  a\n}\n");

    env.but("absorb").assert().success();
    assert_eq!(env.invoke_git("log --format=%s -1 B -- file"), "Add b");
    assert_eq!(env.invoke_git("status --short"), "");
}

/// Whether the first or the second block moved depends on which way the commit is compared, and
/// merging compares it both ways.
#[test]
fn edits_in_blocks_that_swapped_places_go_into_the_commit_that_swapped_them() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("three-stacks");
    env.setup_metadata(&["A", "B", "C"]);
    let file = std::fs::read_to_string(env.projects_root().join("file")).unwrap();
    let blocks_below_55 = |blocks: &str| {
        env.file("file", file.replace("55\n", &format!("55\n{blocks}")));
    };
    blocks_below_55("a1\na2\n}\n  b\n}\n  b\n}\n");
    env.but("commit -b B -m 'Add a and b'").assert().success();
    blocks_below_55("  b\n}\n  b\n}\na1\na2\n}\n");
    env.but("commit -b B -m 'Put b first'").assert().success();

    for blocks in [
        "  b\n}\nchanged\n}\na1\na2\n}\n",
        "  b\n}\nchanged\n}\na1\nchanged\n}\n",
    ] {
        blocks_below_55(blocks);
        env.but("absorb").assert().success();
        assert_eq!(
            env.invoke_git("log --format=%s -1 -S changed B -- file"),
            "Put b first"
        );
        assert_eq!(env.invoke_git("status --short"), "");
    }
}

#[test]
fn a_removed_last_line_goes_into_the_commit_that_added_it() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("three-stacks");
    env.setup_metadata(&["A", "B", "C"]);
    let file = std::fs::read_to_string(env.projects_root().join("file")).unwrap();
    env.file("file", format!("{file}end\n"));
    env.but("commit -b B -m 'Add an end'").assert().success();
    env.file("unrelated", "content\n");
    env.but("commit -b B -m 'Add a file'").assert().success();
    env.file("file", &file);

    env.but("absorb")
        .assert()
        .success()
        .stdout_eq(str![[r#"
Found 1 changed file to absorb:

Absorbed to commit: zxq Add an end
  (files locked to commit due to hunk range overlap)
    file @39,4 +39,3


Hint: you can run `but undo` to undo these changes

"#]])
        .stderr_eq(str![]);
    assert_eq!(env.invoke_git("status --short"), "");
}

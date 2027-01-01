use super::util::{enter_edit_mode_with_conflicted_commit, status_json};
use crate::utils::{CommandExt as _, Sandbox};
use snapbox::IntoData;

mod status_in_single_branch_mode;

/// Other Rust tools read the status model directly instead of parsing `but status --json`.
#[test]
fn workspace_status_as_library() -> anyhow::Result<()> {
    let env = Sandbox::init_scenario_with_target_and_default_settings("two-stacks");
    env.setup_metadata(&["A", "B"]);
    let status = but::workspace_status(&mut env.context(), but::StatusFlags::all_false())?;
    let mut branches: Vec<_> = status
        .stacks
        .iter()
        .flat_map(|stack| &stack.branches)
        .map(|branch| branch.name.as_str())
        .collect();
    branches.sort();
    assert_eq!(branches, ["A", "B"], "both applied stacks are in the model");

    let env = enter_edit_mode_with_conflicted_commit();
    let err = but::workspace_status(&mut env.context(), but::StatusFlags::all_false())
        .expect_err("edit mode has no workspace status");
    assert_eq!(
        err.to_string(),
        "workspace status is unavailable during conflict resolution",
        "edit mode is refused rather than reported as an ordinary workspace"
    );
    Ok(())
}

#[test]
fn common_base_shows_head_on_local_target() {
    let env = Sandbox::open_with_default_settings("single-branch-in-sync");
    env.invoke_git("checkout main");
    env.but("status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
...
┴ 85efbe4 (common base, main, origin/main, HEAD) 2000-01-02 M
...
"#]]);
}

#[test]
fn common_base_omits_head_on_unrelated_ref_at_same_commit() {
    let env = Sandbox::open_with_default_settings("single-branch-in-sync");
    env.invoke_git("checkout -b unrelated main");
    env.but("status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
...
┴ 85efbe4 (common base, main, origin/main) 2000-01-02 M
...
"#]]);
}

#[test]
fn common_base_omits_head_on_local_target_ahead_of_base() {
    let env = Sandbox::open_with_default_settings("single-branch-in-sync");
    env.invoke_git("checkout main");
    env.invoke_git("commit --allow-empty -m ahead");
    env.but("status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
...
┴ 85efbe4 (common base, origin/main) 2000-01-02 M
...
"#]]);
}

#[test]
fn common_base_shows_only_configured_default_refs() {
    let env = Sandbox::init_scenario_with_target_and_default_settings(
        "one-stack-three-dependent-branches",
    );
    env.invoke_git("branch unrelated origin/main");
    env.invoke_git("symbolic-ref refs/remotes/origin/HEAD refs/remotes/origin/main");
    env.but("status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
...
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M
...
"#]]);
}

#[test]
fn common_base_omits_local_default_when_it_has_moved() {
    let env = Sandbox::init_scenario_with_target_and_default_settings(
        "one-stack-three-dependent-branches",
    );
    env.invoke_git("branch -f main A");
    env.but("status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
...
┴ 0dc3733 (common base, origin/main) 2000-01-02 add M
...
"#]]);
}

#[test]
fn common_base_omits_remote_default_when_it_has_moved() {
    let env = Sandbox::init_scenario_with_target_and_default_settings(
        "one-stack-three-dependent-branches",
    );
    env.invoke_git("update-ref refs/remotes/origin/main A");
    env.but("status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
...
├╯ 0dc3733 (common base, main) 2000-01-02 add M
...
"#]]);
}

#[test]
fn common_base_uses_configured_nonstandard_default() {
    let env = Sandbox::init_scenario_with_target_and_default_settings(
        "one-stack-three-dependent-branches",
    );
    env.invoke_git("branch trunk origin/main");
    env.invoke_git("update-ref refs/remotes/origin/trunk origin/main");
    env.invoke_git("branch --set-upstream-to=origin/trunk trunk");
    env.invoke_git("config gitbutler.project.targetRef refs/heads/trunk");
    env.but("status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
...
┴ 0dc3733 (common base, trunk, origin/trunk) 2000-01-02 add M
...
"#]]);
}

#[test]
fn common_base_follows_the_local_target_when_both_defaults_advance() {
    let env = Sandbox::init_scenario_with_target_and_default_settings(
        "one-stack-three-dependent-branches",
    );
    env.invoke_git("branch -f main A");
    env.invoke_git("update-ref refs/remotes/origin/main A");
    env.but("status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
...
├╯ 9477ae7 (common base, main, origin/main) 2000-01-02 add A
...
"#]]);
}

#[test]
fn single_branch_mode_lazily_initializes_an_unregistered_repository() {
    let env = Sandbox::open_with_default_settings("one-fork");

    let status = status_json(&env);
    let project_meta = env.project_meta();
    assert_eq!(
        project_meta
            .target_ref
            .as_ref()
            .expect("target is persisted")
            .as_local_full_name_ref(),
        "refs/heads/main",
        "the inferred target should be persisted"
    );
    assert_eq!(
        *project_meta
            .target_commit_id
            .expect("target commit is persisted"),
        env.invoke_git("merge-base HEAD origin/main"),
        "the inferred merge base should be persisted"
    );
    assert_eq!(
        env.invoke_git("symbolic-ref --short HEAD"),
        "main",
        "lazy initialization must not change the checked-out branch"
    );
    assert!(
        env.open_repo()
            .try_find_reference(but_core::WORKSPACE_REF_NAME)
            .unwrap()
            .is_none(),
        "lazy initialization must not create a managed workspace"
    );

    assert_eq!(
        status_json(&env),
        status,
        "reopening the lazily initialized repository should be idempotent"
    );
    assert_eq!(
        env.project_meta(),
        project_meta,
        "reopening the repository should preserve its target metadata"
    );

    let projects_file = env.app_data_dir().join("com.gitbutler.app/projects.json");
    let projects: serde_json::Value = std::fs::read_to_string(projects_file)
        .unwrap()
        .parse()
        .unwrap();
    assert_eq!(
        projects.as_array().map(Vec::len),
        Some(1),
        "the repository should be registered exactly once"
    );
}

#[test]
fn nested_repository_ignores_a_registered_parent_without_git_dir() {
    let env = Sandbox::empty();
    env.but("init --commit").assert().success();
    env.but("status").assert().success();
    std::fs::remove_dir_all(env.projects_root().join(".git")).unwrap();
    std::fs::create_dir(env.projects_root().join("nested")).unwrap();
    env.but("-C nested init --commit").assert().success();

    env.but("-C nested status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┴ [..] (common base, main, HEAD) 2000-01-02 Initial commit
...
"#]])
        .stderr_eq(snapbox::str![]);
}

#[test]
fn single_branch_status_hides_branches_above_head() {
    let env = Sandbox::init_scenario_with_target_and_default_settings(
        "one-stack-three-dependent-branches",
    );
    env.setup_single_stack_metadata_at_target(&["C", "B", "A"], "origin/main");
    env.invoke_git("checkout B");

    env.but("status")
        .with_color_for_svg()
        .assert()
        .success()
        .stdout_eq(snapbox::file![
            "snapshots/status/single-branch-head.stdout.term.svg"
        ]);

    // Single-branch status includes checked-out B and A below it, but not C above it.
    env.but("status")
        .assert()
        .success()
        .stderr_eq(snapbox::str![])
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [B] [HEAD]
┊●   wwm add B
┊│
┊├┄ h0 [A]
┊●   tpm add A
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);
}

/// Linked worktrees that predate the first read are adopted as archived, so they are not part
/// of the picture at all: no tips are seeded, so nothing forks out and no lane is drawn. A
/// branch that happens to be checked out elsewhere is just an ordinary stack row. Lanes are
/// covered by [`worktree_lanes`].
#[test]
fn worktrees() {
    let env = Sandbox::init_scenario_with_target_and_default_settings_slow("two-worktrees");
    snapbox::assert_data_eq!(
        env.git_log(),
        snapbox::str![[r#"
*   063d8c1 (HEAD -> gitbutler/workspace) GitButler Workspace Commit
|\  
| * 3e01e28 (B) B
* | 4c4624e (A) A
|/  
| * 8dc508f (origin/main, origin/HEAD, main) M-advanced
|/  
| * 197ddce (origin/A) A-remote
|/  
* 081bae9 M-base
* 3183e43 M1

"#]]
        .raw()
    );

    // Must set metadata to match the scenario, or else the old APIs used here won't deliver.
    env.setup_metadata(&["A", "B"]);

    env.but("status")
        .with_color_for_svg()
        .assert()
        .success()
        .stderr_eq(snapbox::str![])
        .stdout_eq(snapbox::file![
            "snapshots/status/two-worktrees/status-with-worktrees.stdout.term.svg"
        ]);

    env.but("status --verbose")
        .with_color_for_svg()
        .assert()
        .success()
        .stderr_eq(snapbox::str![])
        .stdout_eq(snapbox::file![
            "snapshots/status/two-worktrees/status-with-worktrees-verbose.stdout.term.svg"
        ]);
}

#[test]
fn anonymous_segment() {
    let env =
        Sandbox::init_scenario_with_target_and_default_settings("one-stack-anonymous-segment");
    env.setup_metadata(&["A"]);

    env.but("status")
        .assert()
        .success()
        .stderr_eq(snapbox::str![])
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0
┊●   sxu anonymous (no changes)
┊│
┊├┄ h0 [A]
┊●   tpm add A
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);
}

#[test]
fn first_commit_no_workspace() {
    let env = Sandbox::open_scenario_with_target_and_default_settings("first-commit");
    snapbox::assert_data_eq!(
        env.git_log(),
        snapbox::str![[r#"
* 85efbe4 (HEAD -> main) M

"#]]
    );

    // Local main is inferred as the target even without a remote or workspace commit.
    env.but("status --verbose")
        .assert()
        .success()
        .stderr_eq(snapbox::str![])
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┴ 85efbe4 (common base, main, HEAD) 2000-01-02 M

Hint: run `but branch new` to create a new branch to work on

"#]]);
}

#[test]
fn remote_and_local_files() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("remote-local-divergence");

    // Must set metadata to match the scenario, or else the old APIs used here won't deliver.
    env.setup_metadata(&["main", "A"]);

    // Under branch A, remote-only and local-only commits and files are shown.
    // CLI IDs are shown only for local-only files.
    env.but("status --files")
        .with_color_for_svg()
        .assert()
        .success()
        .stderr_eq(snapbox::str![])
        .stdout_eq(snapbox::file![
            "snapshots/status/remote-and-local-files.stdout.term.svg"
        ]);
}

#[test]
fn json_shows_paths_as_strings() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("two-stacks");

    // Must set metadata to match the scenario, or else the old APIs used here won't deliver.
    env.setup_metadata(&["A", "B"]);

    // Create a new file to ensure we have file assignments
    env.file("test-file.txt", "test content");

    env.but("status --json")
        .allow_json()
        .assert()
        .success()
        .stderr_eq(snapbox::str![])
        .stdout_eq(snapbox::str![[r#"
{
  "uncommittedChanges": [
    {
      "cliId": "qu",
      "filePath": "test-file.txt",
      "changeType": "added"
    }
  ],
  "stacks": [
    {
      "cliId": "i0",
      "assignedChanges": [],
      "branches": [
        {
          "cliId": "g0",
          "name": "A",
          "commits": [
            {
              "cliId": "tpm",
              "changeId": "tpmktkqkknswxzyszlkxlrzoqorvpmur",
              "commitId": "9477ae721ab521d9d0174f70e804ce3ff9f6fb56",
              "createdAt": "2000-01-01T00:00:00+00:00",
              "message": "add A/n",
              "authorName": "author",
              "authorEmail": "author@example.com",
              "conflicted": false,
              "reviewId": null,
              "changes": null
            }
          ],
          "upstreamCommits": [],
          "branchStatus": "completelyUnpushed",
          "reviewId": null,
          "ci": null
        }
      ]
    },
    {
      "cliId": "j0",
      "assignedChanges": [],
      "branches": [
        {
          "cliId": "h0",
          "name": "B",
          "commits": [
            {
              "cliId": "lrm",
              "changeId": "lrmqkrvsuswuvvsnqpzqsoyswomkqvpw",
              "commitId": "d3e2ba36c529fbdce8de90593e22aceae21f9b17",
              "createdAt": "2000-01-01T00:00:00+00:00",
              "message": "add B/n",
              "authorName": "author",
              "authorEmail": "author@example.com",
              "conflicted": false,
              "reviewId": null,
              "changes": null
            }
          ],
          "upstreamCommits": [],
          "branchStatus": "completelyUnpushed",
          "reviewId": null,
          "ci": null
        }
      ]
    }
  ],
  "mergeBase": {
    "cliId": "",
    "commitId": "0dc37334a458df421bf67ea806103bf5004845dd",
    "createdAt": "2000-01-01T00:00:00+00:00",
    "message": "add M/n",
    "authorName": "author",
    "authorEmail": "author@example.com",
    "conflicted": null,
    "reviewId": null,
    "changes": null
  },
  "upstreamState": {
    "behind": 0,
    "latestCommit": {
      "cliId": "",
      "commitId": "0dc37334a458df421bf67ea806103bf5004845dd",
      "createdAt": "2000-01-01T00:00:00+00:00",
      "message": "add M/n",
      "authorName": "author",
      "authorEmail": "author@example.com",
      "conflicted": null,
      "reviewId": null,
      "changes": null
    },
    "lastFetched": null
  }
}

"#]]);
}

// TODO This test demonstrates how IDs are assigned to uncommitted and committed
// files that have multiple hunks. This test can be removed when we have CLI
// IDs for hunks, a command (e.g. `rub`) is taught to use them, and that command
// is tested.
#[test]
fn uncommitted_and_committed_file_cli_ids() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("two-stacks");

    // Must set metadata to match the scenario, or else the old APIs used here won't deliver.
    env.setup_metadata(&["A", "B"]);

    env.file("a.txt", format!("first\n{}last\n", "line\n".repeat(100)));
    env.file("b.txt", "only\n");
    env.but("commit -b A -m create-a-and-b").assert().success();
    env.file("a.txt", format!("firsta\n{}lasta\n", "line\n".repeat(100)));
    env.file("b.txt", "onlya\n");
    env.but("commit -b A -m edit-a-and-b").assert().success();
    env.file("a.txt", format!("firstb\n{}lastb\n", "line\n".repeat(100)));
    env.file("b.txt", "onlyb\n");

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
    },
    {
      "cliId": "pn",
      "filePath": "b.txt",
      "changeType": "modified"
    }
  ],
  "stacks": [
...
              "message": "edit-a-and-b",
...
              "changes": [
                {
                  "cliId": "w:n",
                  "filePath": "a.txt",
                  "changeType": "modified"
                },
                {
                  "cliId": "w:p",
                  "filePath": "b.txt",
                  "changeType": "modified"
                }
              ]
...
              "message": "create-a-and-b",
...
              "changes": [
                {
                  "cliId": "u:n",
                  "filePath": "a.txt",
                  "changeType": "added"
                },
                {
                  "cliId": "u:p",
                  "filePath": "b.txt",
                  "changeType": "added"
                }
              ]
...

"#]]);
}

#[test]
fn long_file_cli_ids_are_aligned() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("commits-with-same-prefix");

    // Must set metadata to match the scenario, or else the old APIs used here won't deliver.
    env.setup_metadata(&["A"]);

    // foo1 has a CLI ID of length 2; the others have length 3
    env.file("foo1", "contents");
    env.file("foo23", "contents");
    env.file("foo242", "contents");

    // Even with differing lengths, the IDs are aligned
    env.but("status")
        .with_color_for_svg()
        .assert()
        .success()
        .stderr_eq(snapbox::str![])
        .stdout_eq(snapbox::file![
            "snapshots/status/long-file-cli-ids-are-aligned.stdout.term.svg"
        ]);
}

#[test]
fn commit_ids_are_aligned_within_a_branch() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("two-stacks");
    env.setup_metadata(&["A", "B"]);

    env.file("new-file", "first");
    env.invoke_git("config --local gitbutler.testing.changeId 1234");
    env.but("commit -b A -m first").assert().success();
    env.file("new-file", "second");
    env.invoke_git("config --local gitbutler.testing.changeId 1235");
    env.but("commit -b A -m second").assert().success();

    // The colliding change IDs need four characters, but the original commit needs three.
    env.but("status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
...
┊●   1235 second
┊●   1234 first
┊●   tpm  add A
...
┊●   lrm add B
...
"#]]);
}

#[test]
fn long_cli_ids() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("commits-with-same-prefix");

    // Must set metadata to match the scenario, or else the old APIs used here won't deliver.
    env.setup_metadata(&["A"]);

    // For "add A13" and "add A3", the IDs have 3 characters. The others have 2.
    env.but("status")
        .with_color_for_svg()
        .assert()
        .success()
        .stderr_eq(snapbox::str![])
        .stdout_eq(snapbox::file![
            "snapshots/status/long-cli-ids.stdout.term.svg"
        ]);
}

#[test]
fn json_commit_cli_ids_use_change_ids() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("commits-with-same-prefix");

    // Must set metadata to match the scenario, or else the old APIs used here won't deliver.
    env.setup_metadata(&["A"]);

    // Assert that JSON exposes each full change ID and uses its display-padded prefix as CLI ID,
    // while retaining the underlying commit ID.
    env.but("status --json -f")
        .allow_json()
        .with_assert(env.assert_with_uuid_and_timestamp_redactions())
        .assert()
        .success()
        .stderr_eq(snapbox::str![])
        .stdout_eq(snapbox::str![[r#"
...
          "commits": [
            {
              "cliId": "usn",
              "changeId": "usnytowxypnotllltxmxrklxpksltzzr",
              "commitId": "5c88a8ec10067ef547f14b467776d3584cd683ea",
              "createdAt": "[RFC_TIMESTAMP]",
              "message": "add A13/n",
...
            {
              "cliId": "opy",
              "changeId": "opypvmowxsmlvxvktmlrnqwkywlwlrno",
              "commitId": "a18ea48cd317c7c8fc9317b6f2427be4cdb2585d",
              "createdAt": "[RFC_TIMESTAMP]",
              "message": "add A12/n",
...
            {
...
            {
...
            {
...
            {
...
            {
...
            {
...
            {
...
            {
...
            {
              "cliId": "tvm",
              "changeId": "tvmyxqqsmtxrysurmzrxmylqrtmmxpyn",
              "commitId": "5c7c6d7f3854bb61978b410b1ae8146be9948b26",
              "createdAt": "[RFC_TIMESTAMP]",
              "message": "add A3/n",
...

"#]]);
}

#[test]
fn status_hint_with_uncommitted_changes() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);
    env.file("new-file.txt", "content");

    env.but("status")
        .with_color_for_svg()
        .assert()
        .success()
        .stderr_eq(snapbox::str![])
        .stdout_eq(snapbox::file![
            "snapshots/status/hints/status-hint-with-uncommitted-changes.stdout.term.svg"
        ]);
}

#[test]
fn status_hint_clean_workspace() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);

    env.but("status")
        .with_color_for_svg()
        .assert()
        .success()
        .stderr_eq(snapbox::str![])
        .stdout_eq(snapbox::file![
            "snapshots/status/hints/status-hint-clean-workspace.stdout.term.svg"
        ]);
}

#[test]
fn status_hint_when_no_branches() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("zero-stacks");
    env.setup_metadata(&[]);

    env.but("status")
        .with_color_for_svg()
        .assert()
        .success()
        .stderr_eq(snapbox::str![])
        .stdout_eq(snapbox::file![
            "snapshots/status/hints/status-hint-no-branches.stdout.term.svg"
        ]);
}

#[test]
fn status_no_hint_flag_suppresses_hint() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);

    env.but("status --no-hint")
        .with_color_for_svg()
        .assert()
        .success()
        .stderr_eq(snapbox::str![])
        .stdout_eq(snapbox::file![
            "snapshots/status/hints/status-no-hint.stdout.term.svg"
        ]);
}

#[test]
fn status_shows_no_commits_label_for_empty_branch() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("two-stacks-one-empty");
    env.setup_metadata(&["A", "B"]);

    env.but("status")
        .with_color_for_svg()
        .assert()
        .success()
        .stderr_eq(snapbox::str![])
        .stdout_eq(snapbox::file![
            "snapshots/status/classification/status-shows-no-commits-label.stdout.term.svg"
        ]);
}

#[test]
fn status_upstream_merge_status_empty() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("two-stacks-one-empty");
    env.setup_metadata(&["A", "B"]);

    env.but("status --upstream")
        .env("NO_BG_TASKS", "1")
        .with_color_for_svg()
        .assert()
        .success()
        .stderr_eq(snapbox::str![])
        .stdout_eq(snapbox::file![
            "snapshots/status/upstream/status-upstream-merge-status-empty.stdout.term.svg"
        ]);
}

#[test]
fn status_upstream_summary_without_flag() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("upstream-many-commits");
    env.setup_metadata(&["A"]);

    env.but("status")
        .env("NO_BG_TASKS", "1")
        .with_color_for_svg()
        .assert()
        .success()
        .stderr_eq(snapbox::str![])
        .stdout_eq(snapbox::file![
            "snapshots/status/upstream/status-upstream-summary.stdout.term.svg"
        ]);
}

#[test]
fn status_upstream_label_includes_local_target() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("upstream-many-commits");
    env.setup_metadata_at_target(&["A"], "refs/heads/base");
    env.invoke_git("branch --set-upstream-to=origin/main main");
    env.invoke_git("config gitbutler.project.targetRef refs/heads/main");
    env.invoke_git("branch unrelated origin/main");

    env.but("status")
        .env("NO_BG_TASKS", "1")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
...
┊● [..] (main, upstream: origin/main) 10 new commits
...
"#]]);
    env.but("status --upstream")
        .env("NO_BG_TASKS", "1")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
...
┊╭┄ (main, upstream: origin/main) 10 new commits
...
"#]]);
}

#[test]
fn status_upstream_label_uses_configured_local_name() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("upstream-many-commits");
    env.setup_metadata_at_target(&["A"], "refs/heads/base");
    env.invoke_git("branch trunk origin/main");
    env.invoke_git("branch --set-upstream-to=origin/main trunk");
    env.invoke_git("config gitbutler.project.targetRef refs/heads/trunk");

    env.but("status")
        .env("NO_BG_TASKS", "1")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
...
┊● [..] (trunk, upstream: origin/main) 10 new commits
...
"#]]);
}

#[test]
fn status_upstream_label_omits_local_target_behind() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("upstream-many-commits");
    env.setup_metadata_at_target(&["A"], "refs/heads/base");
    env.invoke_git("branch --set-upstream-to=origin/main main");
    env.invoke_git("config gitbutler.project.targetRef refs/heads/main");
    env.invoke_git("branch -f main base");

    env.but("status")
        .env("NO_BG_TASKS", "1")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
...
┊● [..] (upstream: origin/main) 10 new commits
...
"#]]);
}

#[test]
fn status_upstream_label_omits_local_target_ahead() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("upstream-many-commits");
    env.setup_metadata_at_target(&["A"], "refs/heads/base");
    env.invoke_git("branch --set-upstream-to=origin/main main");
    env.invoke_git("config gitbutler.project.targetRef refs/heads/main");
    env.invoke_git("checkout main");
    env.invoke_git("commit --allow-empty -m ahead");
    env.invoke_git("checkout gitbutler/workspace");

    env.but("status")
        .env("NO_BG_TASKS", "1")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
...
┊● [..] (upstream: origin/main) 10 new commits
...
"#]]);
}

#[test]
fn status_upstream_label_omits_local_target_diverged() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("upstream-many-commits");
    env.setup_metadata_at_target(&["A"], "refs/heads/base");
    env.invoke_git("branch --set-upstream-to=origin/main main");
    env.invoke_git("config gitbutler.project.targetRef refs/heads/main");
    env.invoke_git("branch -f main A");

    env.but("status")
        .env("NO_BG_TASKS", "1")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
...
┊● [..] (upstream: origin/main) 10 new commits
...
"#]]);
}

#[test]
fn status_upstream_detailed_with_flag() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("upstream-many-commits");
    env.setup_metadata_at_target(&["A"], "refs/heads/base");

    env.but("status --upstream")
        .env("NO_BG_TASKS", "1")
        .with_color_for_svg()
        .assert()
        .success()
        .stderr_eq(snapbox::str![])
        .stdout_eq(snapbox::file![
            "snapshots/status/upstream/status-upstream-detailed.stdout.term.svg"
        ]);
}

#[test]
fn status_upstream_detailed_truncates_after_8() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("upstream-many-commits");
    env.setup_metadata_at_target(&["A"], "refs/heads/base");

    env.but("status --upstream")
        .env("NO_BG_TASKS", "1")
        .with_color_for_svg()
        .assert()
        .success()
        .stderr_eq(snapbox::str![])
        .stdout_eq(snapbox::file![
            "snapshots/status/upstream/status-upstream-truncates-after-8.stdout.term.svg"
        ]);
}

#[test]
fn status_upstream_and_merge_base_messages_truncate_when_unpaged() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("upstream-long-messages");
    env.setup_metadata_at_target(&["A"], "refs/heads/base");

    env.but("status --upstream")
        .env("NO_BG_TASKS", "1")
        .assert()
        .success()
        .stderr_eq(snapbox::str![])
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [A] [✓ upstream merges cleanly]
┊●   lvx add A
├╯
┊
┊╭┄ (main, upstream: origin/main) 1 new commit
┊● 67247ca add upstream-commit-message-that-is-intentionally-very-very-long-to-exc…
┊┊
├╯ 9fd740d (common base) 2000-01-02 add merge-base-message-that-is-intentio…

Hint: origin/main moved ahead; run `but pull` to update the workspace

"#]]);
}

#[test]
fn status_upstream_merge_status_integrated() {
    let env =
        Sandbox::init_scenario_with_target_and_default_settings("upstream-integrated-with-updates");
    env.setup_metadata_at_target(&["A", "B"], "refs/heads/base");

    env.but("status --upstream")
        .env("NO_BG_TASKS", "1")
        .with_color_for_svg()
        .assert()
        .success()
        .stderr_eq(snapbox::str![])
        .stdout_eq(snapbox::file![
            "snapshots/status/upstream/status-upstream-merge-status-integrated.stdout.term.svg"
        ]);
}

#[test]
fn status_marks_merged_upstream_without_upstream_flag() {
    let env =
        Sandbox::init_scenario_with_target_and_default_settings("upstream-integrated-with-updates");
    env.setup_metadata_at_target(&["A", "B"], "refs/heads/base");

    env.but("status")
        .env("NO_BG_TASKS", "1")
        .assert()
        .success()
        .stderr_eq(snapbox::str![])
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [A] (merged upstream)
┊●   nyq A-change
├╯
┊
┊╭┄ h0 [B]
┊●   kyl B-change
├╯
┊
┊● 9354ac4 (main, upstream: origin/main) 2 new commits
├╯ efc9211 (common base) 2000-01-02 base

Hint: origin/main moved ahead; run `but pull` to update the workspace
Hint: branches marked `(merged upstream)` have landed; run `but pull` to remove them, or start new work on another branch

"#]]);
}

#[test]
fn status_marks_empty_remote_branch_merged_upstream() {
    let env =
        Sandbox::init_scenario_with_target_and_default_settings("upstream-merged-empty-branch");

    env.but("apply origin/document-but-pr-skill")
        .env("NO_BG_TASKS", "1")
        .assert()
        .success()
        .stderr_eq(snapbox::str![])
        .stdout_eq(snapbox::str![[r#"
Applied remote branch 'origin/document-but-pr-skill' to workspace

"#]]);

    env.but("status")
        .env("NO_BG_TASKS", "1")
        .assert()
        .success()
        .stderr_eq(snapbox::str![])
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ do [document-but-pr-skill] (merged upstream) (no commits)
├╯
┊
┊● 55165db (main, upstream: origin/main) 1 new commit
├╯ 080592b (common base) 2000-01-02 add document-but-pr-skill

Hint: origin/main moved ahead; run `but pull` to update the workspace
Hint: branches marked `(merged upstream)` have landed; run `but pull` to remove them, or start new work on another branch

"#]]);

    snapbox::assert_data_eq!(
        env.git_log(),
        snapbox::str![[r#"
*   55165db (origin/main, origin/HEAD, main, gitbutler/target) merge document-but-pr-skill
|\  
| | * ef247f6 (HEAD -> gitbutler/workspace) GitButler Workspace Commit
| |/  
| * 080592b (origin/document-but-pr-skill, document-but-pr-skill) add document-but-pr-skill
|/  
* 563a7fc add base

"#]]
        .raw()
    );

    assert_pull_removes_merged_upstream_branch(&env);
}

#[test]
fn status_marks_fast_forward_remote_branch_merged_upstream_when_tip_matches_target() {
    let env =
        Sandbox::init_scenario_with_target_and_default_settings("upstream-merged-empty-branch-ff");
    env.set_target_sha("refs/heads/base");

    env.but("apply origin/document-but-pr-skill")
        .env("NO_BG_TASKS", "1")
        .assert()
        .success()
        .stderr_eq(snapbox::str![])
        .stdout_eq(snapbox::str![[r#"
Applied remote branch 'origin/document-but-pr-skill' to workspace

"#]]);

    let output = env
        .but("status")
        .env("NO_BG_TASKS", "1")
        .assert()
        .success()
        .stderr_eq(snapbox::str![])
        .get_output()
        .stdout
        .clone();
    let output = String::from_utf8_lossy(&output);
    assert!(
        output.contains("[document-but-pr-skill] (merged upstream)"),
        "the fast-forward merged branch should be labelled as merged upstream:\n{output}"
    );

    assert_pull_removes_merged_upstream_branch(&env);
}

/// An empty branch stacked on top of a branch that merged upstream must not be treated
/// as merged itself: it contributed no commits of its own. Regression test for `but status`
/// labelling it `(merged upstream)` and `but pull` deleting the whole stack (including the
/// unmerged top branch) because every branch was wrongly classified as integrated.
#[test]
fn unmerged_empty_branch_above_merged_one_is_not_treated_as_merged() {
    let env = Sandbox::init_scenario_with_target_and_default_settings(
        "upstream-merged-branch-below-empty-branch",
    );
    env.setup_metadata(&["bottom"]);
    // Stack `top` directly above `bottom` so they form a single two-branch stack.
    {
        use but_core::RefMetadata as _;
        use std::ops::DerefMut as _;
        let mut meta = env.meta();
        let ws_ref: &gix::refs::FullNameRef = but_core::WORKSPACE_REF_NAME.try_into().unwrap();
        let mut ws = meta.workspace(ws_ref).unwrap();
        ws.deref_mut()
            .insert_new_segment_above_anchor_if_not_present(
                "refs/heads/top".try_into().unwrap(),
                "refs/heads/bottom".try_into().unwrap(),
            );
        meta.set_workspace(&ws).unwrap();
    }

    // `bottom` merged upstream; `top` rests on it and must not be labelled merged.
    env.but("status")
        .env("NO_BG_TASKS", "1")
        .assert()
        .success()
        .stderr_eq(snapbox::str![])
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ to [top] (no commits)
┊│
┊├┄ bo [bottom] (merged upstream) (no commits)
├╯
┊
┊● 334227d (main, upstream: origin/main) 1 new commit
├╯ 141de4f (common base) 2000-01-02 add bottom

Hint: origin/main moved ahead; run `but pull` to update the workspace
Hint: branches marked `(merged upstream)` have landed; run `but pull` to remove them, or start new work on another branch

"#]]);

    snapbox::assert_data_eq!(
        env.git_log(),
        snapbox::str![[r#"
* 07e525c (HEAD -> gitbutler/workspace) GitButler Workspace Commit
| *   334227d (origin/main, origin/HEAD, main) merge bottom
| |\  
| |/  
|/|   
* | 141de4f (origin/top, origin/bottom, top, bottom) add bottom
|/  
* 563a7fc add base

"#]]
        .raw()
    );

    env.invoke_git("remote set-url origin .");
    env.but("pull").env("NO_BG_TASKS", "1").assert().success();

    snapbox::assert_data_eq!(
        env.git_log(),
        snapbox::str![[r#"
*   334227d (HEAD -> top, origin/main, origin/HEAD, main, gitbutler/target) merge bottom
|\  
| * 141de4f (origin/top) add bottom
|/  
* 563a7fc add base

"#]]
        .raw()
    );

    let branches: Vec<String> = status_json(&env)["stacks"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|stack| stack["branches"].as_array().into_iter().flatten())
        .map(|b| b["name"].as_str().unwrap_or_default().to_string())
        .collect();
    assert!(
        branches.iter().any(|b| b == "top"),
        "`but pull` must keep the unmerged `top` branch, got: {branches:?}"
    );
}

/// A branch whose only commit introduces no changes of its own, stacked on top of a
/// branch that was *squash-merged* upstream, must not be treated as merged itself: it
/// contributed nothing that was merged. Regression test for the data-loss bug where the
/// squash-merge trial let the no-change top commit "borrow" the cumulative content of the
/// squash-merged `bottom` below it, so `but status` labelled `top` `(merged upstream)` and
/// `but pull` deleted the whole stack — losing the unmerged `top` branch. The genuinely
/// squash-merged `bottom` must still be detected and removed.
#[test]
fn no_change_commit_above_squash_merged_branch_is_not_treated_as_merged() {
    let env = Sandbox::init_scenario_with_target_and_default_settings(
        "upstream-squash-merged-below-no-change-branch",
    );
    env.setup_metadata(&["bottom"]);
    // Stack `top` directly above `bottom` so they form a single two-branch stack.
    {
        use but_core::RefMetadata as _;
        use std::ops::DerefMut as _;
        let mut meta = env.meta();
        let ws_ref: &gix::refs::FullNameRef = but_core::WORKSPACE_REF_NAME.try_into().unwrap();
        let mut ws = meta.workspace(ws_ref).unwrap();
        ws.deref_mut()
            .insert_new_segment_above_anchor_if_not_present(
                "refs/heads/top".try_into().unwrap(),
                "refs/heads/bottom".try_into().unwrap(),
            );
        meta.set_workspace(&ws).unwrap();
    }

    // `bottom` was squash-merged upstream and must be labelled `(merged upstream)`.
    // `top`'s sole commit introduces no changes, so it must NOT be labelled merged.
    let status = env
        .but("status --json")
        .allow_json()
        .env("NO_BG_TASKS", "1")
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let status: serde_json::Value = serde_json::from_slice(&status).unwrap();
    let branch_status_of = |name: &str| -> String {
        status["stacks"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|stack| stack["branches"].as_array().into_iter().flatten())
            .find(|b| b["name"].as_str() == Some(name))
            .and_then(|b| b["branchStatus"].as_str())
            .unwrap_or_default()
            .to_string()
    };
    assert_eq!(
        branch_status_of("bottom"),
        "integrated",
        "`bottom` was squash-merged upstream and must be detected as integrated"
    );
    assert_ne!(
        branch_status_of("top"),
        "integrated",
        "`top`'s no-change commit must NOT be treated as integrated"
    );

    env.invoke_git("remote set-url origin .");
    env.but("pull").env("NO_BG_TASKS", "1").assert().success();

    let branches: Vec<String> = status_json(&env)["stacks"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|stack| stack["branches"].as_array().into_iter().flatten())
        .map(|b| b["name"].as_str().unwrap_or_default().to_string())
        .collect();
    assert!(
        branches.iter().any(|b| b == "top"),
        "`but pull` must keep the unmerged `top` branch, got: {branches:?}"
    );
    assert!(
        !branches.iter().any(|b| b == "bottom"),
        "`but pull` must remove the genuinely squash-merged `bottom` branch, got: {branches:?}"
    );
}

fn assert_pull_removes_merged_upstream_branch(env: &Sandbox) {
    env.invoke_git("remote set-url origin .");
    env.but("pull").env("NO_BG_TASKS", "1").assert().success();

    let status_after = env
        .but("status --json")
        .allow_json()
        .env("NO_BG_TASKS", "1")
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let status_after: serde_json::Value = serde_json::from_slice(&status_after).unwrap();
    assert_eq!(
        status_after["stacks"].as_array().unwrap().len(),
        0,
        "the merged upstream branch should be removed by `but pull`"
    );
}

/// Like `status_upstream_merge_status_integrated`, but the fixture adds two
/// extra branches (`extra-untracked`, `extra-untracked-2`) that point at `base`
/// and are NOT registered in workspace metadata.
///
/// Setup (fixture `upstream-integrated-with-extra-branch`):
/// - Branches `A` and `B` each have one commit on top of `base`.
/// - `origin/main` has advanced past `base` with a cherry-pick of A plus
///   a `main-advance` commit.
/// - `extra-untracked` and `extra-untracked-2` point at `base` with no
///   commits of their own.
/// - Only `A` and `B` are registered in `setup_metadata`.
///
/// Expected: both extra branches are pruned entirely.
#[test]
fn status_upstream_prunes_untracked_integrated_branch() {
    let env = Sandbox::init_scenario_with_target_and_default_settings_slow(
        "upstream-integrated-with-extra-branch",
    );
    // Only register A and B — `extra-untracked` is deliberately omitted.
    env.setup_metadata_at_target(&["A", "B"], "refs/heads/base");

    env.but("status --upstream")
        .env("NO_BG_TASKS", "1")
        .assert()
        .success()
        .stderr_eq(snapbox::str![])
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [A] (merged upstream)
┊●   nyq A-change
├╯
┊
┊╭┄ h0 [B] [✓ upstream merges cleanly]
┊●   kyl B-change
├╯
┊
┊╭┄ (main, upstream: origin/main) 2 new commits
┊● 9354ac4 main-advance
┊● 756ee31 A-change
┊┊
├╯ efc9211 (common base) 2000-01-02 base

Hint: origin/main moved ahead; run `but pull` to update the workspace
Hint: branches marked `(merged upstream)` have landed; run `but pull` to remove them, or start new work on another branch

"#]]);
}

/// Same fixture as `status_upstream_prunes_untracked_integrated_branch`, but
/// `extra-untracked` is now registered in `setup_metadata` (simulating
/// auto-discovery), while `extra-untracked-2` remains unregistered.
///
/// Expected: `extra-untracked` is kept (metadata-tracked), `extra-untracked-2`
/// is pruned (not tracked).
#[test]
fn status_upstream_prunes_metadata_tracked_integrated_branches() {
    let env = Sandbox::init_scenario_with_target_and_default_settings_slow(
        "upstream-integrated-with-extra-branch",
    );
    // Register A, B, and extra-untracked (simulating auto-discovery).
    // extra-untracked-2 remains unregistered.
    env.setup_metadata_at_target(&["A", "B", "extra-untracked"], "refs/heads/base");

    env.but("status --upstream")
        .env("NO_BG_TASKS", "1")
        .assert()
        .success()
        .stderr_eq(snapbox::str![])
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [A] (merged upstream)
┊●   nyq A-change
├╯
┊
┊╭┄ h0 [B] [✓ upstream merges cleanly]
┊●   kyl B-change
├╯
┊
┊╭┄ ex [extra-untracked] ○ empty (no commits)
├╯
┊
┊╭┄ (main, upstream: origin/main) 2 new commits
┊● 9354ac4 main-advance
┊● 756ee31 A-change
┊┊
├╯ efc9211 (common base) 2000-01-02 base

Hint: origin/main moved ahead; run `but pull` to update the workspace
Hint: branches marked `(merged upstream)` have landed; run `but pull` to remove them, or start new work on another branch

"#]]);
}

/// Two branches with different merge bases against the target.
///
/// Setup (fixture `upstream-different-bases`):
/// - `A` forks from `base` with one commit.
/// - `origin/main` has two commits on top of `base`: `M1` and `M2`.
/// - `B` forks from `M2` (the current `origin/main` tip) with one commit.
///
/// The workspace base is the lowest common base (`base`), but B's lane ends at
/// the local `main` on `M2`: it holds nothing beyond `origin/main`, so `M1` and
/// `M2` are base for B rather than a `main` branch at the bottom of its stack.
#[test]
fn status_upstream_prunes_with_different_bases() {
    let env =
        Sandbox::init_scenario_with_target_and_default_settings_slow("upstream-different-bases");
    env.setup_metadata(&["A", "B"]);
    // This test wants the target sha to be the common ancestor ancestor of the
    // workspace.
    env.set_target_sha("refs/heads/base");

    env.but("status --upstream")
        .env("NO_BG_TASKS", "1")
        .assert()
        .success()
        .stderr_eq(snapbox::str![])
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [A] [✓ upstream merges cleanly]
┊●   nyq A-change
├╯
┊
┊╭┄ h0 [B] [✓ upstream merges cleanly]
┊●   wxl B-change
├╯
┊
┊╭┄ (main, upstream: origin/main) 2 new commits
┊● ba5149e M2
┊● 6daac93 M1
┊┊
├╯ efc9211 (common base) 2000-01-02 base

Hint: origin/main moved ahead; run `but pull` to update the workspace

"#]]);
}

/// Simulate a `git fetch` that advances `origin/main` after the workspace
/// commit was created.
///
/// Setup (fixture `upstream-advanced-after-workspace`):
/// - `A` and `B` each have one commit on top of `base`.
/// - The workspace commit was created when `origin/main` pointed at `base`.
/// - A fetch then advances `origin/main` by two commits (`first-advance`,
///   `second-advance`) that are *not* ancestors of the workspace commit.
/// - `old-integrated` points at `first-advance` and is added to A's stack
///   metadata (simulating auto-discovery).
///
/// Expected: `old-integrated` must NOT appear in any workspace stack, because
/// its tip is only reachable from the new target (post-fetch), not from the
/// workspace commit.
#[test]
fn status_upstream_advanced_target_does_not_leak_branches() {
    let env = Sandbox::init_scenario_with_target_and_default_settings_slow(
        "upstream-advanced-after-workspace",
    );
    env.setup_metadata(&["A", "B"]);

    // Add old-integrated to A's stack in metadata, simulating auto-discovery
    // before the branch was integrated upstream.
    {
        use but_core::RefMetadata;
        use std::ops::DerefMut;
        let mut meta = env.meta();
        let ws_ref: &gix::refs::FullNameRef = but_core::WORKSPACE_REF_NAME.try_into().unwrap();
        let mut ws = meta.workspace(ws_ref).unwrap();
        ws.deref_mut()
            .insert_new_segment_above_anchor_if_not_present(
                "refs/heads/old-integrated".try_into().unwrap(),
                "refs/heads/A".try_into().unwrap(),
            );
        meta.set_workspace(&ws).unwrap();
    }

    let output = env
        .but("status --upstream")
        .env("NO_BG_TASKS", "1")
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);

    // old-integrated must NOT appear in any workspace stack
    assert!(
        !stdout.contains("old-integrated"),
        "old-integrated should not appear in workspace stacks, but got:\n{stdout}"
    );
}

#[test]
fn status_upstream_merge_status_conflicted() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("upstream-conflicted");
    env.setup_metadata_at_target(&["A"], "refs/heads/base");

    env.but("status --upstream")
        .env("NO_BG_TASKS", "1")
        .with_color_for_svg()
        .assert()
        .success()
        .stderr_eq(snapbox::str![])
        .stdout_eq(snapbox::file![
            "snapshots/status/upstream/status-upstream-merge-status-conflicted.stdout.term.svg"
        ]);
}

#[test]
fn status_shows_pushed_commit_marker() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("status-pushed");
    env.setup_metadata(&["A"]);

    env.but("status")
        .with_color_for_svg()
        .assert()
        .success()
        .stderr_eq(snapbox::str![])
        .stdout_eq(snapbox::file![
            "snapshots/status/classification/status-shows-pushed-commit-marker.stdout.term.svg"
        ]);
}

#[test]
fn status_shows_rewritten_branch_with_remote_and_local_commits() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("status-modified");
    env.setup_metadata(&["A"]);

    env.but("status")
        .with_color_for_svg()
        .assert()
        .success()
        .stderr_eq(snapbox::str![])
        .stdout_eq(snapbox::file![
            "snapshots/status/classification/status-shows-rewritten-branch-with-remote-and-local-commits.stdout.term.svg"
        ]);
}

#[test]
fn status_marks_rewritten_commit_when_old_workspace_contains_remote_version() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("status-pushed");
    env.setup_metadata(&["A"]);
    env.but("switch A").assert().success();
    env.file("A", "amended\n");
    env.but("amend A --target A").assert().success();

    // seeing ◐ is the important bit here, it tells the user that the commit has been rewritten
    env.but("status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [A] [HEAD]
┊◐   [..] add A
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);
}

#[test]
fn agent_status_explains_rewritten_commit_marker() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("zero-stacks");
    env.setup_metadata(&[]);

    env.file("one.txt", "one\n");
    env.but("commit -m 'add one' -b A")
        .assert()
        .success()
        .stderr_eq(snapbox::str![]);
    env.invoke_git("update-ref refs/remotes/origin/A refs/heads/A");

    env.file("one.txt", "one amended\n");
    let target_commit = env.invoke_git("rev-parse --short refs/heads/A");
    env.but(format!("amend one.txt --target {target_commit}"))
        .assert()
        .success()
        .stderr_eq(snapbox::str![]);

    env.but("status")
        .assert()
        .success()
        .stderr_eq(snapbox::str![])
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [A]
┊◐   [..] add one
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);

    // The first agent-detected invocation also delivers the skill-install
    // notice ahead of the graph (the sandbox home has no skill installed).
    env.but("status")
        .as_agent()
        .assert()
        .success()
        .stderr_eq(snapbox::str![])
        .stdout_eq(snapbox::str![[r#"
⚠ AGENT ACTION REQUIRED: The GitButler skill is not installed for this agent.
To work effectively with but, run: but skill install
Then read the installed SKILL.md path printed by that command and continue.
This notice repeats until the skill is installed. If it still appears after installing, report it instead of retrying.

╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [A]
┊◐   [..] add one
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: ◐ means rewritten locally vs upstream.
Hint: commits are listed newest first. The first token on each line is the ID to use in commands.

"#]]);
}

#[test]
fn conflicted_uncommitted_file_is_surfaced() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);

    // Leave behind what a conflicting workspace update produces for an uncommitted
    // file: conflict markers in the worktree and unmerged entries in the index.
    env.file(
        "conflicted.txt",
        "<<<<<<< ours\nours\n=======\ntheirs\n>>>>>>> theirs\n",
    );
    env.invoke_bash(
        r#"base=$(echo base | git hash-object -w --stdin) &&
ours=$(echo ours | git hash-object -w --stdin) &&
theirs=$(echo theirs | git hash-object -w --stdin) &&
printf '100644 %s 1\tconflicted.txt\n100644 %s 2\tconflicted.txt\n100644 %s 3\tconflicted.txt\n' "$base" "$ours" "$theirs" | git update-index --index-info"#,
    );

    env.but("status")
        .assert()
        .success()
        .stderr_eq(snapbox::str![])
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted]
┊    conflicted.txt {conflicted}
┊
┊╭┄ g0 [A]
┊●   tpm add A
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M
⚠ Uncommitted file conflicts: edit each file to the wanted contents (or delete it), then run `but resolve <path>...` to mark it resolved.

Hint: run `but help` for all commands

"#]]);

    assert_eq!(
        status_json(&env)["conflictedFiles"],
        serde_json::json!(["conflicted.txt"]),
        "JSON status should list uncommitted files with unresolved index conflicts"
    );

    // Committing composes the oplog snapshot and the pre-commit hook index swap;
    // both must tolerate the unmerged index, and the conflict must survive.
    env.file("other.txt", "unrelated\n");
    env.but("commit -b A -m unrelated").assert().success();
    assert_eq!(
        env.invoke_git("ls-files --unmerged").lines().count(),
        3,
        "the index conflict survives the commit, including the hook index swap"
    );
    assert_eq!(
        env.invoke_git("show --name-only --format= A --"),
        "other.txt",
        "the commit contains only the unrelated file, not the conflicted one"
    );

    // Once marked resolved, the file becomes an ordinary committable change and
    // the warning disappears.
    env.file("conflicted.txt", "resolved\n");
    env.but("resolve conflicted.txt")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
✓ Marked as resolved: conflicted.txt

"#]]);
    assert_eq!(
        status_json(&env)["conflictedFiles"],
        serde_json::Value::Null,
        "the conflict warning is gone after resolving"
    );
    assert!(
        status_json(&env)["uncommittedChanges"]
            .as_array()
            .is_some_and(|changes| changes
                .iter()
                .any(|change| change["filePath"] == "conflicted.txt")),
        "the resolved file becomes an ordinary committable change"
    );
}

#[test]
fn status_in_edit_mode_delegates_to_resolve_status() {
    let env = enter_edit_mode_with_conflicted_commit();

    env.file("file.txt", "resolved content\n");
    env.invoke_git("add file.txt");

    env.but("status")
        .with_color_for_svg()
        .assert()
        .success()
        .stderr_eq(snapbox::str![])
        .stdout_eq(snapbox::file![
            "snapshots/status/edit-mode/status-delegates-to-resolve-status.stdout.term.svg"
        ]);
}

#[test]
fn status_file_prefixed_with_persisted_or_synthetic_change_id() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);

    env.file("B", "Some content");
    env.invoke_git("config --local gitbutler.testing.changeId 1234");

    env.but("commit -m 'Commit with change ID'")
        .assert()
        .success();

    env.but("status -f")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [A]
┊●   123 Commit with change ID
┊│     123:p A B
┊●   tpm add A
┊│     tpm:t A A
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);
}

#[test]
fn file_ids_are_nicely_aligned() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("zero-stacks");
    env.setup_metadata(&[]);

    for n in 0..10 {
        env.file(format!("file-{n}.txt"), "file #{n} content");
    }

    env.but("status -f")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted]
┊   rr A file-0.txt
┊   kr A file-1.txt
┊   tp A file-2.txt
┊   vk A file-3.txt
┊   wx A file-4.txt
┊   wv A file-5.txt
┊   wk A file-6.txt
┊   xx A file-7.txt
┊   mv A file-8.txt
┊   zx A file-9.txt
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but branch new` to create a new branch to work on

"#]]);

    env.but("commit -m 'add files'").assert().success();

    env.but("status -f")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ br [a-branch-1]
┊●   rlo add files
┊│     rlo:r  A file-0.txt
┊│     rlo:k  A file-1.txt
┊│     rlo:t  A file-2.txt
┊│     rlo:v  A file-3.txt
┊│     rlo:wx A file-4.txt
┊│     rlo:wv A file-5.txt
┊│     rlo:wk A file-6.txt
┊│     rlo:x  A file-7.txt
┊│     rlo:m  A file-8.txt
┊│     rlo:z  A file-9.txt
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);

    // ensure verbose output is also nicely aligned
    env.but("status -vf")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ br [a-branch-1]
┊● rlo author 2000-01-01 00:00:00 +0000 (sha 2309e7c)
┊│     add files
┊│     rlo:r  A file-0.txt
┊│     rlo:k  A file-1.txt
┊│     rlo:t  A file-2.txt
┊│     rlo:v  A file-3.txt
┊│     rlo:wx A file-4.txt
┊│     rlo:wv A file-5.txt
┊│     rlo:wk A file-6.txt
┊│     rlo:x  A file-7.txt
┊│     rlo:m  A file-8.txt
┊│     rlo:z  A file-9.txt
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);
}

/// A linked worktree resting on a workspace commit is drawn as a lane off that commit, one
/// resting below the workspace stands on its own, and every ID printed resolves.
#[test]
fn worktree_lanes() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("two-stacks");
    env.setup_metadata(&["A", "B"]);

    // The first read archives every worktree already on disk, so the ones under test have to
    // be created after it.
    env.but("status").assert().success();

    // Checked out into the per-test temp dir, as the scenario directory is reused across runs.
    let wt = env.app_data_dir().join("worktrees");
    but_testsupport::invoke_bash_at_dir(
        &format!(
            r#"
        git worktree add -q -b wt-inside "{wt}/wt-inside" A
        (cd "{wt}/wt-inside" && git commit -q --allow-empty -m "worktree work" && echo dirty >note.txt)
        git worktree add -q --detach "{wt}/wt-at" B
        git worktree add -q -b wt-outside "{wt}/wt-outside" main
        (cd "{wt}/wt-outside" && git commit -q --allow-empty -m "off the target")
        "#,
            wt = wt.display()
        ),
        env.projects_root(),
    );

    env.but("status")
        .assert()
        .success()
        .stderr_eq(snapbox::str![])
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊ ╭┄ wt:@ [uncommitted] {wt-inside}
┊ ┊   wx A note.txt
┊ ├┄ wt [wt-inside]
┊ ●   pwn worktree work (no changes)
┊╭╯
┊├┄ g0 [A]
┊●   tpm add A
├╯
┊
┊ ╭┄ i0:@ [uncommitted] {wt-at} (no changes)
┊ ├┄ i0 (no commits)
┊╭╯
┊├┄ h0 [B]
┊●   lrm add B
├╯
┊
┊╭┄ ou:@ [uncommitted] {wt-outside} (no changes)
┊├┄ ou [wt-outside]
┊●   zum off the target (no changes)
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);

    // The IDs printed above have to be usable, or the lanes are decoration.
    env.but("show pwn")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
Commit:    fb0cf2a5252830e6d4697a7c19cd86dd36e323c5
Author:    author <author@example.com>
Date:      2000-01-02 00:00:00 +0000 ([Y] ago)
Committer: committer <committer@example.com>

worktree work


"#]]);
    env.but("show zum")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
Commit:    ef1fd236b17f3b9238c4f5be50fcfaa93f6a6ba0
Author:    author <author@example.com>
Date:      2000-01-02 00:00:00 +0000 ([Y] ago)
Committer: committer <committer@example.com>

off the target


"#]]);
    env.but("diff wx").assert().success().stdout_eq(
        snapbox::str![[r#"
─────────────────╮
 wx:a A note.txt │
─────────────────╯

@@ -1,0 +1,1 @@
───────────────
  ┊ 1 │ +dirty

"#]]
        .raw(),
    );
    // `<worktree>:@` names that worktree's whole uncommitted area, and a filename
    // scoped by worktree name reaches into that worktree only.
    env.but("diff wt:@").assert().success().stdout_eq(
        snapbox::str![[r#"
─────────────────╮
 wx:a A note.txt │
─────────────────╯

@@ -1,0 +1,1 @@
───────────────
  ┊ 1 │ +dirty

"#]]
        .raw(),
    );
    env.but("diff wt-inside:note.txt")
        .assert()
        .success()
        .stdout_eq(
            snapbox::str![[r#"
─────────────────╮
 wx:a A note.txt │
─────────────────╯

@@ -1,0 +1,1 @@
───────────────
  ┊ 1 │ +dirty

"#]]
            .raw(),
        );

    // The JSON view lists the same worktrees, each base telling whether it is inside the
    // workspace, so scripted callers see what the lanes show.
    snapbox::assert_data_eq!(
        serde_json::to_string_pretty(&status_json(&env)["worktrees"]).unwrap(),
        snapbox::str![[r#"
[
  {
    "cliId": "i0",
    "name": "wt-at",
    "reference": null,
    "base": {
      "commitId": "d3e2ba36c529fbdce8de90593e22aceae21f9b17",
      "inWorkspace": true
    },
    "uncommittedChanges": [],
    "branches": [
      {
        "cliId": "i0",
        "name": "",
        "commits": [],
        "upstreamCommits": [],
        "branchStatus": "completelyUnpushed",
        "reviewId": null,
        "ci": null
      }
    ]
  },
  {
    "cliId": "wt",
    "name": "wt-inside",
    "reference": "refs/heads/wt-inside",
    "base": {
      "commitId": "9477ae721ab521d9d0174f70e804ce3ff9f6fb56",
      "inWorkspace": true
    },
    "uncommittedChanges": [
      {
        "cliId": "wx",
        "filePath": "note.txt",
        "changeType": "added"
      }
    ],
    "branches": [
      {
        "cliId": "wt",
        "name": "wt-inside",
        "commits": [
          {
            "cliId": "pwn",
            "changeId": "pwnvnstnootyowqrwlulqtxotsznyvpv",
            "commitId": "fb0cf2a5252830e6d4697a7c19cd86dd36e323c5",
            "createdAt": "2000-01-01T00:00:00+00:00",
            "message": "worktree work\n",
            "authorName": "author",
            "authorEmail": "author@example.com",
            "conflicted": false,
            "reviewId": null,
            "changes": null
          }
        ],
        "upstreamCommits": [],
        "branchStatus": "completelyUnpushed",
        "reviewId": null,
        "ci": null
      }
    ]
  },
  {
    "cliId": "ou",
    "name": "wt-outside",
    "reference": "refs/heads/wt-outside",
    "base": {
      "commitId": "0dc37334a458df421bf67ea806103bf5004845dd",
      "inWorkspace": false,
      "behind": 0
    },
    "uncommittedChanges": [],
    "branches": [
      {
        "cliId": "ou",
        "name": "wt-outside",
        "commits": [
          {
            "cliId": "zum",
            "changeId": "zumtutknquukwkzpsmpkxwynvqmnklrm",
            "commitId": "ef1fd236b17f3b9238c4f5be50fcfaa93f6a6ba0",
            "createdAt": "2000-01-01T00:00:00+00:00",
            "message": "off the target\n",
            "authorName": "author",
            "authorEmail": "author@example.com",
            "conflicted": false,
            "reviewId": null,
            "changes": null
          }
        ],
        "upstreamCommits": [],
        "branchStatus": "completelyUnpushed",
        "reviewId": null,
        "ci": null
      }
    ]
  }
]
"#]]
        .raw(),
    );
}

/// A worktree resting on another worktree's tip is drawn above that worktree as a whole, joining
/// its lane, instead of standing on its own, and the upper commit's printed ID resolves.
#[test]
fn stacked_worktree_lanes() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("two-stacks");
    env.setup_metadata(&["A", "B"]);

    // The first read archives every worktree already on disk, so the ones under test have to
    // be created after it.
    env.but("status").assert().success();

    // Checked out into the per-test temp dir, as the scenario directory is reused across runs.
    let wt = env.app_data_dir().join("worktrees");
    but_testsupport::invoke_bash_at_dir(
        &format!(
            r#"
        git worktree add -q -b wt-first "{wt}/wt-first" A
        (cd "{wt}/wt-first" && git commit -q --allow-empty -m "first work")
        git worktree add -q -b wt-second "{wt}/wt-second" wt-first
        (cd "{wt}/wt-second" && git commit -q --allow-empty -m "second work")
        "#,
            wt = wt.display()
        ),
        env.projects_root(),
    );

    env.but("status")
        .assert()
        .success()
        .stderr_eq(snapbox::str![])
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊  ╭┄ se:@ [uncommitted] {wt-second} (no changes)
┊  ├┄ se [wt-second]
┊  ●   zzk second work (no changes)
┊ ╭╯
┊ ├┄ wt:@ [uncommitted] {wt-first} (no changes)
┊ ├┄ wt [wt-first]
┊ ●   tlr first work (no changes)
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

    // The upper lane's IDs have to be usable, or the lane is decoration.
    env.but("show zzk")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
Commit:    c617b8c44fb52ffd8ea574f49a4d940d76757f00
Author:    author <author@example.com>
Date:      2000-01-02 00:00:00 +0000 ([Y] ago)
Committer: committer <committer@example.com>

second work


"#]]);
}

/// Off a worktree outside the workspace, a worktree resting on the tip goes above its uncommitted
/// files, while one resting on a non-tip commit still opens above that commit.
#[test]
fn worktree_lanes_off_worktree_commits() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);

    // The first read archives every worktree already on disk, so the ones under test have to
    // be created after it.
    env.but("status").assert().success();

    // Checked out into the per-test temp dir, as the scenario directory is reused across runs.
    let wt = env.app_data_dir().join("worktrees");
    but_testsupport::invoke_bash_at_dir(
        &format!(
            r#"
        git worktree add -q -b lower "{wt}/lower" main
        (cd "{wt}/lower" && git commit -q --allow-empty -m "first on lower")
        (cd "{wt}/lower" && git commit -q --allow-empty -m "second on lower" && echo dirty >note.txt)
        git worktree add -q -b on-tip "{wt}/on-tip" lower
        (cd "{wt}/on-tip" && git commit -q --allow-empty -m "on the tip")
        git worktree add -q -b on-older "{wt}/on-older" lower~1
        (cd "{wt}/on-older" && git commit -q --allow-empty -m "on the older commit")
        "#,
            wt = wt.display()
        ),
        env.projects_root(),
    );

    env.but("status")
        .assert()
        .success()
        .stderr_eq(snapbox::str![])
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [A]
┊●   tpm add A
├╯
┊
┊ ╭┄ ti:@ [uncommitted] {on-tip} (no changes)
┊ ├┄ ti [on-tip]
┊ ●   lxw on the tip (no changes)
┊╭╯
┊├┄ lo:@ [uncommitted] {lower}
┊┊   wm A note.txt
┊├┄ lo [lower]
┊●   xtx second on lower (no changes)
┊┊
┊┊╭┄ on:@ [uncommitted] {on-older} (no changes)
┊┊├┄ on [on-older]
┊┊●   mmu on the older commit (no changes)
┊├╯
┊●   uwq first on lower (no changes)
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);
}

/// Several worktrees resting on the tip of a stack all go above its top branch, one of them with
/// another worktree on top of it, and join the lane of the stack.
#[test]
fn worktree_lanes_off_stack_tip() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);

    // Stack B above A, so the lanes are above a stack with more than one branch.
    env.but("branch new B --above A").assert().success();
    env.file("B", "on B\n");
    env.but("commit -b B -m 'commit on B'").assert().success();

    // Checked out into the per-test temp dir, as the scenario directory is reused across runs.
    let wt = env.app_data_dir().join("worktrees");
    but_testsupport::invoke_bash_at_dir(
        &format!(
            r#"
        git worktree add -q -b wt-first "{wt}/wt-first" B
        git worktree add -q -b wt-second "{wt}/wt-second" B
        (cd "{wt}/wt-second" && git commit -q --allow-empty -m "second work")
        git worktree add -q -b wt-third "{wt}/wt-third" wt-second
        (cd "{wt}/wt-third" && git commit -q --allow-empty -m "third work")
        "#,
            wt = wt.display()
        ),
        env.projects_root(),
    );

    env.but("status")
        .assert()
        .success()
        .stderr_eq(snapbox::str![])
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊ ╭┄ wt:@ [uncommitted] {wt-first} (no changes)
┊ ├┄ wt [wt-first] (no commits)
┊╭╯
┊┊
┊┊ ╭┄ th:@ [uncommitted] {wt-third} (no changes)
┊┊ ├┄ th [wt-third]
┊┊ ●   tvy third work (no changes)
┊┊╭╯
┊┊├┄ se:@ [uncommitted] {wt-second} (no changes)
┊┊├┄ se [wt-second]
┊┊●   lqw second work (no changes)
┊├╯
┊├┄ g0 [B]
┊●   qty commit on B
┊│
┊├┄ h0 [A]
┊●   tpm add A
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);
}

/// A linked worktree forked from the tip of a mid-stack branch joins that branch's header
/// above its commits, while one forked from a non-tip commit still opens above that commit.
#[test]
fn worktree_lane_off_mid_stack_branch_tip() {
    use but_testsupport::CommandExt as _;

    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);

    // Add a second commit to A and stack B above A so A is a mid-stack branch with multiple
    // commits.
    env.file("A2", "second on A\n");
    env.but("commit -b A -m 'second commit on A'")
        .assert()
        .success();
    env.but("branch new B --above A").assert().success();
    env.file("B", "on B\n");
    env.but("commit -b B -m 'commit on B'").assert().success();

    // Fork a linked worktree from the tip of mid-stack branch A and add a commit on it.
    env.but("worktree new C -A A").assert().success();
    let wt_c = env.linked_worktree_root("c");
    std::fs::write(wt_c.join("C"), "on C\n").unwrap();
    but_testsupport::git_at_dir(&wt_c).args(["add", "C"]).run();
    but_testsupport::git_at_dir(&wt_c)
        .args(["commit", "-q", "-m", "commit on C"])
        .run();

    // C's lane must join directly onto A's header so A's commits stay immediately under A.
    env.but("status")
        .assert()
        .success()
        .stderr_eq(snapbox::str![])
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [B]
┊●   oso commit on B
┊┊
┊┊╭┄ i0:@ [uncommitted] {c} (no changes)
┊┊├┄ i0 [C]
┊┊●   rvu commit on C
┊├╯
┊├┄ h0 [A]
┊●   ynv second commit on A
┊●   tpm add A
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);

    // A worktree forked from a non-tip commit of A still opens directly above that commit.
    env.but("worktree new D -A tpm").assert().success();
    let wt_d = env.linked_worktree_root("d");
    std::fs::write(wt_d.join("D"), "on D\n").unwrap();
    but_testsupport::git_at_dir(&wt_d).args(["add", "D"]).run();
    but_testsupport::git_at_dir(&wt_d)
        .args(["commit", "-q", "-m", "commit on D"])
        .run();

    env.but("status")
        .assert()
        .success()
        .stderr_eq(snapbox::str![])
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [B]
┊●   oso commit on B
┊┊
┊┊╭┄ i0:@ [uncommitted] {c} (no changes)
┊┊├┄ i0 [C]
┊┊●   rvu commit on C
┊├╯
┊├┄ h0 [A]
┊●   ynv second commit on A
┊┊
┊┊╭┄ j0:@ [uncommitted] {d} (no changes)
┊┊├┄ j0 [D]
┊┊●   rrv commit on D
┊├╯
┊●   tpm add A
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);
}

/// Running from inside a linked worktree resolves to the main worktree, so the workspace and
/// its IDs are the same as they are from the main worktree.
#[test]
fn status_from_inside_a_linked_worktree_shows_the_main_workspace() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("two-stacks");
    env.setup_metadata(&["A", "B"]);

    // The first read archives every worktree already on disk, so the ones under test have to
    // be created after it.
    env.but("status").assert().success();

    // Checked out into the per-test temp dir, as the scenario directory is reused across runs.
    let wt = env.app_data_dir().join("worktrees");
    but_testsupport::invoke_bash_at_dir(
        &format!(
            r#"
        git worktree add -q -b wt-inside "{wt}/wt-inside" A
        "#,
            wt = wt.display()
        ),
        env.projects_root(),
    );

    env.but("status")
        .current_dir(wt.join("wt-inside"))
        .assert()
        .success()
        .stderr_eq(snapbox::str![])
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊ ╭┄ wt:@ [uncommitted] {wt-inside} (no changes)
┊ ├┄ wt [wt-inside] [HEAD] (no commits)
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

    // -C must mark the linked checkout, even when the process runs in the main worktree.
    env.but("")
        .arg("-C")
        .arg(wt.join("wt-inside"))
        .arg("status")
        .with_color_for_svg()
        .assert()
        .success()
        .stdout_eq(snapbox::file![
            "snapshots/status/linked-worktree-head.stdout.term.svg"
        ]);
}

#[test]
fn status_renders_correctly_when_filename_reverse_hex_starts_with_old_uncommitted() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("zero-stacks");
    env.setup_metadata(&[]);

    env.file("file-1594", "content");

    env.but("status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted]
┊   zzs A file-1594
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but branch new` to create a new branch to work on

"#]]);
}

#[test]
fn status_renders_correctly_when_branch_name_is_precisely_old_uncommitted() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("zero-stacks");
    env.setup_metadata(&[]);

    env.but("branch new zz").assert().success();

    env.but("status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [zz] (no commits)
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);
}

#[test]
fn status_in_unborn_repo_json() {
    let env = Sandbox::open_with_default_settings("unborn");
    env.file("file", "...");

    env.but("status --json")
        .allow_json()
        .assert()
        .success()
        .stderr_eq(snapbox::str![])
        .stdout_eq(snapbox::str![[r#"
{
  "uncommittedChanges": [
    {
      "cliId": "qs",
      "filePath": "file",
      "changeType": "added"
    }
  ],
  "stacks": [],
  "mergeBase": null,
  "upstreamState": null
}

"#]]);
}

#[test]
fn status_in_unborn_repo() {
    let env = Sandbox::open_with_default_settings("unborn");

    env.file("file", "...");

    env.but("status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted]
┊   qs A file
┊
┴ no commits (main)

Hint: run `but commit` to create the initial commit

"#]]);

    env.but("diff")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
─────────────╮
 qs:1 A file │
─────────────╯

@@ -1,0 +1,1 @@
───────────────
  ┊ 1 │ +...
/ No newline at end of file

"#]]);

    env.but("diff qs")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
─────────────╮
 qs:1 A file │
─────────────╯

@@ -1,0 +1,1 @@
───────────────
  ┊ 1 │ +...
/ No newline at end of file

"#]]);
}

#[test]
fn single_branch_status_refuses_a_damaged_branch_of_the_stack_even_after_a_fetch() {
    let env = Sandbox::open_with_default_settings("single-branch-mode");
    env.but("branch new low").assert().success();
    env.file("low", "low\n");
    env.but("commit -m low").assert().success();
    env.but("branch new top --above low").assert().success();
    env.file("top", "top\n");
    env.but("commit -m top").assert().success();

    let low = env.invoke_git("rev-parse low");
    env.file(".git/refs/heads/low", "");
    // Git refuses to fetch with a damaged branch, and the order of the stack has to outlast that.
    env.but("fetch").assert().failure();
    env.but("status")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: The reference at "refs/heads/low" could not be decoded[..]

Caused by:
    Reference content could not be parsed[..]

"#]]);

    env.file(".git/refs/heads/low", format!("{low}\n"));
    env.but("status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ to [top] [HEAD]
┊●   xur top
┊│
┊├┄ lo [low]
┊●   mrr low
├╯
┊
┴ b1540e5 (common base, main, origin/main) 2000-01-02 M

Hint: run `but help` for all commands

"#]]);
}

#[test]
fn a_damaged_branch_only_blocks_changes_to_existing_commits() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("two-stacks");
    env.setup_metadata(&["A", "B"]);
    env.file(".git/refs/heads/damaged", "");
    env.but("status").assert().success();
    env.file("new", "new\n");
    env.but("commit -b A -m new").assert().success();

    let refs = env.invoke_git("show-ref --heads -- A B main");
    let refused = snapbox::str![[r#"
Error: Can't change existing commits while a branch can't be read, as it may contain them: The reference at "refs/heads/damaged" could not be decoded[..]

"#]];
    for command in ["reword 9477ae7 -m again", "discard B", "undo"] {
        (env.but(command).assert())
            .failure()
            .stderr_eq(refused.clone());
        assert_eq!(
            env.invoke_git("show-ref --heads -- A B main"),
            refs,
            "`{command}` leaves every branch where it was"
        );
    }

    // The same if the damaged branch is the only one on the commit to drop.
    env.invoke_git("switch --detach B");
    env.invoke_git("branch -D B");
    let tip = env.invoke_git("rev-parse --short HEAD");
    (env.but("discard").arg(&tip).assert())
        .failure()
        .stderr_eq(refused);
    assert_eq!(
        env.invoke_git("rev-parse --short HEAD"),
        tip,
        "the commit HEAD is on stays"
    );
}

/// The target moved past the workspace base, and two worktrees were made at its tip. The
/// first one holds that commit, but the target has it too, so the second rests on the target
/// and stands on its own instead of nesting inside the first.
#[test]
fn worktrees_on_the_target_tip_stand_on_their_own() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("two-stacks");
    env.setup_metadata(&["A", "B"]);

    // The first read archives every worktree already on disk, so the ones under test have to
    // be created after it.
    env.but("status").assert().success();

    let wt = env.app_data_dir().join("worktrees");
    but_testsupport::invoke_bash_at_dir(
        &format!(
            r#"
        git update-ref refs/remotes/origin/main "$(git commit-tree -p main -m upstream 'main^{{tree}}')"
        git worktree add -q -b wt-one "{wt}/wt-one" origin/main
        git worktree add -q -b wt-two "{wt}/wt-two" origin/main
        (cd "{wt}/wt-two" && git commit -q --allow-empty -m "two work")
        "#,
            wt = wt.display()
        ),
        env.projects_root(),
    );

    // The hint that `wt-one` is behind counts from its base, below the target commit it holds.
    env.but("status")
        .env("NO_BG_TASKS", "1")
        .assert()
        .success()
        .stderr_eq(snapbox::str![])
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
┊╭┄ wt:@ [uncommitted] {wt-one} (no changes)
┊├┄ wt [wt-one] (merged upstream)
┊●   xpk upstream (no changes)
├╯
┊
┊╭┄ tw:@ [uncommitted] {wt-two} (no changes)
┊├┄ tw [wt-two]
┊●   llv two work (no changes)
├╯ e30c3c6 (origin/main)
┊
┊● e30c3c6 (upstream: origin/main) 1 new commit
├╯ 0dc3733 (common base, main) 2000-01-02 add M

Hint: origin/main moved ahead; run `but pull` to update the workspace
Hint: wt-one is behind origin/main; run `but pull` to update it

"#]]);
}

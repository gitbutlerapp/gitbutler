use itertools::Itertools as _;

use crate::{command::undo::undo_commit::commit_empty_with_message, utils::Sandbox};

mod undo_commit;
mod undo_move;
mod undo_redo;
mod undo_squash;
mod undo_uncommit;

/// Run `mutate` -> `but undo`, asserting that undo restores the original status.
#[track_caller]
pub fn run_mutate_undo_roundtrip_test<F>(env: &Sandbox, mutate: F)
where
    F: FnOnce(&Sandbox),
{
    run_mutate_undo_roundtrip_test_with_options(env, Options::default(), mutate)
}

/// Check undo and optionally redo. With redo enabled, leaves the repository in the
/// post-mutation state; otherwise leaves it in the undone state.
#[track_caller]
pub fn run_mutate_undo_roundtrip_test_with_options<F>(env: &Sandbox, options: Options, mutate: F)
where
    F: FnOnce(&Sandbox),
{
    // Arrange
    let status_output_before = env
        .but("status")
        .args(["--verbose", "--files"])
        .output()
        .unwrap();

    {
        eprintln!("Status before mutation:");
        let output = String::from_utf8(status_output_before.stdout.clone()).unwrap();
        for line in output.lines() {
            eprintln!("    {line}");
        }
    }

    mutate(env);
    let status_output_after_mutate = env
        .but("status")
        .args(["--verbose", "--files"])
        .output()
        .unwrap();

    {
        eprintln!();
        eprintln!("Status after mutation:");
        let output = String::from_utf8(status_output_after_mutate.stdout.clone()).unwrap();
        for line in output.lines() {
            eprintln!("    {line}");
        }
    }

    if options.require_status_changing_after_mutation {
        assert_ne!(
            status_output_before,
            status_output_after_mutate,
            "mutate must visibly change state. \
            Got the following before and after running the command\n\n{}",
            String::from_utf8(status_output_before.stdout.clone())
                .unwrap()
                .lines()
                .map(|line| format!("    {line}"))
                .join("\n"),
        );
    }

    // Act
    env.but("undo")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
Undid [..] (2000-01-02 00:00:00): [..]

"#]]);

    // Assert
    env.but("status")
        .args(["--verbose", "--files"])
        .assert()
        .success()
        .stdout_eq(status_output_before.stdout)
        .stderr_eq(status_output_before.stderr);

    if !options.redo {
        return;
    }

    env.but("redo")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
Redid [..] (2000-01-02 00:00:00): [..]

"#]]);

    env.but("status")
        .args(["--verbose", "--files"])
        .assert()
        .success()
        .stdout_eq(status_output_after_mutate.stdout)
        .stderr_eq(status_output_after_mutate.stderr);
}

#[derive(Clone, Copy)]
pub struct Options {
    /// Require the mutation to visibly change the status output.
    pub require_status_changing_after_mutation: bool,
    /// Also check that redo restores the post-mutation status.
    pub redo: bool,
}

impl Default for Options {
    fn default() -> Options {
        Options {
            require_status_changing_after_mutation: true,
            redo: false,
        }
    }
}

#[test]
fn can_undo_discard() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);
    let path = "new-file.txt";
    env.file(path, "content");

    run_mutate_undo_roundtrip_test(&env, |env| {
        env.but("discard")
            .arg(path)
            .assert()
            .success()
            .stdout_eq("Discarded uncommitted changes from new-file.txt\n")
            .stderr_eq("");
    });
}

#[test]
fn can_undo_but_discard_file_modifications() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack-two-commits");
    env.setup_metadata(&["A"]);

    env.file("first", "This is new stuff");

    run_mutate_undo_roundtrip_test(&env, |env| {
        env.but("discard @").assert().success();
    });
}

#[test]
fn can_undo_but_discard_new_file() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack-two-commits");
    env.setup_metadata(&["A"]);

    env.file("totally_new_file", "This is new stuff");

    run_mutate_undo_roundtrip_test(&env, |env| {
        env.but("discard @").assert().success();
    });
}

#[test]
fn can_undo_but_discard_deletion() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack-two-commits");
    env.setup_metadata(&["A"]);

    let filepath = env.projects_root().join("first");
    std::fs::remove_file(&filepath).expect("must be able to delete file");

    run_mutate_undo_roundtrip_test(&env, |env| {
        env.but("discard @").assert().success();
    });
}

#[test]
fn can_undo_but_discard_rename() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack-two-commits");
    env.setup_metadata(&["A"]);

    let filepath = env.projects_root().join("first");
    let new_filepath = env.projects_root().join("first_renamed");
    std::fs::rename(&filepath, &new_filepath).expect("must be able to move file");

    run_mutate_undo_roundtrip_test(&env, |env| {
        env.but("discard @").assert().success();
    });
}

#[test]
fn can_undo_but_discard_commit() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack-two-commits");
    env.setup_metadata(&["A"]);

    let commit_id = env
        .open_repo()
        .rev_parse_single("HEAD^{/add second}")
        .unwrap()
        .detach();

    run_mutate_undo_roundtrip_test(&env, |env| {
        env.but(format!("discard {}", commit_id.to_hex()))
            .assert()
            .success();
    });
}

#[test]
fn can_undo_but_discard_commit_that_caused_conflict() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack-two-commits");
    env.setup_metadata(&["A"]);

    env.file("second", "update second");

    let commit_id = env
        .open_repo()
        .rev_parse_single("HEAD^{/add second}")
        .unwrap()
        .detach();

    run_mutate_undo_roundtrip_test(&env, |env| {
        env.but(format!("discard {}", commit_id.to_hex()))
            .assert()
            .success();
    });
}

#[test]
fn can_undo_unapply() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);

    run_mutate_undo_roundtrip_test(&env, |env| {
        env.but("unapply A")
            .assert()
            .success()
            .stdout_eq(snapbox::str![[r#"
Unapplied stack with 'A' from workspace

"#]])
            .stderr_eq("");
    });
}

#[test]
fn can_undo_clean_apply() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);
    env.but("unapply A").assert().success();

    run_mutate_undo_roundtrip_test(&env, |env| {
        env.but("apply A")
            .assert()
            .success()
            .stdout_eq("Applied branch 'A' to workspace\n")
            .stderr_eq("");
    });
}

// Restoring a snapshot must revert the worktree even when a later operation moved the workspace
// commit: commit a new file, restore an earlier snapshot, and the file must be gone again.
#[test]
fn can_restore_snapshot_after_commit() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);

    let status_before = env
        .but("status")
        .args(["--verbose", "--files"])
        .output()
        .unwrap();

    // `but oplog snapshot` prints a `  Snapshot ID: <hex>` line we restore from.
    let snapshot = env
        .but("oplog snapshot -m baseline")
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let snapshot_output = String::from_utf8_lossy(&snapshot);
    let snapshot_id = snapshot_output
        .split("Snapshot ID:")
        .nth(1)
        .and_then(|rest| rest.split_whitespace().next())
        .expect("snapshot output contains a `Snapshot ID:` line");
    assert!(
        !snapshot_id.is_empty() && snapshot_id.chars().all(|c| c.is_ascii_hexdigit()),
        "parsed snapshot id should be a bare hex string, got {snapshot_id:?}"
    );

    env.file("brand-new-file.txt", "content");
    env.but("commit -b A -m 'add brand new file'")
        .assert()
        .success();

    // The commit must actually change workspace state, otherwise the round-trip below would match
    // `status_before` without the restore having reverted anything.
    let status_after_commit = env
        .but("status")
        .args(["--verbose", "--files"])
        .output()
        .unwrap();
    assert_ne!(status_before.stdout, status_after_commit.stdout);

    env.but(format!("oplog restore {snapshot_id}"))
        .assert()
        .success();

    env.but("status")
        .args(["--verbose", "--files"])
        .assert()
        .success()
        .stdout_eq(status_before.stdout)
        .stderr_eq(status_before.stderr);
}

#[test]
fn can_undo_rewording_commit() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack-two-commits");
    env.setup_metadata(&["A"]);

    run_mutate_undo_roundtrip_test(&env, |env| {
        env.but("reword")
            .args(["9ac4652", "-m", "reworded"])
            .assert()
            .success()
            .stdout_eq("Updated commit message for [..]\n")
            .stderr_eq("");
    });
}

#[test]
fn undo_reword_restores_a_branch_created_with_git() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack-two-commits");
    env.setup_metadata(&["A"]);
    env.invoke_git("branch lower A~1");
    let before = env.invoke_git("rev-parse A lower");
    let lower = env.invoke_git("rev-parse lower");
    env.but(format!("reword {lower} -m rewritten"))
        .assert()
        .success();
    let rewritten = env.invoke_git("rev-parse A lower");
    assert_ne!(
        env.invoke_git("rev-parse lower"),
        lower,
        "the edit moved lower"
    );
    env.but("undo").assert().success();
    assert_eq!(
        env.invoke_git("rev-parse A lower"),
        before,
        "undo restores both branches"
    );
    env.but("redo").assert().success();
    assert_eq!(
        env.invoke_git("rev-parse A lower"),
        rewritten,
        "redo restores both rewritten tips"
    );
}

#[test]
fn undo_reword_leaves_a_diverged_branch_in_another_worktree_alone() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack-two-commits");
    env.invoke_git("branch lower A~1");
    env.setup_single_stack_metadata_at_target(&["A", "lower"], "origin/main");
    let diverged = env.invoke_git("commit-tree lower^{tree} -p lower -m diverged");
    env.invoke_git(&format!("branch -f lower {diverged}"));
    let tip = env.invoke_git("rev-parse A");
    env.but(format!("reword {tip} -m rewritten"))
        .assert()
        .success();
    let path = env.app_data_dir().join("linked");
    env.invoke_git(&format!("worktree add '{}' lower", path.display()));
    env.invoke_git(&format!(
        "-C '{}' commit --allow-empty -m independent",
        path.display()
    ));
    let independent = env.invoke_git("rev-parse lower");
    env.but("undo").assert().success();
    assert_eq!(
        env.invoke_git("rev-parse A"),
        tip,
        "undo restores the edited branch"
    );
    assert_eq!(
        env.invoke_git("rev-parse lower"),
        independent,
        "a stale stack entry cannot rewind an unrelated worktree"
    );
}

#[test]
fn undo_reword_distinguishes_a_local_branch_from_an_annotated_tag() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack-two-commits");
    env.invoke_git("branch refs/tags/release A~1");
    env.invoke_git("tag -a release -m annotated origin/main");
    env.setup_single_stack_metadata_at_target(&["A", "refs/tags/release"], "origin/main");
    let refs = "rev-parse A refs/heads/refs/tags/release refs/tags/release";
    let before = env.invoke_git(refs);
    let lower = env.invoke_git("rev-parse A~1");
    env.but(format!("reword {lower} -m rewritten"))
        .assert()
        .success();
    env.but("undo").assert().success();
    assert_eq!(
        env.invoke_git(refs),
        before,
        "undo restores local branches without peeling or moving the tag"
    );
}

#[test]
fn can_undo_rewording_branch() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack-two-commits");
    env.setup_metadata(&["A"]);

    run_mutate_undo_roundtrip_test(&env, |env| {
        env.but("reword")
            .args(["A", "-m", "reworded-branch"])
            .assert()
            .success()
            .stdout_eq("Renamed branch 'A' to 'reworded-branch'\n")
            .stderr_eq("");
    });
}

#[test]
fn can_undo_but_branch_new_at_base() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack-two-commits");
    env.setup_metadata(&["A"]);

    run_mutate_undo_roundtrip_test(&env, |env| {
        env.but("branch").args(["new", "foo"]).assert().success();
    });
}

#[test]
fn can_undo_but_branch_in_stack() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack-two-commits");
    env.setup_metadata(&["A"]);

    env.but("branch").args(["new", "foo"]).assert().success();

    run_mutate_undo_roundtrip_test(&env, |env| {
        env.but("branch")
            .args(["new", "bar", "-A", "foo"])
            .assert()
            .success();
    });
}

#[test]
fn can_undo_and_redo_single_branch_order_updates() {
    let env = Sandbox::open_with_default_settings("single-branch-mode");
    env.but("branch new middle").assert().success();
    env.but("branch new bottom --below middle")
        .assert()
        .success();
    let before = env.but("status").output().unwrap();

    env.but("branch new top --above middle").assert().success();
    let after = env.but("status").output().unwrap();

    env.but("undo")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
Undid [..] (2000-01-02 00:00:00): [..]

"#]]);
    env.but("status")
        .assert()
        .success()
        .stdout_eq(before.stdout)
        .stderr_eq(before.stderr);

    env.but("redo")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
Redid [..] (2000-01-02 00:00:00): [..]

"#]]);
    env.but("status")
        .assert()
        .success()
        .stdout_eq(after.stdout)
        .stderr_eq(after.stderr);
}

#[test]
fn undoing_but_branch_new_in_single_branch_mode_deletes_the_branch() {
    let env = Sandbox::open_with_default_settings("single-branch-mode");
    let listed = |name: &str| env.invoke_git(&format!("branch --list {name}"));

    // With the target checked out, it starts at the target and is checked out.
    env.but("branch new first").assert().success();
    env.but("undo").assert().success();
    assert_eq!(listed("first"), "", "undo deletes the branch it made");
    assert_eq!(env.invoke_git("symbolic-ref --short HEAD"), "main");

    // Beside another branch checked out on its own, the workspace is set up for both.
    env.but("branch new first").assert().success();
    env.but("branch new second").assert().success();
    env.but("undo").assert().success();
    assert_eq!(listed("second"), "", "undo deletes the branch it made");
    assert_ne!(listed("first"), "", "and leaves the one before it");
    assert_eq!(env.invoke_git("symbolic-ref --short HEAD"), "first");
}

#[test]
fn can_undo_and_redo_commit_with_ordinary_branch_checked_out() {
    let env = Sandbox::open_with_default_settings("single-branch-mode");
    env.but("branch new my-branch").assert().success();

    env.but("commit -m 'make a commit' -b my-branch")
        .assert()
        .success();
    let committed = snapbox::str![[r#"
* afb88e5 (HEAD -> my-branch) make a commit
* b1540e5 (origin/main, origin/HEAD, main, gitbutler/target) M
* e31e6ca add init

"#]];
    // The commit lands on the checked-out branch; no workspace branch is involved.
    snapbox::assert_data_eq!(env.git_log(), committed.clone());

    env.but("undo").assert().success();
    // Undo drops the commit while HEAD stays on the branch instead of moving to a workspace.
    snapbox::assert_data_eq!(
        env.git_log(),
        snapbox::str![[r#"
* b1540e5 (HEAD -> my-branch, origin/main, origin/HEAD, main, gitbutler/target) M
* e31e6ca add init

"#]]
    );

    env.but("redo").assert().success();
    // Redo restores the commit, again with HEAD on the branch.
    snapbox::assert_data_eq!(env.git_log(), committed);
}

#[test]
fn can_undo_but_branch_delete() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack-two-commits");
    env.setup_metadata(&["A"]);

    env.but("branch").args(["new", "foo"]).assert().success();

    run_mutate_undo_roundtrip_test(&env, |env| {
        env.but("branch").args(["delete", "foo"]).assert().success();
    });
}

#[test]
fn can_undo_but_branch_delete_in_stack() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack-two-commits");
    env.setup_metadata(&["A"]);

    env.but("branch").args(["new", "foo"]).assert().success();
    env.but("branch")
        .args(["new", "bar", "-A", "foo"])
        .assert()
        .success();

    run_mutate_undo_roundtrip_test(&env, |env| {
        env.but("branch").args(["delete", "bar"]).assert().success();
    });
}

#[test]
fn can_undo_but_absorb() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack-two-commits");
    env.setup_metadata(&["A"]);

    env.file("first", "This is new stuff");

    run_mutate_undo_roundtrip_test(&env, |env| {
        env.but("absorb").assert().success();
    });
}

#[test]
fn can_undo_but_squash_with_two_commits() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack-two-commits");
    env.setup_metadata(&["A"]);

    let commit_one = commit_empty_with_message(&env, "one");
    let commit_two = commit_empty_with_message(&env, "two");

    run_mutate_undo_roundtrip_test(&env, |env| {
        env.but(format!("squash {commit_one} -t {commit_two} -u"))
            .assert()
            .success();
    });

    // ensure we only create one oplog entry
    env.but("oplog")
        .args(["list"])
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
Operations History
──────────────────────────────────────────────────
287ea8e 2000-01-02 00:00:00 [UNDO] Restored from snapshot: Squashed commit (8193480)
8193480 2000-01-02 00:00:00 [SQUASH] Squashed commit
8b8e806 2000-01-02 00:00:00 [COMMIT] Created commit
bb796cc 2000-01-02 00:00:00 [COMMIT] Created commit

"#]]);
}

#[test]
fn can_undo_but_squash_with_three_commits() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack-two-commits");
    env.setup_metadata(&["A"]);

    let commit_one = commit_empty_with_message(&env, "one");
    let commit_two = commit_empty_with_message(&env, "two");
    let commit_three = commit_empty_with_message(&env, "three");

    run_mutate_undo_roundtrip_test(&env, |env| {
        env.but(format!(
            "squash {commit_one} {commit_two} -t {commit_three} -u"
        ))
        .assert()
        .success();
    });

    // ensure we only create one oplog entry
    env.but("oplog")
        .args(["list"])
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
Operations History
──────────────────────────────────────────────────
8b8700d 2000-01-02 00:00:00 [UNDO] Restored from snapshot: Squashed commit (abb1372)
abb1372 2000-01-02 00:00:00 [SQUASH] Squashed commit
36d1dd1 2000-01-02 00:00:00 [COMMIT] Created commit
8b8e806 2000-01-02 00:00:00 [COMMIT] Created commit
bb796cc 2000-01-02 00:00:00 [COMMIT] Created commit

"#]]);
}

#[test]
fn can_undo_but_squash_with_two_commits_with_message() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack-two-commits");
    env.setup_metadata(&["A"]);

    let commit_one = commit_empty_with_message(&env, "one");
    let commit_two = commit_empty_with_message(&env, "two");

    run_mutate_undo_roundtrip_test(&env, |env| {
        env.but(format!(
            "squash {commit_one} -t {commit_two} -m 'squashed message'"
        ))
        .assert()
        .success();
    });

    // ensure we only create one oplog entry
    env.but("oplog")
        .args(["list"])
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
Operations History
──────────────────────────────────────────────────
0356c35 2000-01-02 00:00:00 [UNDO] Restored from snapshot: Squashed commit (8193480)
8193480 2000-01-02 00:00:00 [SQUASH] Squashed commit
8b8e806 2000-01-02 00:00:00 [COMMIT] Created commit
bb796cc 2000-01-02 00:00:00 [COMMIT] Created commit

"#]]);
}

#[test]
fn can_undo_but_squash_with_branch() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack-two-commits");
    env.setup_metadata(&["A"]);

    commit_empty_with_message(&env, "one");
    commit_empty_with_message(&env, "two");

    run_mutate_undo_roundtrip_test(&env, |env| {
        env.but("squash A -u").assert().success();
    });

    // ensure we only create one oplog entry
    env.but("oplog")
        .args(["list"])
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
Operations History
──────────────────────────────────────────────────
b27fb48 2000-01-02 00:00:00 [UNDO] Restored from snapshot: Squashed commit (8193480)
8193480 2000-01-02 00:00:00 [SQUASH] Squashed commit
8b8e806 2000-01-02 00:00:00 [COMMIT] Created commit
bb796cc 2000-01-02 00:00:00 [COMMIT] Created commit

"#]]);
}

#[test]
fn can_undo_but_squash_with_branch_and_drop_message() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack-two-commits");
    env.setup_metadata(&["A"]);

    commit_empty_with_message(&env, "one");
    commit_empty_with_message(&env, "two");

    run_mutate_undo_roundtrip_test(&env, |env| {
        env.but("squash A --no-message").assert().success();
    });

    // ensure we only create one oplog entry
    env.but("oplog")
        .args(["list"])
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
Operations History
──────────────────────────────────────────────────
1f2b818 2000-01-02 00:00:00 [UNDO] Restored from snapshot: Squashed commit (8193480)
8193480 2000-01-02 00:00:00 [SQUASH] Squashed commit
8b8e806 2000-01-02 00:00:00 [COMMIT] Created commit
bb796cc 2000-01-02 00:00:00 [COMMIT] Created commit

"#]]);
}

#[test]
fn can_undo_but_clean() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack-two-commits");
    env.setup_metadata(&["A"]);

    env.but("branch new empty-branch").assert().success();

    run_mutate_undo_roundtrip_test(&env, |env| {
        env.but("clean").assert().success();
    });
}

#[test]
fn can_undo_but_switch_branch() {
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

    run_mutate_undo_roundtrip_test(&env, |env| {
        env.but("switch A").assert().success();
    });

    run_mutate_undo_roundtrip_test(&env, |env| {
        env.but("switch B").assert().success();
    });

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

    env.but("switch A").assert().success();

    run_mutate_undo_roundtrip_test(&env, |env| {
        env.but("switch B").assert().success();
    });

    env.but("switch B").assert().success();

    run_mutate_undo_roundtrip_test(&env, |env| {
        env.but("switch A").assert().success();
    });
}

#[test]
fn can_undo_but_switch_workspace_with_workspace_already_existing() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("zero-stacks");
    env.setup_metadata(&[]);

    env.but("commit -b A -m 'add A'").assert().success();
    env.but("commit -b B -m 'add B'").assert().success();
    env.but("commit -b C -m 'add C'").assert().success();

    env.but("status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [C]
┊●   t#0 add C (no changes)
├╯
┊
┊╭┄ h0 [B]
┊●   t#1 add B (no changes)
├╯
┊
┊╭┄ i0 [A]
┊●   t#2 add A (no changes)
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);

    env.but("switch A").assert().success();

    env.but("status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [A] [HEAD]
┊●   tqv add A (no changes)
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);

    run_mutate_undo_roundtrip_test(&env, |env| {
        env.but("switch --workspace").assert().success();

        env.but("status")
            .assert()
            .success()
            .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [C]
┊●   t#0 add C (no changes)
├╯
┊
┊╭┄ h0 [B]
┊●   t#1 add B (no changes)
├╯
┊
┊╭┄ i0 [A]
┊●   t#2 add A (no changes)
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);
    });
}

#[test]
fn can_undo_but_switch_workspace_with_workspace_not_already_existing() {
    let env = Sandbox::open_with_default_settings("single-branch-mode");

    env.but("branch new my-branch").assert().success();

    env.but("commit -m 'make a commit' -b my-branch")
        .assert()
        .success();

    env.but("status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ my [my-branch] [HEAD]
┊●   lsm make a commit (no changes)
├╯
┊
┴ b1540e5 (common base, main, origin/main) 2000-01-02 M

Hint: run `but help` for all commands

"#]]);

    snapbox::assert_data_eq!(
        env.git_log(),
        snapbox::str![[r#"
* afb88e5 (HEAD -> my-branch) make a commit
* b1540e5 (origin/main, origin/HEAD, main, gitbutler/target) M
* e31e6ca add init

"#]]
    );

    run_mutate_undo_roundtrip_test_with_options(
        &env,
        Options {
            require_status_changing_after_mutation: false,
            ..Default::default()
        },
        |env| {
            env.but("switch --workspace").assert().success();

            snapbox::assert_data_eq!(
                env.git_log(),
                snapbox::str![[r#"
* 47cd27c (HEAD -> gitbutler/workspace) GitButler Workspace Commit
* afb88e5 (my-branch) make a commit
* b1540e5 (origin/main, origin/HEAD, main, gitbutler/target) M
* e31e6ca add init

"#]]
            );
        },
    );

    snapbox::assert_data_eq!(
        env.git_log(),
        snapbox::str![[r#"
* afb88e5 (HEAD -> my-branch) make a commit
* b1540e5 (origin/main, origin/HEAD, main, gitbutler/target) M
* e31e6ca add init

"#]]
    );
}

#[test]
fn can_undo_single_branch_mode_but_branch_new_switch_from_workspace() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);

    run_mutate_undo_roundtrip_test(&env, |env| {
        env.but("branch new --switch").assert().success();
    });
}

#[test]
fn can_undo_single_branch_mode_but_branch_new_without_workspace_on_target() {
    let env = Sandbox::open_with_default_settings("single-branch-mode");

    run_mutate_undo_roundtrip_test(&env, |env| {
        env.but("branch new").assert().success();
    });
}

#[test]
fn can_undo_single_branch_mode_but_branch_new_creating_workspace() {
    let env = Sandbox::open_with_default_settings("single-branch-mode");

    env.but("branch new one").assert().success();

    run_mutate_undo_roundtrip_test(&env, |env| {
        env.but("branch new two").assert().success();
    });

    snapbox::assert_data_eq!(
        env.git_log(),
        snapbox::str![[r#"
* b1540e5 (HEAD -> one, origin/main, origin/HEAD, main, gitbutler/target) M
* e31e6ca add init

"#]]
    );
}

#[test]
fn can_undo_single_branch_mode_but_branch_new_switching_to_existing_workspace() {
    let env = Sandbox::open_with_default_settings("single-branch-mode");

    env.but("branch new one").assert().success();
    env.but("branch new two").assert().success();
    env.but("switch two").assert().success();

    run_mutate_undo_roundtrip_test(&env, |env| {
        env.but("branch new three").assert().success();
    });

    snapbox::assert_data_eq!(
        env.git_log(),
        snapbox::str![[r#"
* db30b92 (gitbutler/workspace) GitButler Workspace Commit
|/
* b1540e5 (HEAD -> two, origin/main, origin/HEAD, one, main, gitbutler/target) M
* e31e6ca add init

"#]]
    );
}

#[test]
fn can_undo_single_branch_mode_but_branch_new_switching_to_single_branch_from_workspace() {
    let env = Sandbox::open_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);

    run_mutate_undo_roundtrip_test(&env, |env| {
        env.but("branch new --switch").assert().success();
    });

    snapbox::assert_data_eq!(
        env.git_log(),
        snapbox::str![[r#"
* edd3eb7 (HEAD -> gitbutler/workspace) GitButler Workspace Commit
* 9477ae7 (A) add A
* 0dc3733 (origin/main, origin/HEAD, main, gitbutler/target) add M

"#]]
    );
}

#[test]
fn can_undo_single_branch_mode_but_branch_new_switching_to_single_branch_from_branch() {
    let env = Sandbox::open_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);

    env.but("switch A").assert().success();

    run_mutate_undo_roundtrip_test(&env, |env| {
        env.but("branch new --switch").assert().success();
    });

    snapbox::assert_data_eq!(
        env.git_log(),
        snapbox::str![[r#"
* edd3eb7 (gitbutler/workspace) GitButler Workspace Commit
* 9477ae7 (HEAD -> A) add A
* 0dc3733 (origin/main, origin/HEAD, main, gitbutler/target) add M

"#]]
    );
}

#[test]
fn can_undo_single_branch_mode_but_branch_new_above() {
    let env = Sandbox::open_with_default_settings("single-branch-mode");

    env.but("branch new middle").assert().success();

    run_mutate_undo_roundtrip_test(&env, |env| {
        env.but("branch new top --above middle").assert().success();
    });
}

#[test]
fn can_undo_single_branch_mode_but_branch_new_below() {
    let env = Sandbox::open_with_default_settings("single-branch-mode");

    env.but("branch new middle").assert().success();

    run_mutate_undo_roundtrip_test(&env, |env| {
        env.but("branch new bottom --below middle")
            .assert()
            .success();
    });
}

#[test]
fn can_undo_switch_workspace_applying_multiple_branches() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("zero-stacks");
    env.setup_metadata(&[]);

    // Distinct messages keep the three commits, and thus the branches, apart.
    env.but("commit -b one -m one").assert().success();
    env.but("commit -b two -m two").assert().success();
    env.but("commit -b three -m three").assert().success();

    env.but("switch one").assert().success();

    run_mutate_undo_roundtrip_test(&env, |env| {
        env.but("switch --workspace").assert().success();
    });
}

#[test]
fn switching_to_workspace_from_workspace_doesnt_create_snapshot() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("zero-stacks");
    env.setup_metadata(&[]);

    env.but("oplog list")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
No operations found in history.

"#]]);

    env.but("switch --workspace").assert().success();

    env.but("oplog list")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
No operations found in history.

"#]]);
}

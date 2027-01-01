use snapbox::IntoData;

use crate::{
    command::undo::{Options, run_mutate_undo_roundtrip_test_with_options},
    utils::Sandbox,
};

#[test]
fn status_with_main_and_origin_main_in_sync() {
    // Corresponds to but-graph's workspace::target_commit::main_and_origin_main_in_sync.
    let env = Sandbox::open_with_default_settings("single-branch-in-sync");

    // The local branch and its upstream point to the same commit, without a workspace.
    snapbox::assert_data_eq!(
        env.git_log(),
        snapbox::str![[r#"
* 85efbe4 (HEAD -> main, origin/main) M

"#]]
    );

    // since we're checked out to main and it is in sync with origin/main
    // we show an empty workspace
    env.but("status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┴ 85efbe4 (common base, main, origin/main, HEAD) 2000-01-02 M

Hint: run `but branch new` to create a new branch to work on

"#]]);
}

#[test]
fn status_with_empty_feature_branch_at_target() {
    // Corresponds to but-graph's workspace::target_commit::empty_feature_branch_at_target_remains_visible.
    let env = Sandbox::open_with_default_settings("single-branch-in-sync");
    env.invoke_git("checkout -b feature");

    // The new feature branch points to the same commit as main and origin/main,
    // without GitButler setup or explicit target configuration.
    snapbox::assert_data_eq!(
        env.git_log(),
        snapbox::str![[r#"
* 85efbe4 (HEAD -> feature, origin/main, main) M

"#]]
    );

    // Unlike main, an empty feature branch should remain visible as a place to commit work.
    env.but("status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ at [feature] [HEAD] (no commits)
├╯
┊
┴ 85efbe4 (common base, main, origin/main) 2000-01-02 M

Hint: run `but help` for all commands

"#]]);
}

#[test]
fn status_with_pushed_feature_commits_above_main() {
    let env = Sandbox::open_with_default_settings("single-branch-pushed-feature");

    // Unlike main, a feature branch's pushed commits are still work above the integration target.
    snapbox::assert_data_eq!(
        env.git_log(),
        snapbox::str![[r#"
* 2da2cac (HEAD -> feature, origin/feature) feature
* 85efbe4 (origin/main, main) M

"#]]
    );
    env.but("status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ at [feature] [HEAD]
┊●   xto feature (no changes)
├╯
┊
┴ 85efbe4 (common base, main, origin/main) 2000-01-02 M

Hint: run `but help` for all commands

"#]]);
}

#[test]
fn status_with_stacked_rebased_remotes() {
    // Corresponds to but-graph's init::stacked_rebased_remotes, with origin/main as integration target.
    let env = Sandbox::open_with_default_settings("single-branch-stacked-rebased-remotes");

    // Both local branches retain work; their diverged remotes are not incoming changes to main.
    snapbox::assert_data_eq!(
        env.git_log(),
        snapbox::str![[r#"
* 2779236 (origin/B) B
* 2928071 (origin/A) A
| * d69fe94 (HEAD -> B) B
| * 09d8e52 (A) A
|/  
* 85efbe4 (origin/main, main) M

"#]]
        .raw()
    );
    env.but("status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [B] [HEAD]
┊┊
┊╭┄┄ (upstream: on origin/B)
┊●   2779236 B (no changes)
┊-
┊●   ksy B (no changes)
┊│
┊├┄ h0 [A]
┊┊
┊╭┄┄ (upstream: on origin/A)
┊●   2928071 A (no changes)
┊-
┊●   zmq A (no changes)
├╯
┊
┴ 85efbe4 (common base, main, origin/main) 2000-01-02 M

Hint: run `but help` for all commands

"#]]);
}

#[test]
fn status_with_feature_at_target_tip_and_main_behind() {
    // Corresponds to but-graph's init::ad_hoc_branch_at_target_tip.
    let env = Sandbox::open_with_default_settings("single-branch-feature-at-target-tip");

    // Feature and origin/main share a tip, but the local integration branch is still behind.
    snapbox::assert_data_eq!(
        env.git_log(),
        snapbox::str![[r#"
* 2da2cac (HEAD -> feature, origin/main) feature
* 85efbe4 (main) M

"#]]
    );
    env.but("status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ at [feature] [HEAD] (no commits)
├╯
┊
┴ 2da2cac (common base, origin/main) 2000-01-02 feature

Hint: run `but help` for all commands

"#]]);
}

#[test]
fn status_with_main_ahead_of_origin_main() {
    // Complements but-graph's init::main_advanced_remote_advanced with only local advancement.
    let env = Sandbox::open_with_default_settings("single-branch-ahead");

    // Only main has a commit beyond the shared base.
    snapbox::assert_data_eq!(
        env.git_log(),
        snapbox::str![[r#"
* 6476471 (HEAD -> main) local
* 85efbe4 (origin/main) M

"#]]
    );

    env.but("status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ ma [main] [HEAD]
┊●   syn local (no changes)
├╯
┊
┴ 85efbe4 (common base, origin/main) 2000-01-02 M

Hint: run `but help` for all commands

"#]]);
}

#[test]
fn status_with_main_behind_origin_main() {
    // Corresponds to but-graph's init::only_remote_advanced (and its special-branch-name variant).
    let env = Sandbox::open_with_default_settings("single-branch-behind");

    // Only origin/main has a commit beyond the shared base; main remains checked out.
    snapbox::assert_data_eq!(
        env.git_log(),
        snapbox::str![[r#"
* 31dec87 (origin/main) remote
* 85efbe4 (HEAD -> main) M

"#]]
    );

    env.but("status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊● 31dec87 (upstream: origin/main) 1 new commit
├╯ 85efbe4 (common base, main, HEAD) 2000-01-02 M

Hint: origin/main moved ahead; run `but pull` to update the workspace
Hint: run `but branch new` to create a new branch to work on

"#]]);
}

#[test]
fn status_with_both_diverged() {
    // Corresponds to but-graph's init::main_advanced_remote_advanced.
    let env = Sandbox::open_with_default_settings("single-branch-diverged");

    // Each branch has a distinct commit beyond the shared base, without a workspace.
    snapbox::assert_data_eq!(
        env.git_log(),
        snapbox::str![[r#"
* 6476471 (HEAD -> main) local
| * 31dec87 (origin/main) remote
|/  
* 85efbe4 M

"#]]
    );

    env.but("status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ ma [main] [HEAD]
┊●   syn local (no changes)
├╯
┊
┊● 31dec87 (upstream: origin/main) 1 new commit
├╯ 85efbe4 (common base) 2000-01-02 M

Hint: origin/main moved ahead; run `but pull` to update the workspace

"#]]);
}

#[test]
fn creating_branch_preserves_main_with_local_commits() {
    let env = Sandbox::open_with_default_settings("single-branch-ahead");

    env.but("commit -b new-branch -m 'new commit'")
        .assert()
        .success();
    env.but("switch main").assert().success();

    // Unlike an integration branch at the base, main's local work remains visible.
    env.but("status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ ma [main] [HEAD]
┊●   syn local (no changes)
├╯
┊
┴ 85efbe4 (common base, origin/main) 2000-01-02 M

Hint: run `but help` for all commands

"#]]);
}

#[test]
fn creating_new_independent_empty_branch_at_main() {
    let env = Sandbox::open_with_default_settings("single-branch-in-sync");

    env.but("branch new new-branch").assert().success();
    env.but("switch main").assert().success();

    // Creating an independent branch must not retain main as a stack member.
    env.but("status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┴ 85efbe4 (common base, main, origin/main, HEAD) 2000-01-02 M

Hint: run `but branch new` to create a new branch to work on

"#]]);
}

#[test]
fn committing_to_new_independent_branch_at_main() {
    let env = Sandbox::open_with_default_settings("single-branch-in-sync");

    env.but("commit -b new-branch -m 'new commit'")
        .assert()
        .success();

    // we should see the branch we just made
    env.but("status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ ne [new-branch] [HEAD]
┊●   mvk new commit (no changes)
├╯
┊
┴ 85efbe4 (common base, main, origin/main) 2000-01-02 M

Hint: run `but help` for all commands

"#]]);

    // switching back to main should show an empty workspace
    env.but("switch main").assert().success();

    env.but("status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┴ 85efbe4 (common base, main, origin/main, HEAD) 2000-01-02 M

Hint: run `but branch new` to create a new branch to work on

"#]]);

    // switching back to the feature branch shows it in the workspace
    env.but("switch new-branch").assert().success();

    env.but("status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ ne [new-branch] [HEAD]
┊●   mvk new commit (no changes)
├╯
┊
┴ 85efbe4 (common base, main, origin/main) 2000-01-02 M

Hint: run `but help` for all commands

"#]]);

    // committing and switching to a new branch also shows just that new branch
    env.but("commit --switch -b another-new-branch -m 'another new commit'")
        .assert()
        .success();

    env.but("status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ an [another-new-branch] [HEAD]
┊●   mvk another new commit (no changes)
├╯
┊
┴ 85efbe4 (common base, main, origin/main) 2000-01-02 M

Hint: run `but help` for all commands

"#]]);

    snapbox::assert_data_eq!(
        env.git_log(),
        snapbox::str![[r#"
* 9dd08f8 (HEAD -> another-new-branch) another new commit
| * f95a0b8 (new-branch) new commit
|/  
* 85efbe4 (origin/main, main, gitbutler/target) M

"#]]
        .raw()
    );
}

#[test]
fn top_branch_in_stack_deleted_externally() {
    let env = Sandbox::open_with_default_settings("single-branch-in-sync");

    env.but("commit -b A --no-message").assert().success();
    env.but("commit -b B --above A --no-message")
        .assert()
        .success();

    env.but("status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [B] [HEAD]
┊●   rpt (no commit message) (no changes)
┊│
┊├┄ h0 [A]
┊●   mvk (no commit message) (no changes)
├╯
┊
┴ 85efbe4 (common base, main, origin/main) 2000-01-02 M

Hint: run `but help` for all commands

"#]]);

    env.but("switch main").assert().success();
    env.invoke_git("branch -D B");

    env.but("switch B")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: Could not find branch: 'B'

Hint: Run `but branch list` to see the branches, or `but pull --check` first to fetch new ones from the remote

"#]]);

    env.but("switch A").assert().success();

    env.but("status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [A] [HEAD]
┊●   mvk (no commit message) (no changes)
├╯
┊
┴ 85efbe4 (common base, main, origin/main) 2000-01-02 M

Hint: run `but help` for all commands

"#]]);

    env.but("switch main").assert().success();

    env.but("switch --workspace").assert().success();

    env.but("status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┴ 85efbe4 (common base, main, origin/main) 2000-01-02 M

Hint: run `but branch new` to create a new branch to work on

"#]]);
}

#[test]
fn top_branch_in_stack_deleted_externally_after_having_been_in_workspace() {
    let env = Sandbox::open_with_default_settings("single-branch-in-sync");

    env.but("commit -b A --no-message").assert().success();
    env.but("commit -b B --above A --no-message")
        .assert()
        .success();

    env.but("status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [B] [HEAD]
┊●   rpt (no commit message) (no changes)
┊│
┊├┄ h0 [A]
┊●   mvk (no commit message) (no changes)
├╯
┊
┴ 85efbe4 (common base, main, origin/main) 2000-01-02 M

Hint: run `but help` for all commands

"#]]);

    env.but("switch --workspace").assert().success();
    env.but("switch main").assert().success();
    env.invoke_git("branch -D B");

    env.but("switch --workspace").assert().success();

    env.but("status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [A]
┊●   mvk (no commit message) (no changes)
├╯
┊
┴ 85efbe4 (common base, main, origin/main) 2000-01-02 M

Hint: run `but help` for all commands

"#]]);
}

#[test]
fn non_top_branch_in_stack_deleted_externally_after_having_been_in_workspace() {
    let env = Sandbox::open_with_default_settings("single-branch-in-sync");

    env.but("commit -b A --no-message").assert().success();
    env.but("commit -b B --above A --no-message")
        .assert()
        .success();

    env.but("status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [B] [HEAD]
┊●   rpt (no commit message) (no changes)
┊│
┊├┄ h0 [A]
┊●   mvk (no commit message) (no changes)
├╯
┊
┴ 85efbe4 (common base, main, origin/main) 2000-01-02 M

Hint: run `but help` for all commands

"#]]);

    env.but("switch --workspace").assert().success();
    env.but("switch main").assert().success();
    env.invoke_git("branch -D A");

    env.but("switch --workspace").assert().success();

    env.but("status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [B]
┊●   rpt (no commit message) (no changes)
┊●   mvk (no commit message) (no changes)
├╯
┊
┴ 85efbe4 (common base, main, origin/main) 2000-01-02 M

Hint: run `but help` for all commands

"#]]);
}

#[test]
fn all_empty_branches_middle_branch_in_stack_deleted_externally() {
    let env = Sandbox::open_with_default_settings("single-branch-in-sync");

    env.but("branch new A").assert().success();
    env.but("branch new B --above A").assert().success();
    env.but("branch new C --above B").assert().success();

    env.but("status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [C] [HEAD] (no commits)
┊│
┊├┄ h0 [B] (no commits)
┊│
┊├┄ i0 [A] (no commits)
├╯
┊
┴ 85efbe4 (common base, main, origin/main) 2000-01-02 M

Hint: run `but help` for all commands

"#]]);

    env.but("switch --workspace").assert().success();
    env.but("switch main").assert().success();
    env.invoke_git("branch -D B");

    env.but("switch --workspace").assert().success();
    env.but("status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [C] (no commits)
┊│
┊├┄ h0 [A] (no commits)
├╯
┊
┴ 85efbe4 (common base, main, origin/main) 2000-01-02 M

Hint: run `but help` for all commands

"#]]);

    env.but("switch A").assert().success();
    env.but("status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [A] [HEAD] (no commits)
├╯
┊
┴ 85efbe4 (common base, main, origin/main) 2000-01-02 M

Hint: run `but help` for all commands

"#]]);

    env.but("switch C").assert().success();
    env.but("status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [C] [HEAD] (no commits)
┊│
┊├┄ h0 [A] (no commits)
├╯
┊
┴ 85efbe4 (common base, main, origin/main) 2000-01-02 M

Hint: run `but help` for all commands

"#]]);
}

#[test]
fn main_pulled_outside_gitbutler_is_not_a_branch_of_a_new_stack() {
    let env = Sandbox::open_with_default_settings("single-branch-mode");
    // GitButler records the target, then `main` is pulled with plain git.
    env.but("status").assert().success();
    env.invoke_bash(
        "echo upstream > upstream.txt && git add upstream.txt && git commit -qm upstream \
         && git update-ref refs/remotes/origin/main main",
    );
    env.but("branch new feature").assert().success();
    env.file("feature.txt", "feature\n");
    env.but("commit -b feature -m feature-change")
        .assert()
        .success();

    // `main` holds nothing beyond `origin/main`, so it's the base of `feature`, not its bottom branch.
    env.but("status")
        .env("NO_BG_TASKS", "1")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ at [feature] [HEAD]
┊●   rwm feature-change
├╯
┊
┊● 100373b (main, upstream: origin/main) 1 new commit
├╯ 100373b (common base, main, origin/main) 2000-01-02 upstream

Hint: origin/main moved ahead; run `but pull` to update the workspace

"#]]);
}

#[test]
fn main_with_own_commits_stays_below_a_branch_checked_out_from_it() {
    let env = Sandbox::open_with_default_settings("single-branch-mode");
    env.invoke_bash("echo main > on-main.txt && git add on-main.txt && git commit -qm on-main");

    // The checked-out `main` with a commit of its own is a branch.
    env.but("status")
        .env("NO_BG_TASKS", "1")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ ma [main] [HEAD]
┊●   xzn on-main
├╯
┊
┴ b1540e5 (common base, origin/main) 2000-01-02 M

Hint: run `but help` for all commands

"#]]);

    env.invoke_bash(
        "git checkout -qb feature-branch && echo feature > feature.txt && git add feature.txt \
         && git commit -qm on-feature",
    );

    // `main` keeps its commit, so it stays a branch below the one built on it.
    env.but("status")
        .env("NO_BG_TASKS", "1")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ at [feature-branch] [HEAD]
┊●   lns on-feature
┊│
┊├┄ ma [main]
┊●   xzn on-main
├╯
┊
┴ b1540e5 (common base, origin/main) 2000-01-02 M

Hint: run `but help` for all commands

"#]]);
}

#[test]
fn main_behind_origin_is_not_a_branch_of_a_new_stack() {
    let env = Sandbox::open_with_default_settings("single-branch-mode");
    // GitButler records the target, then `main` is pulled with plain git once, and
    // `origin/main` moves on again, leaving `main` behind without commits of its own.
    env.but("status").assert().success();
    env.invoke_bash(
        "echo pulled > pulled.txt && git add pulled.txt && git commit -qm pulled \
         && git checkout -q --detach && echo upstream > upstream.txt && git add upstream.txt \
         && git commit -qm upstream && git update-ref refs/remotes/origin/main HEAD \
         && git checkout -q main",
    );
    env.invoke_bash(
        "git checkout -qb feature-branch && echo feature > feature.txt && git add feature.txt \
         && git commit -qm on-feature",
    );

    // `main` holds nothing that isn't upstream, so it's no branch at the bottom.
    env.but("status")
        .env("NO_BG_TASKS", "1")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ at [feature-branch] [HEAD]
┊●   tou on-feature
├╯
┊
┊● 22beb02 (upstream: origin/main) 1 new commit
├╯ fa533ac (common base, main) 2000-01-02 pulled

Hint: origin/main moved ahead; run `but pull` to update the workspace

"#]]);
}

#[test]
fn status_and_committing_without_a_remote_target() {
    let env = Sandbox::open_with_default_settings("first-commit");

    env.file("file", "content");

    snapbox::assert_data_eq!(
        env.git_log(),
        snapbox::str![[r#"
* 85efbe4 (HEAD -> main) M

"#]]
    );

    env.but("status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted]
┊   qs A file
┊
┴ 85efbe4 (common base, main, HEAD) 2000-01-02 M

Hint: run `but branch new` to create a new branch to work on

"#]]);

    let options = Options {
        redo: true,
        ..Default::default()
    };

    run_mutate_undo_roundtrip_test_with_options(&env, options, |env| {
        env.but("commit -b feature -m 'work'").assert().success();

        env.but("status")
            .assert()
            .success()
            .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ at [feature] [HEAD]
┊●   qqo work
├╯
┊
┴ 85efbe4 (common base, main) 2000-01-02 M

Hint: run `but help` for all commands

"#]]);
    });

    env.file("new-file", "new content");

    run_mutate_undo_roundtrip_test_with_options(&env, options, |env| {
        env.but("commit -b other-feature -m 'more work'")
            .assert()
            .success();

        env.but("status")
            .assert()
            .success()
            .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ ot [other-feature]
┊●   rpq more work
├╯
┊
┊╭┄ at [feature]
┊●   qqo work
├╯
┊
┴ 85efbe4 (common base, main) 2000-01-02 M

Hint: run `but help` for all commands

"#]]);
    });
}

#[test]
fn creating_new_independent_branches_without_remote() {
    let env = Sandbox::open_with_default_settings("first-commit");

    snapbox::assert_data_eq!(
        env.git_log(),
        snapbox::str![[r#"
* 85efbe4 (HEAD -> main) M

"#]]
    );

    env.but("branch new feature").assert().success();

    env.but("status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ at [feature] [HEAD] (no commits)
├╯
┊
┴ 85efbe4 (common base, main) 2000-01-02 M

Hint: run `but help` for all commands

"#]]);

    let options = Options {
        redo: true,
        ..Default::default()
    };

    run_mutate_undo_roundtrip_test_with_options(&env, options, |env| {
        env.but("branch new other-feature").assert().success();

        env.but("status")
            .assert()
            .success()
            .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ ot [other-feature] (no commits)
├╯
┊
┊╭┄ at [feature] (no commits)
├╯
┊
┴ 85efbe4 (common base, main) 2000-01-02 M

Hint: run `but help` for all commands

"#]]);
    });
}

#[test]
fn switching_to_workspace_without_remote() {
    let env = Sandbox::open_with_default_settings("first-commit");

    snapbox::assert_data_eq!(
        env.git_log(),
        snapbox::str![[r#"
* 85efbe4 (HEAD -> main) M

"#]]
    );

    let options = Options {
        redo: true,
        ..Default::default()
    };

    run_mutate_undo_roundtrip_test_with_options(&env, options, |env| {
        env.but("switch --workspace").assert().success();

        env.but("status")
            .assert()
            .success()
            .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┴ 85efbe4 (common base, main) 2000-01-02 M

Hint: run `but branch new` to create a new branch to work on

"#]]);

        snapbox::assert_data_eq!(
            env.git_log(),
            snapbox::str![[r#"
* a73e2f5 (HEAD -> gitbutler/workspace) GitButler Workspace Commit
* 85efbe4 (main, gitbutler/target) M

"#]]
        );
    });
}

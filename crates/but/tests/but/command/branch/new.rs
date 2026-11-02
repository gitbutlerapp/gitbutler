use snapbox::str;

use crate::{
    command::util,
    utils::{CommandExt, Sandbox},
};

#[test]
fn rejects_unnamed_segment_as_anchor() {
    let env =
        Sandbox::init_scenario_with_target_and_default_settings("one-stack-anonymous-segment");
    env.setup_metadata(&["A"]);

    for command in ["branch new recovered -A g0", "branch new recovered -B g0"] {
        env.but(command)
            .assert()
            .failure()
            .stdout_eq(str![])
            .stderr_eq(str![[r#"
Error: Cannot operate on anonymous branch 'g0'

Hint: Name it with `but reword g0` first! Note that the short ID is likely to change when the branch is named.

"#]]);
    }
}

#[test]
fn outputs_branch_name() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    snapbox::assert_data_eq!(
        env.git_log(),
        snapbox::str![[r#"
* edd3eb7 (HEAD -> gitbutler/workspace) GitButler Workspace Commit
* 9477ae7 (A) add A
* 0dc3733 (origin/main, origin/HEAD, main) add M

"#]]
    );

    env.setup_metadata(&["A"]);

    env.but("branch new my-feature")
        .assert()
        .success()
        .stderr_eq(str![])
        .stdout_eq(str![[r#"
Created branch 'my-feature'

"#]]);

    env.but("branch new --above tpm my-anchored-feature")
        .assert()
        .success()
        .stderr_eq(str![])
        .stdout_eq(str![[r#"
Created branch 'my-anchored-feature' above commit tpm

"#]]);
}

#[test]
fn rejects_anchor_outside_workspace() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);
    env.but("unapply A").assert().success();

    env.but("branch new --above A new-branch")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: Could not find target: 'A'

Hint: Run `but status` for applicable targets.

"#]]);
}

#[test]
fn rejects_head() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);

    env.but("branch new HEAD")
        .assert()
        .failure()
        .stderr_eq(str![[r#"
Error: Bad input 'HEAD'

Invalid branch name: Could not turn "HEAD" into a valid reference name

"#]]);
}

#[test]
fn rejects_name_that_normalizes_to_head() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);

    env.but("branch new HEAD-")
        .assert()
        .failure()
        .stderr_eq(str![[r#"
Error: Bad input 'HEAD-'

Invalid branch name: Could not turn "HEAD-" into a valid reference name

"#]]);
}

#[test]
fn rejects_name_that_normalizes_to_something_else_and_suggests_alternative() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);

    env.but("branch new 'my branch'")
        .assert()
        .failure()
        .stderr_eq(str![[r#"
Error: Bad input 'my branch'

Invalid branch name

Hint: Try 'my-branch' instead

"#]]);
}

#[test]
fn rejects_branch_name_already_applied_in_workspace() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);

    env.but("branch new A")
        .assert()
        .failure()
        .stderr_eq(str![[r#"
Error: A branch named 'A' is already applied

Hint: Pick another name

"#]]);
}

#[test]
fn rejects_name_that_exists_outside_workspace() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);
    env.but("unapply A").assert().success();

    env.but("branch new A")
        .assert()
        .failure()
        .stderr_eq(str![[r#"
Error: A branch named 'A' exists but is not applied

Hint: Pick another name, or run `but apply A` if you meant that branch

"#]]);
    // The hint has to name a command that works.
    env.but("apply A").assert().success();
}

#[test]
fn rejects_the_target_branch_without_offering_to_apply_it() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);

    // `but apply main` refuses the target branch, so the hint can't suggest it.
    env.but("branch new main")
        .assert()
        .failure()
        .stderr_eq(str![[r#"
Error: A branch named 'main' is the workspace target branch

Hint: Pick another name

"#]]);
}

#[test]
fn rejects_the_target_upstream_without_offering_to_apply_it() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);
    env.invoke_git("branch -m main trunk");
    env.but("config target trunk").assert().success();

    // `but apply origin/main` refuses the target's upstream, so the hint can't suggest it.
    env.but("branch new main")
        .assert()
        .failure()
        .stderr_eq(str![[r#"
Error: A branch named 'main' exists on remote 'origin'

Hint: Pick another name

"#]]);
    env.but("apply origin/main").assert().failure();
}

#[test]
fn rejects_name_that_only_a_remote_has() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);
    env.invoke_git("update-ref refs/remotes/origin/taken main");

    env.but("branch new taken")
        .assert()
        .failure()
        .stderr_eq(str![[r#"
Error: A branch named 'taken' exists on remote 'origin'

Hint: Pick another name, or run `but apply origin/taken` if you meant that branch

"#]]);
    // The hint has to name a command that works.
    env.but("apply origin/taken").assert().success();
}

#[test]
fn with_json_output() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);

    env.but("branch --json new middle")
        .allow_json()
        .assert()
        .success()
        .stderr_eq(str![])
        .stdout_eq(str![[r#"
{
  "branch": "middle"
}

"#]]);

    env.but("branch new --json bottom --below middle")
        .allow_json()
        .assert()
        .success()
        .stderr_eq(str![])
        .stdout_eq(str![[r#"
{
  "branch": "bottom"
}

"#]]);

    env.but("branch new --json top --above middle")
        .allow_json()
        .assert()
        .success()
        .stderr_eq(str![])
        .stdout_eq(str![[r#"
{
  "branch": "top"
}

"#]]);
}

#[test]
fn in_single_branch_mode_creating_stacked_branches() {
    let env = Sandbox::open_with_default_settings("single-branch-mode");

    env.but("status")
        .assert()
        .success()
        .stderr_eq(str![])
        .stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┴ b1540e5 (common base, main, origin/main, HEAD) 2000-01-02 M

Hint: run `but branch new` to create a new branch to work on

"#]]);

    env.but("branch new middle")
        .assert()
        .success()
        .stderr_eq(str![])
        .stdout_eq(str![[r#"
Created branch 'middle'

"#]]);

    // NOTE: the fact that `┊●   ply add init` suddenly shows up appears to be a bug in but-graph.
    // At least according to gpt-5.6-sol
    env.but("status")
        .assert()
        .success()
        .stderr_eq(str![])
        .stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ mi [middle] [HEAD] (no commits)
├╯
┊
┴ b1540e5 (common base, main, origin/main) 2000-01-02 M

Hint: run `but help` for all commands

"#]]);

    env.but("branch new bottom --below middle")
        .assert()
        .success()
        .stderr_eq(str![])
        .stdout_eq(str![[r#"
Created branch 'bottom' below branch 'middle'

"#]]);

    env.but("status")
        .assert()
        .success()
        .stderr_eq(str![])
        .stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ mi [middle] [HEAD] (no commits)
┊│
┊├┄ bo [bottom] (no commits)
├╯
┊
┴ b1540e5 (common base, main, origin/main) 2000-01-02 M

Hint: run `but help` for all commands

"#]]);

    env.but("branch new top --above middle")
        .assert()
        .success()
        .stderr_eq(str![])
        .stdout_eq(str![[r#"
Created branch 'top' above branch 'middle'

"#]]);

    env.but("status")
        .assert()
        .success()
        .stderr_eq(str![])
        .stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ to [top] [HEAD] (no commits)
┊│
┊├┄ mi [middle] (no commits)
┊│
┊├┄ bo [bottom] (no commits)
├╯
┊
┴ b1540e5 (common base, main, origin/main) 2000-01-02 M

Hint: run `but help` for all commands

"#]]);

    env.but("branch new between-middle-and-top --above middle")
        .assert()
        .success()
        .stderr_eq(str![])
        .stdout_eq(str![[r#"
Created branch 'between-middle-and-top' above branch 'middle'

"#]]);

    env.but("status")
        .assert()
        .success()
        .stderr_eq(str![])
        .stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ to [top] [HEAD] (no commits)
┊│
┊├┄ et [between-middle-and-top] (no commits)
┊│
┊├┄ mi [middle] (no commits)
┊│
┊├┄ bo [bottom] (no commits)
├╯
┊
┴ b1540e5 (common base, main, origin/main) 2000-01-02 M

Hint: run `but help` for all commands

"#]]);

    snapbox::assert_data_eq!(
        env.git_log(),
        snapbox::str![[r#"
* b1540e5 (HEAD -> top, origin/main, origin/HEAD, middle, main, gitbutler/target, bottom, between-middle-and-top) M
* e31e6ca add init

"#]]
    );
}

#[test]
fn in_single_branch_mode_create_new_branches_with_commits() {
    let env = Sandbox::open_with_default_settings("single-branch-mode");

    env.but("status")
        .assert()
        .success()
        .stderr_eq(str![])
        .stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┴ b1540e5 (common base, main, origin/main, HEAD) 2000-01-02 M

Hint: run `but branch new` to create a new branch to work on

"#]]);

    env.but("branch new middle")
        .assert()
        .success()
        .stdout_eq(str![[r#"
Created branch 'middle'

"#]]);

    env.but("commit --empty -b middle -m 'on middle'")
        .assert()
        .success();

    env.but("status")
        .assert()
        .success()
        .stderr_eq(str![])
        .stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ mi [middle] [HEAD]
┊●   lsm on middle (no changes)
├╯
┊
┴ b1540e5 (common base, main, origin/main) 2000-01-02 M

Hint: run `but help` for all commands

"#]]);

    env.but("branch new top --above middle")
        .assert()
        .success()
        .stdout_eq(str![[r#"
Created branch 'top' above branch 'middle'

"#]]);

    env.but("commit --empty -b top -m 'on top'")
        .assert()
        .success();

    env.but("status")
        .assert()
        .success()
        .stderr_eq(str![])
        .stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ to [top] [HEAD]
┊●   qzl on top (no changes)
┊│
┊├┄ mi [middle]
┊●   lsm on middle (no changes)
├╯
┊
┴ b1540e5 (common base, main, origin/main) 2000-01-02 M

Hint: run `but help` for all commands

"#]]);

    snapbox::assert_data_eq!(
        env.git_log(),
        snapbox::str![[r#"
* 426ad51 (HEAD -> top) on top
* 8b08d79 (middle) on middle
* b1540e5 (origin/main, origin/HEAD, main, gitbutler/target) M
* e31e6ca add init

"#]]
    );

    env.but("branch new bottom --below middle")
        .assert()
        .success()
        .stdout_eq(str![[r#"
Created branch 'bottom' below branch 'middle'

"#]]);

    env.but("status")
        .assert()
        .success()
        .stderr_eq(str![])
        .stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ to [top] [HEAD]
┊●   qzl on top (no changes)
┊│
┊├┄ mi [middle]
┊●   lsm on middle (no changes)
┊│
┊├┄ bo [bottom] (no commits)
├╯
┊
┴ b1540e5 (common base, main, origin/main) 2000-01-02 M

Hint: run `but help` for all commands

"#]]);

    env.but("commit --empty -b bottom -m 'on bottom'")
        .assert()
        .success();

    env.but("status")
        .assert()
        .success()
        .stderr_eq(str![])
        .stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ to [top] [HEAD]
┊●   qzl on top (no changes)
┊│
┊├┄ mi [middle]
┊●   l#0 on middle (no changes)
┊│
┊├┄ bo [bottom]
┊●   l#1 on bottom (no changes)
├╯
┊
┴ b1540e5 (common base, main, origin/main) 2000-01-02 M

Hint: run `but help` for all commands

"#]]);

    env.but("branch new between-middle-and-top --above middle")
        .assert()
        .success()
        .stdout_eq(str![[r#"
Created branch 'between-middle-and-top' above branch 'middle'

"#]]);

    env.but("commit --empty -b between-middle-and-top -m 'on between-middle-and-top'")
        .assert()
        .success();

    env.but("status")
        .assert()
        .success()
        .stderr_eq(str![])
        .stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ to [top] [HEAD]
┊●   qzl on top (no changes)
┊│
┊├┄ et [between-middle-and-top]
┊●   pky on between-middle-and-top (no changes)
┊│
┊├┄ mi [middle]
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
* 36d9d21 (HEAD -> top) on top
* 0daea9a (between-middle-and-top) on between-middle-and-top
* 2596ebb (middle) on middle
* ff665ad (bottom) on bottom
* b1540e5 (origin/main, origin/HEAD, main, gitbutler/target) M
* e31e6ca add init

"#]]
    );
}

#[test]
fn handles_path_prefix_collision() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);

    // As ref A already exists, A/new collides with A due to the need to create a directory called A
    env.but("branch new A/new/branch")
        .assert()
        .failure()
        .stderr_eq(str![[r#"
Error: Branch name 'A/new/branch' collides with existing branch 'A'

Hint: Pick another name

"#]]);
}

#[test]
fn creates_new_branches_on_top() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("zero-stacks");
    env.setup_metadata(&[]);

    env.but("branch new").assert().success().stdout_eq(str![[r#"
Created branch 'a-branch-1'

"#]]);

    env.but("status").assert().success().stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ br [a-branch-1] (no commits)
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);

    env.but("branch new one")
        .assert()
        .success()
        .stdout_eq(str![[r#"
Created branch 'one'

"#]]);

    env.but("status").assert().success().stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ on [one] (no commits)
├╯
┊
┊╭┄ br [a-branch-1] (no commits)
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);
}

#[test]
fn create_branch_above_empty_branch() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("zero-stacks");
    env.setup_metadata(&[]);

    env.but("branch new bottom").assert().success();

    env.but("status").assert().success().stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ bo [bottom] (no commits)
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);

    env.but("branch new top --above bottom")
        .assert()
        .success()
        .stdout_eq(str![[r#"
Created branch 'top' above branch 'bottom'

"#]]);

    env.but("status").assert().success().stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ to [top] (no commits)
┊│
┊├┄ bo [bottom] (no commits)
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);

    env.but("branch new middle --above bottom")
        .assert()
        .success()
        .stdout_eq(str![[r#"
Created branch 'middle' above branch 'bottom'

"#]]);

    env.but("status").assert().success().stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ to [top] (no commits)
┊│
┊├┄ mi [middle] (no commits)
┊│
┊├┄ bo [bottom] (no commits)
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);
}

#[test]
fn create_branch_above_non_empty_branch() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("zero-stacks");
    env.setup_metadata(&[]);

    env.but("commit -b bottom --no-message").assert().success();

    env.but("status").assert().success().stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ bo [bottom]
┊●   tqv (no commit message) (no changes)
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);

    env.but("branch new top --above bottom")
        .assert()
        .success()
        .stdout_eq(str![[r#"
Created branch 'top' above branch 'bottom'

"#]]);

    env.but("status").assert().success().stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ to [top] (no commits)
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
fn create_branch_below_empty_branch() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("zero-stacks");
    env.setup_metadata(&[]);

    env.but("branch new top").assert().success();

    env.but("status").assert().success().stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ to [top] (no commits)
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);

    env.but("branch new bottom --below top")
        .assert()
        .success()
        .stdout_eq(str![[r#"
Created branch 'bottom' below branch 'top'

"#]]);

    env.but("status").assert().success().stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ to [top] (no commits)
┊│
┊├┄ bo [bottom] (no commits)
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);

    env.but("branch new middle --below top")
        .assert()
        .success()
        .stdout_eq(str![[r#"
Created branch 'middle' below branch 'top'

"#]]);

    env.but("status").assert().success().stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ to [top] (no commits)
┊│
┊├┄ mi [middle] (no commits)
┊│
┊├┄ bo [bottom] (no commits)
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);
}

#[test]
fn create_branch_below_non_empty_branch() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("zero-stacks");
    env.setup_metadata(&[]);

    env.but("commit -b top --no-message").assert().success();

    env.but("status").assert().success().stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ to [top]
┊●   tqv (no commit message) (no changes)
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);

    env.but("branch new bottom --below top")
        .assert()
        .success()
        .stdout_eq(str![[r#"
Created branch 'bottom' below branch 'top'

"#]]);

    env.but("status").assert().success().stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ to [top]
┊●   tqv (no commit message) (no changes)
┊│
┊├┄ bo [bottom] (no commits)
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);
}

#[test]
fn create_branch_above_commit() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("zero-stacks");
    env.setup_metadata(&[]);

    env.but("commit -b my-branch -m bottom").assert().success();
    env.but("commit -b my-branch -m middle").assert().success();
    env.but("commit -b my-branch -m top").assert().success();

    env.but("status").assert().success().stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ my [my-branch]
┊●   zou top (no changes)
┊●   uxw middle (no changes)
┊●   tqv bottom (no changes)
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);

    env.but("branch new --above uxw")
        .assert()
        .success()
        .stdout_eq(str![[r#"
Created branch 'a-branch-1' above commit uxw

"#]]);

    env.but("status").assert().success().stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ my [my-branch]
┊●   zou top (no changes)
┊│
┊├┄ br [a-branch-1]
┊●   uxw middle (no changes)
┊●   tqv bottom (no changes)
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);

    env.but("branch new --above zou")
        .assert()
        .success()
        .stdout_eq(str![[r#"
Created branch 'a-branch-2' above commit zou

"#]]);

    env.but("status").assert().success().stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ my [my-branch] (no commits)
┊│
┊├┄ br [a-branch-2]
┊●   zou top (no changes)
┊│
┊├┄ ra [a-branch-1]
┊●   uxw middle (no changes)
┊●   tqv bottom (no changes)
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);
}

#[test]
fn create_branch_below_commit() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("zero-stacks");
    env.setup_metadata(&[]);

    env.but("commit -b my-branch -m bottom").assert().success();
    env.but("commit -b my-branch -m middle").assert().success();
    env.but("commit -b my-branch -m top").assert().success();

    env.but("status").assert().success().stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ my [my-branch]
┊●   zou top (no changes)
┊●   uxw middle (no changes)
┊●   tqv bottom (no changes)
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);

    env.but("branch new --below uxw")
        .assert()
        .success()
        .stdout_eq(str![[r#"
Created branch 'a-branch-1' below commit uxw

"#]]);

    env.but("status").assert().success().stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ my [my-branch]
┊●   zou top (no changes)
┊●   uxw middle (no changes)
┊│
┊├┄ br [a-branch-1]
┊●   tqv bottom (no changes)
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);

    env.but("branch new --below tqv")
        .assert()
        .success()
        .stdout_eq(str![[r#"
Created branch 'a-branch-2' below commit tqv

"#]]);

    env.but("status").assert().success().stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ my [my-branch]
┊●   zou top (no changes)
┊●   uxw middle (no changes)
┊│
┊├┄ br [a-branch-1]
┊●   tqv bottom (no changes)
┊│
┊├┄ ra [a-branch-2] (no commits)
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);
}

#[test]
fn can_create_new_branches_above_merged_branches_but_not_below() {
    let env =
        Sandbox::init_scenario_with_target_and_default_settings("upstream-merged-empty-branch");

    env.but("apply origin/document-but-pr-skill")
        .env("NO_BG_TASKS", "1")
        .assert()
        .success();

    env.but("status")
        .env("NO_BG_TASKS", "1")
        .assert()
        .success()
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

    env.but("branch new --above do")
        .env("NO_BG_TASKS", "1")
        .assert()
        .success()
        .stdout_eq(str![[r#"
Created branch 'a-branch-1' above branch 'document-but-pr-skill'

"#]]);

    env.but("status")
        .env("NO_BG_TASKS", "1")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ br [a-branch-1] (no commits)
┊│
┊├┄ do [document-but-pr-skill] (merged upstream) (no commits)
├╯
┊
┊● 55165db (main, upstream: origin/main) 1 new commit
├╯ 080592b (common base) 2000-01-02 add document-but-pr-skill

Hint: origin/main moved ahead; run `but pull` to update the workspace
Hint: branches marked `(merged upstream)` have landed; run `but pull` to remove them, or start new work on another branch

"#]]);

    env.but("branch new --below do")
        .env("NO_BG_TASKS", "1")
        .assert()
        .failure()
        .stderr_eq(str![[r#"
Error: Branch 'document-but-pr-skill' is merged upstream

Hint: Most likely you want `but pull`, which updates the workspace and removes landed work. In rare cases `--allow-merged` can bypass this check

"#]]);
}

#[test]
fn cannot_create_branches_below_branches_merged_upstream() {
    let env =
        Sandbox::init_scenario_with_target_and_default_settings("upstream-integrated-single-stack");
    env.setup_metadata_at_target(&["A"], "refs/heads/base");

    env.but("status")
        .env("NO_BG_TASKS", "1")
        .assert()
        .success()
        .stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [A] (merged upstream)
┊●   nyq A-change
├╯
┊
┊● 9354ac4 (main, upstream: origin/main) 1 new commit
├╯ efc9211 (common base) 2000-01-02 base

Hint: origin/main moved ahead; run `but pull` to update the workspace
Hint: branches marked `(merged upstream)` have landed; run `but pull` to remove them, or start new work on another branch

"#]]);

    env.but("branch new --below nyq")
        .env("NO_BG_TASKS", "1")
        .assert()
        .failure()
        .stderr_eq(str![[r#"
Error: Commit 756ee31 is merged upstream

Hint: Most likely you want `but pull`, which updates the workspace and removes landed work. In rare cases `--allow-merged` can bypass this check

"#]]);
}

#[test]
fn create_branch_using_old_anchor_flag() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("zero-stacks");
    env.setup_metadata(&[]);

    env.but("status").assert().success().stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but branch new` to create a new branch to work on

"#]]);

    env.but("branch new bottom").assert().success();
    env.but("branch new middle --above bottom")
        .assert()
        .success();
    env.but("branch new top -A middle").assert().success();

    env.but("status").assert().success().stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ to [top] (no commits)
┊│
┊├┄ mi [middle] (no commits)
┊│
┊├┄ bo [bottom] (no commits)
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);
}

#[test]
fn in_single_branch_mode_creating_new_independent_branch_takes_you_to_workspace_mode() {
    let env = Sandbox::open_with_default_settings("single-branch-mode");

    // at first we're not on a workspace
    snapbox::assert_data_eq!(
        env.git_log(),
        snapbox::str![[r#"
* b1540e5 (HEAD -> main, origin/main, origin/HEAD) M
* e31e6ca add init

"#]]
    );

    env.but("status").assert().success().stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┴ b1540e5 (common base, main, origin/main, HEAD) 2000-01-02 M

Hint: run `but branch new` to create a new branch to work on

"#]]);

    // creating a new branch just puts us on that branch
    env.but("branch new one")
        .assert()
        .success()
        .stdout_eq(str![[r#"
Created branch 'one'

"#]]);

    snapbox::assert_data_eq!(
        env.git_log(),
        snapbox::str![[r#"
* b1540e5 (HEAD -> one, origin/main, origin/HEAD, main, gitbutler/target) M
* e31e6ca add init

"#]]
    );

    env.but("status").assert().success().stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ on [one] [HEAD] (no commits)
├╯
┊
┴ b1540e5 (common base, main, origin/main) 2000-01-02 M

Hint: run `but help` for all commands

"#]]);

    // creating a second branch puts us into a workspace with both branches applied
    env.but("branch new two")
        .assert()
        .success()
        .stderr_eq(str![])
        .stdout_eq(str![[r#"
Created branch 'two'

"#]]);

    snapbox::assert_data_eq!(
        env.git_log(),
        snapbox::str![[r#"
* db30b92 (HEAD -> gitbutler/workspace) GitButler Workspace Commit
|/
* b1540e5 (origin/main, origin/HEAD, two, one, main, gitbutler/target) M
* e31e6ca add init

"#]]
    );

    env.but("status").assert().success().stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ tw [two] (no commits)
├╯
┊
┊╭┄ on [one] (no commits)
├╯
┊
┴ b1540e5 (common base, main, origin/main) 2000-01-02 M

Hint: run `but help` for all commands

"#]]);

    // Switching leaves the workspace without unapplying either branch.
    let saved = env.db().meta().workspace().unwrap();
    env.but("switch one").assert().success();

    snapbox::assert_data_eq!(
        env.git_log(),
        snapbox::str![[r#"
* db30b92 (gitbutler/workspace) GitButler Workspace Commit
|/
* b1540e5 (HEAD -> one, origin/main, origin/HEAD, two, main, gitbutler/target) M
* e31e6ca add init

"#]]
    );

    env.but("status").assert().success().stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ on [one] [HEAD] (no commits)
├╯
┊
┴ b1540e5 (common base, main, origin/main) 2000-01-02 M

Hint: run `but help` for all commands

"#]]);

    // Re-entering restores both saved stacks, even though all three tips coincide.
    env.but("branch new three")
        .assert()
        .success()
        .stderr_eq(str![])
        .stdout_eq(str![[r#"
Created branch 'three'

"#]]);

    let restored = env.db().meta().workspace().unwrap();
    assert_eq!(
        &restored.stacks[1..],
        saved.stacks,
        "one and two keep their stack identities and order after the new stack"
    );
    // Each independent stack contributes a parent, even at the same commit.
    snapbox::assert_data_eq!(
        env.git_log(),
        snapbox::str![[r#"
*-. be23232 (HEAD -> gitbutler/workspace) GitButler Workspace Commit
|/ /
|/[..]
* b1540e5 (origin/main, origin/HEAD, two, three, one, main, gitbutler/target) M
* e31e6ca add init

"#]]
    );

    env.but("status").assert().success().stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ th [three] (no commits)
├╯
┊
┊╭┄ tw [two] (no commits)
├╯
┊
┊╭┄ on [one] (no commits)
├╯
┊
┴ b1540e5 (common base, main, origin/main) 2000-01-02 M

Hint: run `but help` for all commands

"#]]);
}

#[test]
fn creating_an_independent_branch_resumes_advanced_workspace_stacks() {
    let env = Sandbox::open_with_default_settings("two-stacks");
    env.setup_metadata(&["B", "A"]);
    env.but("switch A").assert().success();
    env.file("A", "advanced outside the workspace\n");
    env.invoke_git("add A");
    env.invoke_git("commit -m advanced-A");
    let branch_tips = env.invoke_git("rev-parse A B");

    env.but("branch new fresh")
        .assert()
        .success()
        .stderr_eq(str![]);

    assert_eq!(
        env.invoke_git("rev-parse A B"),
        branch_tips,
        "resuming the workspace preserves the advanced branch and its sibling"
    );
    for branch in ["A", "B", "fresh"] {
        env.invoke_git(&format!(
            "merge-base --is-ancestor {branch} gitbutler/workspace"
        ));
    }
    // The workspace contains the advanced branch, its remembered sibling, and the new branch.
    env.but("status").assert().success().stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ fr [fresh] (no commits)
├╯
┊
┊╭┄ g0 [B]
┊●   lrm add B
├╯
┊
┊╭┄ h0 [A]
┊●   xwv advanced-A
┊●   tpm add A
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);
}

#[test]
fn creating_an_independent_branch_rolls_back_conflicting_workspace_restoration() {
    let env = Sandbox::open_with_default_settings("two-stacks");
    env.setup_metadata(&["B", "A"]);
    env.but("switch A").assert().success();
    env.file("B", "conflicts with the remembered sibling\n");
    env.invoke_git("add B");
    env.invoke_git("commit -m conflicting-A");
    let refs_before = env.invoke_git("show-ref --heads");
    let status_before = env.git_status();
    let workspace_before = env.db().meta().workspace().unwrap();

    env.but("branch new fresh")
        .assert()
        .failure()
        .stdout_eq(str![])
        .stderr_eq(str![[r#"
Error: Cannot restore workspace because previously applied branches conflict

"#]]);

    assert_eq!(
        env.invoke_git("show-ref --heads"),
        refs_before,
        "a refused restoration preserves all branch tips and creates no new branch"
    );
    assert_eq!(
        env.git_status(),
        status_before,
        "the checkpoint restores the original checkout and clean worktree"
    );
    assert_eq!(
        env.db().meta().workspace().unwrap(),
        workspace_before,
        "the checkpoint restores the original workspace membership"
    );
}

#[test]
fn in_single_branch_mode_switching_to_stacked_branches_works() {
    let env = Sandbox::open_with_default_settings("single-branch-mode");

    env.but("branch new bottom").assert().success();

    env.but("branch new middle --above bottom")
        .assert()
        .success();

    env.but("status").assert().success().stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ mi [middle] [HEAD] (no commits)
┊│
┊├┄ bo [bottom] (no commits)
├╯
┊
┴ b1540e5 (common base, main, origin/main) 2000-01-02 M

Hint: run `but help` for all commands

"#]]);

    snapbox::assert_data_eq!(
        env.git_log(),
        snapbox::str![[r#"
* b1540e5 (HEAD -> middle, origin/main, origin/HEAD, main, gitbutler/target, bottom) M
* e31e6ca add init

"#]]
    );

    env.but("switch bottom").assert().success();

    env.but("status").assert().success().stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ bo [bottom] [HEAD] (no commits)
├╯
┊
┴ b1540e5 (common base, main, origin/main) 2000-01-02 M

Hint: run `but help` for all commands

"#]]);

    snapbox::assert_data_eq!(
        env.git_log(),
        snapbox::str![[r#"
* b1540e5 (HEAD -> bottom, origin/main, origin/HEAD, middle, main, gitbutler/target) M
* e31e6ca add init

"#]]
    );

    env.but("branch new new-branch").assert().success();

    env.but("status").assert().success().stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ ne [new-branch] (no commits)
├╯
┊
┊╭┄ bo [bottom] (no commits)
├╯
┊
┴ b1540e5 (common base, main, origin/main) 2000-01-02 M

Hint: run `but help` for all commands

"#]]);

    snapbox::assert_data_eq!(
        env.git_log(),
        snapbox::str![[r#"
* db30b92 (HEAD -> gitbutler/workspace) GitButler Workspace Commit
|/
* b1540e5 (origin/main, origin/HEAD, new-branch, middle, main, gitbutler/target, bottom) M
* e31e6ca add init

"#]]
    );
}

#[test]
fn in_single_branch_mode_switching_to_stacked_branches_with_commits_works() {
    let env = Sandbox::open_with_default_settings("single-branch-mode");

    env.but("branch new bottom").assert().success();

    env.but("commit -m 'on bottom' -b bottom")
        .assert()
        .success();

    env.but("branch new middle --above bottom")
        .assert()
        .success();

    env.but("commit -m 'on middle' -b middle")
        .assert()
        .success();

    env.but("status").assert().success().stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ mi [middle] [HEAD]
┊●   ylm on middle (no changes)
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
* c5ca33e (HEAD -> middle) on middle
* ff665ad (bottom) on bottom
* b1540e5 (origin/main, origin/HEAD, main, gitbutler/target) M
* e31e6ca add init

"#]]
    );

    env.but("switch bottom").assert().success();

    env.but("status").assert().success().stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ bo [bottom] [HEAD]
┊●   lsm on bottom (no changes)
├╯
┊
┴ b1540e5 (common base, main, origin/main) 2000-01-02 M

Hint: run `but help` for all commands

"#]]);

    snapbox::assert_data_eq!(
        env.git_log(),
        snapbox::str![[r#"
* c5ca33e (middle) on middle
* ff665ad (HEAD -> bottom) on bottom
* b1540e5 (origin/main, origin/HEAD, main, gitbutler/target) M
* e31e6ca add init

"#]]
    );

    env.but("branch new new-branch").assert().success();

    env.but("commit -m 'on new-branch' -b new-branch")
        .assert()
        .success();

    env.but("status").assert().success().stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ ne [new-branch]
┊●   l#0 on new-branch (no changes)
├╯
┊
┊╭┄ bo [bottom]
┊●   l#1 on bottom (no changes)
├╯
┊
┴ b1540e5 (common base, main, origin/main) 2000-01-02 M

Hint: run `but help` for all commands

"#]]);

    snapbox::assert_data_eq!(
        env.git_log(),
        snapbox::str![[r#"
*   61d8ce7 (HEAD -> gitbutler/workspace) GitButler Workspace Commit
|/  
* | 1c8b0db (new-branch) on new-branch
| | * c5ca33e (middle) on middle
| |/  
| * ff665ad (bottom) on bottom
|/  
* b1540e5 (origin/main, origin/HEAD, main, gitbutler/target) M
* e31e6ca add init

"#]]
    );
}

#[test]
fn in_single_branch_mode_creating_and_switching_to_new_branches() {
    let env = Sandbox::open_with_default_settings("single-branch-mode");

    env.but("branch new one").assert().success();

    env.but("status").assert().success().stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ on [one] [HEAD] (no commits)
├╯
┊
┴ b1540e5 (common base, main, origin/main) 2000-01-02 M

Hint: run `but help` for all commands

"#]]);

    snapbox::assert_data_eq!(
        env.git_log(),
        snapbox::str![[r#"
* b1540e5 (HEAD -> one, origin/main, origin/HEAD, main, gitbutler/target) M
* e31e6ca add init

"#]]
    );

    env.but("branch new two --switch").assert().success();

    env.but("status").assert().success().stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ tw [two] [HEAD] (no commits)
├╯
┊
┴ b1540e5 (common base, main, origin/main) 2000-01-02 M

Hint: run `but help` for all commands

"#]]);

    snapbox::assert_data_eq!(
        env.git_log(),
        snapbox::str![[r#"
* b1540e5 (HEAD -> two, origin/main, origin/HEAD, one, main, gitbutler/target) M
* e31e6ca add init

"#]]
    );
}

#[test]
fn in_single_branch_mode_creating_and_switching_to_new_branches_with_commits() {
    let env = Sandbox::open_with_default_settings("single-branch-mode");

    env.but("branch new one").assert().success();
    env.but("commit -b one -m 'on one'").assert().success();

    env.but("status").assert().success().stdout_eq(str![[r#"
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

    env.but("branch new two --switch").assert().success();

    env.but("status").assert().success().stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ tw [two] [HEAD] (no commits)
├╯
┊
┴ b1540e5 (common base, main, origin/main) 2000-01-02 M

Hint: run `but help` for all commands

"#]]);

    snapbox::assert_data_eq!(
        env.git_log(),
        snapbox::str![[r#"
* 26559e2 (one) on one
* b1540e5 (HEAD -> two, origin/main, origin/HEAD, main, gitbutler/target) M
* e31e6ca add init

"#]]
    );
}

#[test]
fn in_workspace_mode_creating_and_switching_to_new_branches() {
    let env = Sandbox::open_with_default_settings("two-stacks");

    env.but("branch new --switch").assert().success();

    env.but("status").assert().success().stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ br [a-branch-1] [HEAD] (no commits)
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);

    snapbox::assert_data_eq!(
        env.git_log(),
        snapbox::str![[r#"
*   c128bce (gitbutler/workspace) GitButler Workspace Commit
|/  
| * 9477ae7 (A) add A
* | d3e2ba3 (B) add B
|/  
* 0dc3733 (HEAD -> a-branch-1, origin/main, origin/HEAD, main, gitbutler/target) add M

"#]]
    );

    env.but("branch new --switch").assert().success();

    env.but("status").assert().success().stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ br [a-branch-2] [HEAD] (no commits)
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);

    snapbox::assert_data_eq!(
        env.git_log(),
        snapbox::str![[r#"
*   c128bce (gitbutler/workspace) GitButler Workspace Commit
|/  
| * 9477ae7 (A) add A
* | d3e2ba3 (B) add B
|/  
* 0dc3733 (HEAD -> a-branch-2, origin/main, origin/HEAD, main, gitbutler/target, a-branch-1) add M

"#]]
    );
}

#[test]
fn switching_back_after_creating_an_independent_branch_restores_workspace() {
    let env = Sandbox::open_with_default_settings("two-stacks");
    env.setup_metadata(&["B", "A"]);
    env.but("branch new example --switch").assert().success();
    env.but("switch --workspace").assert().success();
    // Returning restores the previous branches and adds the independent branch last.
    env.but("status").assert().success().stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [B]
┊●   lrm add B
├╯
┊
┊╭┄ h0 [A]
┊●   tpm add A
├╯
┊
┊╭┄ ex [example] (no commits)
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);
}

#[test]
fn places_a_branch_in_a_worktree_lane() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);
    env.but("status").assert().success();
    let wt = util::add_worktree_with_commit(&env, "wt-feature", "A");
    but_testsupport::invoke_bash_at_dir("echo more >>wt-file.txt && git commit -qam 'add W2'", &wt);
    let w1 = env.invoke_git("rev-parse wt-feature~1");

    env.but(format!("branch new wt-lower --above {w1}"))
        .assert()
        .success();
    env.but("status").assert().success().stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [A]
┊┊
┊┊╭┄ wt:@ [uncommitted] {wt-feature} (no changes)
┊┊├┄ wt [wt-feature]
┊┊●   luv add W2
┊┊│
┊┊├┄ lo [wt-lower]
┊┊●   nsn add W
┊├╯
┊●   tpm add A
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);

    // A new branch above a worktree's checkout becomes the worktree's checkout.
    env.but("branch new wt-upper --above wt-feature")
        .assert()
        .success();
    env.but("status").assert().success().stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [A]
┊┊
┊┊╭┄ wt:@ [uncommitted] {wt-feature} (no changes)
┊┊├┄ wt [wt-upper] (no commits)
┊┊│
┊┊├┄ at [wt-feature]
┊┊●   luv add W2
┊┊│
┊┊├┄ lo [wt-lower]
┊┊●   nsn add W
┊├╯
┊●   tpm add A
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);
    assert_eq!(
        env.invoke_git(&format!("-C {} symbolic-ref HEAD", wt.display())),
        "refs/heads/wt-upper",
        "the worktree follows its new top branch"
    );
}

#[test]
fn an_unstacked_branch_is_refused_from_a_linked_worktree() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);
    env.but("status").assert().success();
    let wt = util::add_worktree_with_commit(&env, "wt-feature", "A");
    but_testsupport::invoke_bash_at_dir("echo more >>wt-file.txt && git commit -qam 'add W2'", &wt);
    let w1 = env.invoke_git("rev-parse wt-feature~1");

    env.but("branch new unstacked")
        .current_dir(&wt)
        .assert()
        .failure()
        .stdout_eq(str![])
        .stderr_eq(str![[r#"
Error: Cannot create an unstacked branch from worktree wt-feature

Hint: Use `--above` or `--below` to place it, or `but worktree new` for a new worktree

"#]]);

    env.but("branch new unstacked --switch")
        .current_dir(&wt)
        .assert()
        .failure()
        .stdout_eq(str![])
        .stderr_eq(str![[r#"
Error: Cannot create an unstacked branch from worktree wt-feature

Hint: Use `--above` or `--below` to place it, or `but worktree new` for a new worktree

"#]]);

    env.but(format!("branch new wt-lower --above {w1}"))
        .current_dir(&wt)
        .assert()
        .success()
        .stderr_eq(str![])
        .stdout_eq(str![[r#"
Created branch 'wt-lower' above commit nsn

"#]]);
}

#[test]
fn an_unstacked_branch_is_refused_from_an_unmanaged_worktree() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);
    let wt = util::add_unmanaged_worktree(&env, "wt-feature");

    env.but("branch new unstacked")
        .current_dir(&wt)
        .assert()
        .failure()
        .stdout_eq(str![])
        .stderr_eq(str![[r#"
Error: Cannot create an unstacked branch from worktree wt-feature

Hint: Use `--above` or `--below` to place it, or `but worktree new` for a new worktree

"#]]);
}

#[test]
fn switching_between_empty_stacked_branches() {
    let env = Sandbox::open_with_default_settings("single-branch-mode");

    env.but("branch new A").assert().success();

    env.but("status").assert().success().stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [A] [HEAD] (no commits)
├╯
┊
┴ b1540e5 (common base, main, origin/main) 2000-01-02 M

Hint: run `but help` for all commands

"#]]);

    env.but("branch new B --above A").assert().success();

    env.but("status").assert().success().stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [B] [HEAD] (no commits)
┊│
┊├┄ h0 [A] (no commits)
├╯
┊
┴ b1540e5 (common base, main, origin/main) 2000-01-02 M

Hint: run `but help` for all commands

"#]]);

    env.but("switch A").assert().success();

    env.but("status").assert().success().stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [A] [HEAD] (no commits)
├╯
┊
┴ b1540e5 (common base, main, origin/main) 2000-01-02 M

Hint: run `but help` for all commands

"#]]);

    env.but("switch main").assert().success();

    env.but("status").assert().success().stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┴ b1540e5 (common base, main, origin/main, HEAD) 2000-01-02 M

Hint: run `but branch new` to create a new branch to work on

"#]]);

    env.but("switch --workspace").assert().success();

    env.but("status").assert().success().stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┴ b1540e5 (common base, main, origin/main) 2000-01-02 M

Hint: run `but branch new` to create a new branch to work on

"#]]);
}

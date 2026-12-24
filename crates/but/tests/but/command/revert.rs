use snapbox::str;

use crate::utils::{CommandExt as _, Sandbox};

#[test]
fn reverts_a_landed_commit_on_the_only_branch() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);

    env.but("revert 0dc3733")
        .assert()
        .success()
        .stdout_eq(str![[r#"
Reverted 0dc3733 on branch 'A' with psy

"#]])
        .stderr_eq(str![]);

    // The message names the commit, and the diff takes its file away again.
    snapbox::assert_data_eq!(
        env.invoke_git("show --format=%B --name-status A --"),
        str![[r#"
Revert "add M"

This reverts commit 0dc37334a458df421bf67ea806103bf5004845dd.


D	M
"#]]
    );
}

#[test]
fn makes_a_branch_when_there_is_none() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("zero-stacks");

    env.but("revert 0dc3733")
        .assert()
        .success()
        .stdout_eq(str![[r#"
Reverted 0dc3733 on new branch 'revert-0dc3733' with psy

"#]])
        .stderr_eq(str![]);
    env.but("status").assert().success().stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ re [revert-0dc3733]
┊●   psy Revert "add M"
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);

    env.but("undo").assert().success();
    assert_eq!(
        env.invoke_git("branch --list revert-*"),
        "",
        "undo takes the branch made for the revert away too"
    );
}

#[test]
fn places_the_revert_where_the_flags_say() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("two-stacks");
    env.setup_metadata(&["A", "B"]);

    env.but("revert 0dc3733")
        .assert()
        .failure()
        .stdout_eq(str![])
        .stderr_eq(str![[r#"
Error: Unclear where to put the revert. Found more than one stack

Hint: Use `--branch` to put it on a new branch, or `--branch <BRANCH>` to name one

"#]]);

    env.but("revert 0dc3733 -b")
        .assert()
        .success()
        .stdout_eq(str![[r#"
Reverted 0dc3733 on new branch 'revert-0dc3733' with psy

"#]]);
    env.but("undo").assert().success();
    env.but("revert 0dc3733 -B B")
        .assert()
        .success()
        .stdout_eq(str![[r#"
Reverted 0dc3733 on new branch 'revert-0dc3733' with psy

"#]]);
    env.but("status").assert().success().stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [A]
┊●   tpm add A
├╯
┊
┊╭┄ h0 [B]
┊●   lrm add B
┊│
┊├┄ re [revert-0dc3733]
┊●   psy Revert "add M"
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);
}

#[test]
fn hints_at_discard_for_a_commit_that_has_not_landed() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);

    env.but("revert 9477ae7")
        .assert()
        .success()
        .stdout_eq(str![[r#"
Reverted 9477ae7 on branch 'A' with uyo

Hint: Commits that have not landed can be removed instead, with their reverts: `but discard 9477ae7 c52e830`

"#]])
        .stderr_eq(str![]);

    // The hint's command leaves the branch without the commit and without its revert.
    let revert = env.invoke_git("rev-parse A");
    env.but(format!("discard 9477ae7 {revert}"))
        .assert()
        .success();
    assert_eq!(
        env.invoke_git("log --format=%s main..A"),
        "",
        "both the commit and its revert are gone"
    );
}

#[test]
fn hints_at_discard_when_it_is_unclear_where_to_revert() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("two-stacks");
    env.setup_metadata(&["A", "B"]);

    env.but("revert 9477ae7 d3e2ba3")
        .assert()
        .failure()
        .stdout_eq(str![])
        .stderr_eq(str![[r#"
Error: Unclear where to put the revert. Found more than one stack

Hint: Commits that have not landed can be removed instead: `but discard 9477ae7 d3e2ba3`. To revert, use `--branch <BRANCH>`

"#]]);
}

#[test]
fn refuses_a_landed_commit_the_workspace_does_not_have_yet() {
    let env = Sandbox::init_scenario_with_target_and_default_settings(
        "upstream-advanced-after-workspace",
    );
    env.setup_metadata(&["A", "B"]);

    let landed = env.invoke_git("rev-parse old-integrated");
    env.but(format!("revert {landed} -b"))
        .assert()
        .failure()
        .stdout_eq(str![])
        .stderr_eq(str![[r#"
Error: 3ac7b87 isn't in the history the revert goes on. If it landed upstream, update the workspace first

Hint: Run `but pull` to update the workspace, then revert again

"#]]);

    // Nor when the commit is still on its branch here.
    env.invoke_git("update-ref refs/remotes/origin/main A");
    let landed = env.invoke_git("rev-parse A");
    env.but(format!("revert {landed} -b"))
        .assert()
        .failure()
        .stdout_eq(str![])
        .stderr_eq(str![[r#"
Error: 756ee31 isn't in the history the revert goes on. If it landed upstream, update the workspace first

Hint: Run `but pull` to update the workspace, then revert again

"#]]);

    // Pulling doesn't help with other refusals.
    env.but(format!("revert {landed} -b A --allow-merged"))
        .assert()
        .success();
    env.but(format!("revert {landed} -b A --allow-merged"))
        .assert()
        .failure()
        .stdout_eq(str![])
        .stderr_eq(str![[r#"
Error: Nothing to revert: 756ee31 has no changes left to undo

"#]]);
}

#[test]
fn hints_at_a_new_branch_when_the_target_is_based_on_older_history() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("landed-edit-two-stacks");
    env.setup_metadata(&["A", "B"]);
    env.but("unapply A").assert().success();
    env.invoke_bash("git branch old $(git commit-tree 'main~1^{tree}' -p main~1 -m old)");
    env.but("apply old").assert().success();

    let landed = env.invoke_git("rev-parse main");
    env.but(format!("revert {landed} -b old"))
        .assert()
        .failure()
        .stdout_eq(str![])
        .stderr_eq(str![[r#"
Error: 545e20e isn't in the history the revert goes on. If it landed upstream, update the workspace first

Hint: Use `--branch` to put the revert on a new branch

"#]]);
    env.but(format!("revert {landed} -b")).assert().success();
}

#[test]
fn json_output() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);

    env.but("revert 0dc3733 -b undo-m --json")
        .allow_json()
        .assert()
        .success()
        .stdout_eq(str![[r#"
{
  "commits": [
    {
      "sourceCommitId": "0dc37334a458df421bf67ea806103bf5004845dd",
      "newCommitId": "211bd7d4c4c9fccc4671b71325a3b6c3f4ab9a0a",
      "newChangeId": "psypqmtknlqolpsvpwxwlrqnrqyyyvzu"
    }
  ],
  "branch": "undo-m"
}

"#]])
        .stderr_eq(str![]);
}

#[test]
fn names_the_branch_that_a_revert_conflicts_with() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("landed-edit-two-stacks");
    env.setup_metadata(&["A", "B"]);
    let landed = env.invoke_git("rev-parse main");

    // Both change the file, though only A the same line.
    env.but(format!("revert {landed} -b"))
        .assert()
        .failure()
        .stdout_eq(str![])
        .stderr_eq(str![[r#"
Error: The revert conflicts with 'A' or 'B' in the workspace, in file

Hint: Both can't be applied at once. Run `but unapply <BRANCH>`, then revert again. With `--branch <BRANCH>` the revert goes on that branch instead, and lands only with it

"#]]);

    // The branch it goes on is never in its own way.
    for target in ["-b B", "-A B", "-A B~0"] {
        let target = target.replace("B~0", &env.invoke_git("rev-parse B"));
        env.but(format!("revert {landed} {target}"))
            .assert()
            .failure()
            .stdout_eq(str![])
            .stderr_eq(str![[r#"
Error: The revert conflicts with 'A' in the workspace, in file

Hint: Both can't be applied at once. Run `but unapply A`, then revert again. With `--branch A` the revert goes on that branch instead, and lands only with it

"#]]);
    }

    // On the branch itself the conflict can be resolved.
    env.but(format!("revert {landed} -b A"))
        .assert()
        .success()
        .stdout_eq(str![[r#"
Reverted 545e20e on branch 'A' with qkp

⚠ This operation left a commit conflicted:
  ● qkp [conflict] Revert "edit line 2"
Resolve with but resolve, or back out with but undo.

"#]]);
    env.but("undo").assert().success();

    // Without the branch there is no conflict.
    env.but("unapply A").assert().success();
    env.but(format!("revert {landed} -b"))
        .assert()
        .success()
        .stdout_eq(str![[r#"
Reverted 545e20e on new branch 'revert-545e20e' with qkp

"#]]);
    env.but("undo").assert().success();

    // A branch that renamed the file is in the way too.
    env.but("unapply B").assert().success();
    env.invoke_bash("mv file renamed");
    env.but("commit -b C -m rename").assert().success();
    env.but(format!("revert {landed} -b"))
        .assert()
        .failure()
        .stdout_eq(str![])
        .stderr_eq(str![[r#"
Error: The revert conflicts with 'C' in the workspace, in file

Hint: Both can't be applied at once. Run `but unapply C`, then revert again. With `--branch C` the revert goes on that branch instead, and lands only with it

"#]]);
}

#[test]
fn hints_at_the_order_of_commits_that_build_on_each_other() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("landed-edit-two-stacks");
    env.setup_metadata(&["A", "B"]);
    env.but("unapply A").assert().success();
    env.but("unapply B").assert().success();
    let (older, newer) = (
        env.invoke_git("rev-parse main~1"),
        env.invoke_git("rev-parse main"),
    );

    env.but(format!("revert {older} {newer} -b"))
        .assert()
        .success()
        .stdout_eq(str![[r#"
Reverted 6e7ebd5, 545e20e on new branch 'revert-6e7ebd5' with xwq, qkp

Hint: If these commits change the same lines, revert the newest first. To start over, run `but undo`

⚠ This operation left a commit conflicted:
  ● xwq [conflict] Revert "add file"
Resolve with but resolve, or back out with but undo.

"#]]);

    env.but("undo").assert().success();
    env.but(format!("revert {newer} {older} -b"))
        .assert()
        .success()
        .stdout_eq(str![[r#"
Reverted 545e20e, 6e7ebd5 on new branch 'revert-545e20e' with qkp, xwq

"#]]);
}

#[test]
fn copes_with_habits_from_git_revert() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);

    env.but("revert HEAD~1")
        .assert()
        .failure()
        .stdout_eq(str![])
        .stderr_eq(str![[r#"
Error: 'HEAD~1' is not a valid commit

Hint: Name each commit by its SHA, which `git log` shows, or by its CLI ID from `but status`

"#]]);

    // Without a tip to use `--no-edit` or to pass it after `--`.
    env.but("revert --no-commit 0dc3733")
        .assert()
        .failure()
        .stdout_eq(str![])
        .stderr_eq(str![[r#"
error: unexpected argument '--no-commit' found

Usage: but revert [OPTIONS] <SOURCES>...

For more information, try '--help'.

Examples:
  but revert <commit> -b <branch>   # revert on a branch (created if needed)
  but revert <commit> -b            # revert on a new branch with a generated name
  but revert <merge-commit> -b      # take back a whole merge, no mainline flag needed

"#]]);

    env.but("revert --no-edit 0dc3733")
        .assert()
        .success()
        .stdout_eq(str![[r#"
Reverted 0dc3733 on branch 'A' with psy

"#]]);
}

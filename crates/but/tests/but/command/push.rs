use snapbox::{IntoData as _, str};

use super::util::{
    add_worktree_with_commit, find_branch, sandbox_with_conflicted_commit, status_json,
};
use crate::utils::{CommandExt, Sandbox};

fn repo_with_unpushed_branch() -> Sandbox {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);

    let remote_git = env.app_data_dir().join("origin.git");
    let remote_git = remote_git.display();
    env.invoke_bash(format!(
        "rm -rf {remote_git} && git clone --bare . {remote_git} && (git remote get-url origin >/dev/null 2>&1 && git remote set-url origin {remote_git} || git remote add origin {remote_git})",
    ));

    env.but("branch new branchB").assert().success();
    env.but("apply branchB").assert().success();

    env.file("test-file.txt", "line 1\nline 2\nline 3\n");
    env.but("commit -m 'first commit' -b branchB")
        .assert()
        .success();

    env
}

/// [`repo_with_unpushed_branch()`] with a linked worktree on the new branch `wt`, with one
/// commit of its own, resting on the unpushed `branchB`.
fn repo_with_worktree_on_unpushed_branch() -> Sandbox {
    let env = repo_with_unpushed_branch();
    // Worktrees that predate the first read are adopted as archived.
    env.but("worktree list").assert().success();
    add_worktree_with_commit(&env, "wt", "branchB");
    env
}

#[test]
fn pushing_a_worktree_branch_pushes_what_it_rests_on_first() {
    let env = repo_with_worktree_on_unpushed_branch();

    env.but("push wt").assert().success().stdout_eq(str![[r#"

✓ Push completed successfully

  branchB -> origin/branchB ((new branch) -> 7566fe0)
  wt -> origin/wt ((new branch) -> 9da8421)

"#]]);
}

/// Until `aa-second` gets a commit, both branches are on the same one, and `aa-second` sorts first.
#[test]
fn pushing_a_worktree_branch_leaves_out_an_empty_one_started_on_it() {
    let env = repo_with_unpushed_branch();
    env.but("worktree new zz-first").assert().success();
    env.file("first.txt", "first\n");
    env.but("commit -m first -b zz-first").assert().success();
    env.but("worktree new aa-second -A zz-first")
        .assert()
        .success();
    // Both branches move along.
    env.file("more.txt", "more\n");
    env.but("amend -t zz-first").assert().success();

    env.but("push zz-first")
        .assert()
        .success()
        .stdout_eq(str![[r#"

✓ Push completed successfully

  zz-first -> origin/zz-first ((new branch) -> 30a5962)

"#]]);
}

#[test]
fn pushing_a_worktree_branch_leaves_out_the_one_below_that_caught_up_with_it() {
    let env = repo_with_unpushed_branch();
    let first = add_worktree_with_commit(&env, "zz-first", "main");
    env.but("worktree new aa-second -A zz-first")
        .assert()
        .success();
    env.file("second.txt", "second\n");
    env.but("commit -m second -b aa-second").assert().success();
    env.invoke_git(&format!("-C {} merge --ff-only aa-second", first.display()));

    env.but("push aa-second")
        .assert()
        .success()
        .stdout_eq(str![[r#"

✓ Push completed successfully

  aa-second -> origin/aa-second ((new branch) -> afea0e9)

"#]]);
}

#[test]
fn pushing_a_worktree_branch_leaves_out_another_started_on_the_same_commit() {
    let env = repo_with_unpushed_branch();
    env.invoke_bash(
        "git push -q origin $(git commit-tree -p main -m shared main^{tree}):refs/heads/feature && git fetch -q origin",
    );
    env.but("worktree new fix -A origin/feature")
        .assert()
        .success();
    env.but("reword fix -m zz-fix").assert().success();
    env.file("fix.txt", "fix\n");
    env.but("commit -m fix -b zz-fix").assert().success();
    let fix = env.invoke_git("rev-parse zz-fix");
    env.but(format!("uncommit {fix}")).assert().success();
    env.but("worktree new feature -A origin/feature")
        .assert()
        .success();

    env.but("push feature")
        .assert()
        .success()
        .stdout_eq(str![[r#"

✓ Push completed successfully


"#]]);
}

#[test]
fn pushing_an_empty_worktree_branch_leaves_out_the_target_it_was_started_on() {
    let env = repo_with_unpushed_branch();
    let main = env.app_data_dir().join("main-worktree");
    env.invoke_git(&format!("worktree add {} main", main.display()));
    env.invoke_git(&format!(
        "-C {} commit --allow-empty -m local",
        main.display()
    ));
    env.but("worktree new aa-second -A main").assert().success();

    env.but("push aa-second")
        .assert()
        .success()
        .stdout_eq(str![[r#"

✓ Push completed successfully

  aa-second -> origin/aa-second ((new branch) -> af148ae)

"#]]);
}

#[test]
fn push_accepts_force_but_not_force_with_lease() {
    let env = repo_with_unpushed_branch();

    // It would promise a check that isn't made by default.
    env.but("push branchB --force-with-lease")
        .assert()
        .failure()
        .stderr_eq(str![[r#"
error: unexpected argument '--force-with-lease' found
...
"#]]);

    env.but("push branchB --force")
        .assert()
        .success()
        .stdout_eq(str![[r#"

✓ Push completed successfully

  branchB -> origin/branchB ((new branch) -> 7566fe0)

"#]]);
}

#[test]
fn bare_push_includes_worktree_lanes() {
    let env = repo_with_worktree_on_unpushed_branch();

    // Stacks push before worktrees, so `wt` finds `branchB` already current.
    env.but("push").assert().success().stdout_eq(str![[r#"

✓ Successfully pushed 3 commits

  branchB -> origin/branchB ((new branch) -> 7566fe0)
  A -> origin/A ((new branch) -> 9477ae7)
  wt -> origin/wt ((new branch) -> 9da8421)

"#]]);
}

fn shell_quote_path(path: &std::path::Path) -> String {
    shell_words::quote(&path.display().to_string()).into_owned()
}

fn repo_with_unpushed_single_branch() -> (Sandbox, std::path::PathBuf) {
    let env = Sandbox::open_with_default_settings("one-fork");

    let remote = env.app_data_dir().join("origin with spaces.git");
    let remote_arg = shell_quote_path(&remote);
    env.invoke_bash(format!(
        "git clone -q --bare . {remote_arg} && git remote set-url origin {remote_arg}",
    ));

    env.file("unpushed.txt", "content\n");
    env.but("commit -m 'unpushed work'").assert().success();

    (env, remote)
}

fn assert_single_branch_status_before_push(env: &Sandbox) {
    env.but("status")
        .assert()
        .success()
        .stderr_eq(str![])
        .stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ ma [main] [HEAD]
┊●   pxt unpushed work
┊●   nmy M (no changes)
├╯
┊
┴ e31e6ca (common base, origin/main) 2000-01-02 add init

Hint: run `but help` for all commands

"#]]);
}

fn assert_single_branch_status_after_push(env: &Sandbox) {
    env.but("status")
        .assert()
        .success()
        .stderr_eq(str![])
        .stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ ma [main] [HEAD] (merged upstream)
┊●   pxt unpushed work
┊●   nmy M (no changes)
├╯
┊
┊● d781bd0 (main, upstream: origin/main) 2 new commits
├╯ e31e6ca (common base) 2000-01-02 add init

Hint: origin/main moved ahead; run `but pull` to update the workspace
Hint: branches marked `(merged upstream)` have landed; run `but pull` to remove them, or start new work on another branch

"#]]);
}

fn configure_other_tracking_remote(env: &Sandbox) -> std::path::PathBuf {
    let remote_base = env.invoke_git("rev-parse refs/heads/branchB^");
    let other = env.app_data_dir().join("other.git");
    env.invoke_bash(format!(
        "rm -rf {other} && git clone -q --bare . {other} && \
         git remote add other {other} && \
         git config branch.branchB.remote other && \
         git config branch.branchB.merge refs/heads/branchB && \
         git --git-dir={other} update-ref refs/heads/branchB {remote_base} && \
         git update-ref refs/remotes/other/branchB {remote_base}",
        other = other.display(),
    ));
    other
}

#[test]
fn pushes_an_explicit_checked_out_branch_in_single_branch_mode() {
    let (env, remote) = repo_with_unpushed_single_branch();
    let local_tip = env.invoke_git("rev-parse main");
    assert_single_branch_status_before_push(&env);

    env.but("push main").assert().success();
    assert_single_branch_status_after_push(&env);

    assert_eq!(
        env.invoke_git(&format!(
            "--git-dir={} rev-parse refs/heads/main",
            shell_quote_path(&remote)
        )),
        local_tip,
        "explicit push should update the checked-out branch on the remote"
    );
    assert!(
        env.open_repo()
            .try_find_reference(but_core::WORKSPACE_REF_NAME)
            .unwrap()
            .is_none(),
        "pushing must not create a managed workspace"
    );
}

#[test]
fn bare_push_pushes_the_checked_out_branch_in_single_branch_mode() {
    let (env, remote) = repo_with_unpushed_single_branch();
    let local_tip = env.invoke_git("rev-parse main");
    assert_single_branch_status_before_push(&env);

    env.but("push").assert().success();
    assert_single_branch_status_after_push(&env);

    assert_eq!(
        env.invoke_git(&format!(
            "--git-dir={} rev-parse refs/heads/main",
            shell_quote_path(&remote)
        )),
        local_tip,
        "bare push should select and update the checked-out branch"
    );
    assert!(
        env.open_repo()
            .try_find_reference(but_core::WORKSPACE_REF_NAME)
            .unwrap()
            .is_none(),
        "pushing must not create a managed workspace"
    );
}

/// An unreachable remote that is not the target's must not block a dry-run push:
/// `fetch_from_remotes` only fails when the target's own fetch remote failed.
#[test]
fn push_dry_run_ignores_unreachable_unrelated_remote() {
    let env = repo_with_unpushed_branch();
    env.invoke_git("remote add broken /nonexistent/path/broken.git");

    env.but("push --dry-run branchB").assert().success();
}

#[test]
fn push_shows_gits_reason_when_the_remote_is_unreachable() {
    let env = repo_with_unpushed_branch();
    env.invoke_git("remote set-url origin /nonexistent/path/origin.git");

    env.but("push branchB").assert().failure().stderr_eq(str![[r#"
Error: fatal: '/nonexistent/path/origin.git' does not appear to be a git repository
fatal: Could not read from remote repository.

Please make sure you have the correct access rights
and the repository exists.

Hint: Check the remote's URL with `git remote -v`, your network connection and your credentials, then retry

"#]]);

    // A bare push lists what failed per branch, so the reason and the hint have to be there.
    env.but("push").assert().failure().stdout_eq(str![[r#"


✗ Failed to push 2 branches:
    branchB - fatal: '/nonexistent/path/origin.git' does not appear to be a git repository
fatal: Could not read from remote repository.

Please make sure you have the correct access rights
and the repository exists.

Hint: Check the remote's URL with `git remote -v`, your network connection and your credentials, then retry
    A - fatal: '/nonexistent/path/origin.git' does not appear to be a git repository
fatal: Could not read from remote repository.

Please make sure you have the correct access rights
and the repository exists.

Hint: Check the remote's URL with `git remote -v`, your network connection and your credentials, then retry

"#]]).stderr_eq(str![[r#"
Error: failed to push 2 of 2 branches

"#]]);
}

#[test]
fn push_says_why_the_remote_refused() {
    let env = repo_with_unpushed_branch();
    let hook = env.app_data_dir().join("origin.git/hooks/pre-receive");
    let hook = hook.display();
    env.invoke_bash(format!(
        "mkdir -p \"$(dirname {hook})\" \
         && printf '#!/bin/sh\\necho \"branch names need a ticket\" >&2; exit 1\\n' > {hook} \
         && chmod +x {hook}",
    ));

    env.but("push branchB")
        .assert()
        .failure()
        .stderr_eq(str![[r#"
Error: The remote refused the push:
remote: branch names need a ticket
! [remote rejected] [..] -> branchB (pre-receive hook declined)

Hint: Fix what the remote reports, then retry. After a race with another push or a server error, retrying may be enough

"#]]);
}

/// Git reached the remote and can't write the refs it fetched, because `origin/blocked` is in the
/// way of `origin/blocked/ref`. The remote isn't at fault, so this stays an internal error.
#[test]
fn a_fetch_that_cannot_write_its_refs_stays_an_internal_error() {
    let env = repo_with_unpushed_branch();
    let remote_git = env.app_data_dir().join("origin.git");
    env.invoke_git(&format!(
        "-C {} branch blocked/ref main",
        remote_git.display()
    ));
    env.invoke_git("update-ref refs/remotes/origin/blocked HEAD");

    env.but("push --dry-run branchB")
        .assert()
        .failure()
        .stderr_eq(str![[r#"
Error: fetching remote `origin` failed

Caused by:
    0: backend error: git command exited with non-zero exit code 1:
...
"#]]);
}

#[test]
fn push_dry_run_of_a_stacked_branch_lists_the_branches_beneath_it() {
    let env = repo_with_unpushed_branch();
    env.but("branch new branchC --above branchB")
        .assert()
        .success();
    env.file("on-top.txt", "content\n");
    env.but("commit -m 'on top' -b branchC").assert().success();

    // Pushing branchC pushes the unpushed branchB beneath it too, so the preview lists both.
    env.but("push --dry-run branchC")
        .assert()
        .success()
        .stdout_eq(str![[r#"

Dry run: Showing what would be pushed

Stack: branchC (2 branches)

┌─ Branch: branchC ↑ (on top of branchB)
│   → Would push to: origin/branchC
│   Commits: 1 unpushed commit
│ 
│     16a3787 on top
│
└─ Branch: branchB
    → Would push to: origin/branchB
    Commits: 1 unpushed commit
  
      7566fe0 first commit


Summary: Would push 2 commits across 2 branches

Run without --dry-run to push these changes.

"#]]);
    env.but("push branchC")
        .assert()
        .success()
        .stdout_eq(str![[r#"

✓ Push completed successfully

  branchB -> origin/branchB ((new branch) -> 7566fe0)
  branchC -> origin/branchC ((new branch) -> 16a3787)

"#]]);
}

#[test]
fn push_dry_run_json_reports_remote_and_remote_ref() {
    let env = repo_with_unpushed_branch();
    configure_other_tracking_remote(&env);

    let output = env
        .but("push --dry-run --json branchB")
        .allow_json()
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "push --dry-run --json branchB failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let branches = json["branches"]
        .as_array()
        .unwrap_or_else(|| panic!("expected branches array in JSON output: {json:#}"));
    assert!(
        !branches.is_empty(),
        "expected at least one branch in dry-run JSON output: {json:#}"
    );
    let branch = &branches[0];

    assert_eq!(branch["branchName"], "branchB");
    assert_eq!(branch["remote"], "other");
    let remote_ref = if let Some(remote_ref) = branch["remoteRef"].as_str() {
        remote_ref.to_owned()
    } else {
        let bytes = branch["remoteRef"]
            .as_array()
            .expect("expected remoteRef to serialize as a string or byte array")
            .iter()
            .map(|byte| {
                byte.as_u64()
                    .and_then(|value| u8::try_from(value).ok())
                    .expect("remoteRef bytes should be valid u8 values")
            })
            .collect();
        String::from_utf8(bytes).unwrap()
    };
    assert_eq!(remote_ref, "refs/remotes/other/branchB");
}

#[test]
fn push_dry_run_agent_reports_human_summary() {
    let env = repo_with_unpushed_branch();

    let output = env
        .but("push --dry-run branchB")
        .as_agent()
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "push --dry-run branchB failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("Dry run:") && stdout.contains("Run without --dry-run"),
        "agent dry-run push should print the human summary, got: {stdout}"
    );
    assert!(
        output.stderr.is_empty(),
        "agent dry-run push should not print progress, got: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn push_uses_tracking_remote_when_branch_tracks_another_remote() {
    let env = repo_with_unpushed_branch();
    let local_tip = env.invoke_git("rev-parse refs/heads/branchB");
    let other = configure_other_tracking_remote(&env);

    env.but("push branchB").assert().success();

    assert_eq!(
        env.invoke_git(&format!(
            "--git-dir={} rev-parse refs/heads/branchB",
            other.display()
        )),
        local_tip,
        "push should update the branch's tracking remote"
    );
}

#[test]
fn push_makes_the_pushed_branch_the_upstream() {
    let env = repo_with_unpushed_branch();

    env.but("push branchB").assert().success();

    assert_eq!(
        env.invoke_git("rev-parse --abbrev-ref branchB@{upstream}"),
        "origin/branchB",
        "a first push tracks the remote branch, as `git push -u` does"
    );
}

#[test]
fn push_keeps_an_upstream_already_configured() {
    let env = repo_with_unpushed_branch();
    configure_other_tracking_remote(&env);

    env.but("push branchB").assert().success();

    assert_eq!(
        env.invoke_git("rev-parse --abbrev-ref branchB@{upstream}"),
        "other/branchB",
        "the user's own upstream stays"
    );
}

#[test]
fn push_refuses_conflicted_commits() {
    let env = sandbox_with_conflicted_commit();

    // The refusal is bad input: only that prints a hint, and it names the commit to start with.
    // A dry run gives the same refusal. `origin` is this repository, so the dry run's fetch
    // makes `A` look pushed, and the refusal can't depend on `A` having something to preview.
    for command in ["push A", "push A --dry-run", "push --json A --dry-run"] {
        env.but(command)
            .assert()
            .failure()
            .stdout_eq(str![])
            .stderr_eq(str![[r#"
Error: Cannot push branch 'A': the push would include 1 conflicted commit.
Conflicted commits: nyo

Hint: Start resolving with `but resolve conflicts nyo`, then push again

"#]]);
    }
    env.but("resolve conflicts nyo").assert().success();
}

/// [`sandbox_with_conflicted_commit()`] with a remote that lacks `A`. The fixture's own `origin`
/// is this repository, so a fetch would make `A` look pushed.
fn conflicted_commit_with_real_remote() -> Sandbox {
    let env = sandbox_with_conflicted_commit();
    let remote = env.app_data_dir().join("origin.git");
    env.invoke_bash(format!(
        "git clone -q --bare . {remote} && \
         git --git-dir={remote} update-ref -d refs/heads/A && \
         git remote set-url origin {remote}",
        remote = remote.display(),
    ));
    env
}

/// Three branches a bare push treats differently: `B`, stacked on the conflicted `A`, and the
/// clean `clean` in its own lane.
fn repo_with_conflicted_stack_and_clean_lane() -> Sandbox {
    let env = conflicted_commit_with_real_remote();
    env.but("branch new B --above A").assert().success();
    env.file("on-top.txt", "content\n");
    env.but("commit -b B -m 'work on top'").assert().success();
    env.but("branch new clean").assert().success();
    env.file("clean.txt", "content\n");
    env.but("commit -b clean -m 'clean work'")
        .assert()
        .success();
    env
}

#[test]
fn bare_push_dry_run_reports_refused_lanes_beside_clean_ones() {
    let env = repo_with_conflicted_stack_and_clean_lane();

    // The real push refuses `B`, which takes `A` with it, and still pushes `clean`.
    env.but("push --dry-run")
        .assert()
        .failure()
        .stdout_eq(str![[r#"

Dry run: Showing what would be pushed

Stack: B (2 branches)

┌─ Branch: B ↑ (on top of A)
│   → Would not push to: origin/B
│   Commits: 1 unpushed commit
│ 
│     2b888dc work on top

│   ⚠ Cannot push branch 'B': the push would include 1 conflicted commit.
│     Conflicted commits: nyo
│     
│     Hint: Start resolving with `but resolve conflicts nyo`, then push again
│
└─ Branch: A
    → Would not push to: origin/A
    Commits: 1 unpushed commit

    ⚠ Would not be pushed, because the push of 'B' would be refused.

    ⚡ Force push required


   Branch: clean
    → Would push to: origin/clean
    Commits: 1 unpushed commit

      13cfef2 clean work


"#]])
        .stderr_eq(str![[r#"
Error: would refuse to push 1 of 2 branches

"#]]);
    // A row without a `warning` is a branch that would really be pushed.
    env.but("push --json --dry-run")
        .assert()
        .failure()
        .stdout_eq(str![[r#"
{
  "branches": [
    {
      "branchName": "A",
...
      "warning": "Would not be pushed, because the push of 'B' would be refused."
    },
    {
      "branchName": "B",
...
      "warning": "Cannot push branch 'B': the push would include 1 conflicted commit.[..]then push again",
      "stackedOn": "A"
    },
    {
      "branchName": "clean",
...
      "requiresForce": false
    }
  ]
}

"#]]);
    env.but("push").assert().failure().stdout_eq(str![[r#"

✓ Successfully pushed 1 commit

  clean -> origin/clean ((new branch) -> 13cfef2)

✗ Failed to push 1 branch:
    B - Cannot push branch 'B': the push would include 1 conflicted commit.
Conflicted commits: nyo

Hint: Start resolving with `but resolve conflicts nyo`, then push again

"#]]);
}

#[test]
fn bare_push_dry_run_lists_a_branch_that_goes_out_through_a_clean_worktree() {
    let env = conflicted_commit_with_real_remote();
    env.but("branch new lower --below A").assert().success();
    env.file("lower.txt", "content\n");
    env.but("commit -b lower -m 'lower work'")
        .assert()
        .success();
    env.but("worktree list").assert().success();
    add_worktree_with_commit(&env, "W", "lower");

    // The push of `A` is refused, but `W` rests on `lower` and takes it along.
    env.but("push --dry-run")
        .assert()
        .failure()
        .stdout_eq(str![[r#"

Dry run: Showing what would be pushed

Stack: A (2 branches)

┌─ Branch: A ↑ (on top of lower)
│   → Would not push to: origin/A
│   Commits: 1 unpushed commit

│   ⚠ Cannot push branch 'A': the push would include 1 conflicted commit.
│     Conflicted commits: nyo
│     
│     Hint: Start resolving with `but resolve conflicts nyo`, then push again

│   ⚡ Force push required
│
└─ Branch: lower
    → Would push to: origin/lower
    Commits: 1 unpushed commit
  
      9883b65 lower work


   Branch: W
    → Would push to: origin/W
    Commits: 1 unpushed commit

      fc68cee add W


"#]]);
    env.but("push").assert().failure().stdout_eq(str![[r#"

✓ Successfully pushed 1 commit

  lower -> origin/lower ((new branch) -> 9883b65)
  W -> origin/W ((new branch) -> fc68cee)

✗ Failed to push 1 branch:
    A - Cannot push branch 'A': the push would include 1 conflicted commit.
Conflicted commits: nyo

Hint: Start resolving with `but resolve conflicts nyo`, then push again

"#]]);
}

#[test]
fn push_of_several_conflicted_commits_starts_resolving_at_the_oldest() {
    let env = Sandbox::init_scenario_with_target_and_default_settings(
        "pull-conflicts-in-both-branches-of-stack",
    );
    env.setup_metadata_at_target(&["A"], "main");
    env.but("pull").assert().success();

    // Commits list newest first, and resolving a commit rebases those above it.
    env.but("push A").assert().failure().stderr_eq(str![[r#"
Error: Cannot push branch 'A': the push would include 2 conflicted commits.
Conflicted commits: wmr, trk

Hint: Start resolving with `but resolve conflicts trk`, then push again

"#]]);
}

#[test]
fn push_hint_for_conflicted_commits_works_with_a_branch_checked_out() {
    let env = Sandbox::open_scenario_with_target_and_default_settings(
        "single-branch-conflict-in-bottom-commit",
    );
    env.but("pull").assert().success();

    // `but resolve <commit>` refuses while a branch is checked out, so the hint can't name it.
    env.but("push A").assert().failure().stderr_eq(str![[r#"
Error: Cannot push branch 'A': the push would include 1 conflicted commit.
Conflicted commits: rou

Hint: Start resolving with `but resolve conflicts rou`, then push again

"#]]);
    env.but("resolve conflicts rou").assert().success();
}

#[test]
fn bare_push_reports_a_conflict_refusal_with_its_hint() {
    let env = sandbox_with_conflicted_commit();

    // An internal error reaches `main`, which prints a backtrace with this set. Bad input exits first.
    env.but("push")
        .env("RUST_BACKTRACE", "1")
        .assert()
        .failure()
        .stdout_eq(str![[r#"


✗ Failed to push 1 branch:
    A - Cannot push branch 'A': the push would include 1 conflicted commit.
Conflicted commits: nyo

Hint: Start resolving with `but resolve conflicts nyo`, then push again

"#]])
        .stderr_eq(str![[r#"
Error: failed to push 1 of 1 branch

"#]]);
    env.but("push --json")
        .assert()
        .failure()
        .stdout_eq(str![[r#"
{
  "pushed": [],
  "failed": [
    {
      "branchName": "A",
      "error": "Cannot push branch 'A': the push would include 1 conflicted commit.\nConflicted commits: nyo\n\nHint: Start resolving with `but resolve conflicts nyo`, then push again"
    }
  ]
}

"#]].raw());
}

#[test]
fn push_of_something_that_is_not_an_applied_branch_is_bad_input() {
    let env = repo_with_unpushed_branch();

    // Only bad input prints a hint. A dry run resolves the name the same way.
    for command in ["push nosuch", "push nosuch --dry-run"] {
        env.but(command).assert().failure().stderr_eq(str![[r#"
Error: Branch 'nosuch' not found. Available branches:
  - A
  - branchB

Hint: If 'nosuch' exists but isn't applied, run `but apply nosuch` first

"#]]);
    }
    let status = status_json(&env);
    let commit = find_branch(&status, "branchB")["commits"][0]["cliId"]
        .as_str()
        .expect("branchB has a commit");
    env.but(format!("push {commit}"))
        .assert()
        .failure()
        .stderr_eq(str![[r#"
Error: Expected branch identifier, got a commit.

Hint: Use a branch name from `but status`

"#]]);
}

#[test]
fn push_all_exits_nonzero_when_push_fails() {
    let env = repo_with_unpushed_branch();

    // Reject every push via a pre-push hook, then push without a branch
    // argument: the non-interactive push-all path must surface the failure
    // in the exit code, not just in the printed summary.
    env.invoke_bash(
        "mkdir -p .githooks \
         && printf '#!/bin/sh\\necho PRE-PUSH DENY; exit 1\\n' > .githooks/pre-push \
         && chmod +x .githooks/pre-push \
         && git config core.hooksPath .githooks",
    );

    // Counts are wildcarded: the claim is the non-zero exit on failure, not
    // how many candidates this fixture happens to produce.
    env.but("push").assert().failure().stderr_eq(str![[r#"
Error: failed to push [..] of [..] branches

"#]]);

    env.but("push branchB")
        .assert()
        .failure()
        .stderr_eq(str![[r#"
Error: pre-push hook failed:
PRE-PUSH DENY

Hint: Fix what the hook reports, then retry, or skip the hook with `--no-hooks`

"#]]);
    env.but("push branchB --no-hooks").assert().success();
}

#[test]
fn push_refuses_conflicted_commits_on_ancestors() {
    let env = sandbox_with_conflicted_commit();

    // Stack a clean branch on top of the conflicted one.
    env.but("branch new B --above A").assert().success();
    env.file("on-top.txt", "content\n");
    env.but("commit -b B -m 'work on top'").assert().success();

    // Pushing B also pushes its ancestor A, so A's conflicted commit must
    // refuse the push even though B itself is clean.
    env.but("push B").assert().failure().stderr_eq(str![[r#"
Error: Cannot push branch 'B': the push would include 1 conflicted commit.
Conflicted commits: [..]

Hint: Start resolving with `but resolve conflicts [..]`, then push again

"#]]);
}

#[test]
fn push_refuses_conflicted_commits_in_anonymous_segments_beneath_a_worktree() {
    let env = sandbox_with_conflicted_commit();
    env.but("worktree list").assert().success();
    add_worktree_with_commit(&env, "W", "A");
    env.invoke_git("update-ref refs/heads/A A~1");

    // No branch names the conflicted commit, so a dry run needs the push's whole scope too.
    for command in ["push W", "push W --dry-run"] {
        env.but(command).assert().failure().stderr_eq(str![[r#"
Error: Cannot push branch 'W': the push would include 1 conflicted commit.
Conflicted commits: [..]

Hint: Start resolving with `but resolve conflicts [..]`, then push again

"#]]);
    }
}

#[test]
fn push_rejects_merged_upstream_branch() {
    let env =
        Sandbox::init_scenario_with_target_and_default_settings("upstream-integrated-with-updates");
    env.setup_metadata_at_target(&["A", "B"], "refs/heads/base");

    // Branch A's content already landed on origin/main; pushing it would
    // publish finished work to a branch nobody needs anymore.
    env.but("push A")
        .env("NO_BG_TASKS", "1")
        .assert()
        .failure()
        .stdout_eq(snapbox::str![])
        .stderr_eq(snapbox::str![[r#"
Error: Branch 'A' is merged upstream

Hint: Most likely you want `but pull`, which updates the workspace and removes landed work. In rare cases `--allow-merged` can bypass this check

"#]]);

    // A dry run fetches, and this fixture's own `origin` doesn't exist.
    env.invoke_git("remote set-url origin .");
    env.but("push A --dry-run")
        .env("NO_BG_TASKS", "1")
        .assert()
        .failure()
        .stdout_eq(snapbox::str![])
        .stderr_eq(snapbox::str![[r#"
Error: Branch 'A' is merged upstream

Hint: Most likely you want `but pull`, which updates the workspace and removes landed work. In rare cases `--allow-merged` can bypass this check

"#]]);
    env.but("push A --dry-run --allow-merged")
        .env("NO_BG_TASKS", "1")
        .assert()
        .success();
}

#[test]
fn push_gives_decent_error_without_remote() {
    let env = Sandbox::empty();
    env.but("init --commit").assert().success();

    env.but("commit -m 'new commit'").assert().success();

    env.but("push")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: No push remote configured

"#]]);

    env.but("switch --workspace").assert().success();

    env.but("push")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: No push remote configured

"#]]);
}

/// A clone of an empty repository with a first commit on `main`.
pub(super) fn clone_of_empty_repo_with_commit() -> Sandbox {
    let env = Sandbox::empty();
    let remote = shell_quote_path(&env.app_data_dir().join("empty.git"));
    env.invoke_bash(format!(
        "git init -q --bare -b main {remote} && git clone -q {remote} . 2>/dev/null"
    ));
    env.file("first.txt", "content\n");
    env.but("commit -m first").assert().success();
    env
}

/// Make a commit without parents the remote's `main`, with `file` in it.
pub(super) fn put_unrelated_main_on_remote(env: &Sandbox, file: &str) {
    env.invoke_bash(format!(
        r#"cd "$(git remote get-url origin)"
        blob=$(echo theirs | git hash-object -w --stdin)
        tree=$(printf '100644 blob %s\t{file}\n' "$blob" | git mktree)
        git update-ref refs/heads/main "$(git commit-tree -m theirs "$tree")""#
    ));
}

#[test]
fn bare_push_publishes_the_target_branch_to_an_empty_remote() {
    let env = clone_of_empty_repo_with_commit();

    env.but("push --dry-run")
        .assert()
        .success()
        .stdout_eq(str![[r#"

Dry run: Showing what would be pushed


   Branch: main
    → Would push to: origin/main
    Commits: 1 unpushed commit

      [..] first


Summary: Would push 1 commit across 1 branch

Run without --dry-run to push these changes.

"#]]);
    env.but("push --json")
        .assert()
        .success()
        .stdout_eq(str![[r#"
{
  "pushed": [
    {
      "remote": "origin",
      "branchToRemote": [
        [
          "main",
          "refs/remotes/origin/main",
          "main"
        ]
      ],
...
  "failed": []
}

"#]]);
    env.but("push").assert().success().stdout_eq(str![[r#"
No branches have unpushed commits.

"#]]);

    // Naming it again must not suggest `but apply main`, which refuses the target branch too.
    env.but("push main").assert().failure().stderr_eq(str![[r#"
Error: Cannot push 'main': it is the workspace target branch.

Hint: Push a feature branch instead, or merge one into 'main' with `but merge <branch>`

"#]]);
}

#[test]
fn bare_push_to_an_empty_remote_sends_the_target_branch_first() {
    for main_in_worktree in [false, true] {
        let env = clone_of_empty_repo_with_commit();
        env.file("second.txt", "content\n");
        env.but("commit -b feature -m second").assert().success();
        if main_in_worktree {
            env.invoke_git("worktree add -q .git/main-worktree main");
            env.invoke_git("-C .git/main-worktree merge -q --ff-only feature");
        }

        env.but("push").assert().success().stdout_eq(str![[r#"

✓ Successfully pushed [..] commits

  main -> origin/main ((new branch) -> [..])
  feature -> origin/feature ((new branch) -> [..])

"#]]);
    }
}

#[test]
fn a_target_branch_missing_on_a_remote_with_branches_is_only_pushed_by_name() {
    let env = clone_of_empty_repo_with_commit();
    env.file("second.txt", "content\n");
    env.but("commit -b feature -m second").assert().success();
    env.but("push feature").assert().success();

    // Someone may have renamed the branch on the remote, so this doesn't bring it back unasked.
    for command in ["push", "push --dry-run"] {
        env.but(command).assert().success().stdout_eq(str![[r#"
No branches have unpushed commits.

"#]]);
    }
    env.but("push main").assert().success().stdout_eq(str![[r#"

✓ Push completed successfully

  main -> origin/main ((new branch) -> [..])

"#]]);
}

#[test]
fn publishing_the_target_branch_never_replaces_one_on_the_remote() {
    let env = clone_of_empty_repo_with_commit();
    put_unrelated_main_on_remote(&env, "theirs.txt");

    let refusal = str![[r#"
Error: 'origin/main' has commits that 'main' doesn't.

Hint: To put your commits on top of them, run `but switch main`, then `but pull`, then push again

"#]];
    env.but("push main")
        .assert()
        .failure()
        .stderr_eq(refusal.clone());

    // The second commit puts the branch in a lane, whose pushes are otherwise forced.
    env.but("switch main").assert().success();
    env.invoke_git("commit -q --allow-empty -m second");
    env.but("push main").assert().failure().stderr_eq(refusal);

    env.but("switch main").assert().success();
    env.but("pull").assert().success();
    env.but("push").assert().success();
    assert_eq!(
        env.invoke_git("log --format=%s origin/main"),
        "second\nfirst\ntheirs",
        "the commit that was on the remote first is still there"
    );
}

/// Move the remote's target branch to a new commit on top of it, as when a teammate pushes.
fn push_theirs(env: &Sandbox) {
    env.invoke_bash(
        r#"cd "$(git config remote.origin.url)"
        git update-ref refs/heads/main "$(git commit-tree -m theirs -p main main^{tree})""#,
    );
}

fn target_push_refusal() -> &'static str {
    "Error: 'origin/main' has commits that 'main' doesn't.\n\n\
     Hint: To put your commits on top of them, run `but pull`, then push again. \
     To replace them, push with `-s`\n"
}

#[test]
fn pushing_the_target_branch_never_replaces_commits_it_never_had() {
    let env = clone_of_empty_repo_with_commit();
    env.but("push").assert().success();
    env.invoke_git("commit -q --allow-empty -m second");
    env.but("commit --empty -b feature -m third")
        .assert()
        .success();
    push_theirs(&env);

    // The branch is stacked on the target branch, which goes out first.
    for fetched in [false, true] {
        if fetched {
            env.invoke_git("fetch -q");
        }
        env.but("push feature")
            .assert()
            .failure()
            .stderr_eq(target_push_refusal());
    }
    env.but("pull").assert().success();
    env.but("undo").assert().success();
    env.but("push feature")
        .assert()
        .failure()
        .stderr_eq(target_push_refusal());
    env.but("pull").assert().success();
    env.but("push").assert().success();
    assert_eq!(
        env.invoke_git("log --format=%s origin/main"),
        "second\ntheirs\nfirst"
    );

    // Rewriting what is on the remote needs no pull, unless there's more by now.
    env.but("switch main").assert().success();
    env.invoke_git("commit -q --amend --allow-empty -m amended");
    env.but("push main").assert().success();
    env.invoke_git("commit -q --amend --allow-empty -m again");
    push_theirs(&env);
    env.but("push main")
        .assert()
        .failure()
        .stderr_eq(target_push_refusal());

    env.but("push main --skip-force-push-protection")
        .assert()
        .success();
    assert_eq!(
        env.invoke_git("log --format=%s origin/main"),
        "again\ntheirs\nfirst"
    );

    // What the branch had isn't the same as what it once pointed to.
    for _ in 0..2 {
        push_theirs(&env);
    }
    env.invoke_git("fetch -q");
    env.invoke_git("reset -q --hard origin/main");
    env.invoke_git("reset -q --hard origin/main~2");
    env.invoke_git("commit -q --allow-empty -m rewritten");
    env.invoke_bash(
        r#"git --git-dir "$(git config remote.origin.url)" update-ref refs/heads/main main~1"#,
    );
    env.but("push main")
        .assert()
        .failure()
        .stderr_eq(target_push_refusal());
}

/// A clone with `feature` pushed, which adds `mine.txt`.
fn repo_with_pushed_feature() -> Sandbox {
    let env = clone_of_empty_repo_with_commit();
    env.file("mine.txt", "mine\n");
    env.but("commit -b feature -m mine").assert().success();
    env.but("push").assert().success();
    env
}

/// Add a commit that writes the file `name` to `branch` on the remote, as when a teammate pushes,
/// and return its short ID.
fn commit_on_remote(env: &Sandbox, branch: &str, name: &str) -> String {
    env.invoke_bash(format!(
        r#"cd "$(git config remote.origin.url)" && export GIT_INDEX_FILE=theirs.index
        git read-tree {branch}
        git update-index --add --cacheinfo "100644,$(git rev-parse {branch} | git hash-object -w --stdin),{name}"
        git update-ref refs/heads/{branch} "$(git commit-tree -m {name} -p {branch} "$(git write-tree)")""#,
    ));
    remote_log(env, branch, "%h")[..7].to_owned()
}

fn remote_log(env: &Sandbox, branch: &str, format: &str) -> String {
    let remote = env.invoke_git("config remote.origin.url");
    env.invoke_git(&format!(
        "--git-dir {remote} log --format={format} {branch}"
    ))
}

fn refusal_naming(theirs: &str) -> String {
    format!(
        "Error: 'origin/feature' has commits that 'feature' doesn't:\n  \
         {theirs} theirs.txt\n\n\
         Hint: To keep them, run `but pick {theirs} -b feature`, then try again. If you don't want \
         them, run `but push feature -s`\n"
    )
}

/// Amend `feature` by changing the file it adds.
fn amend_feature(env: &Sandbox, content: &str) {
    env.file("mine.txt", format!("{content}\n"));
    env.but("amend -t feature mine.txt").assert().success();
}

#[test]
fn a_push_never_replaces_commits_the_branch_never_had() {
    for fetched in [false, true] {
        let env = repo_with_pushed_feature();
        let theirs = commit_on_remote(&env, "feature", "theirs.txt");
        if fetched {
            env.invoke_git("fetch -q");
        }
        amend_feature(&env, "amended");
        env.but("push feature")
            .assert()
            .failure()
            .stderr_eq(refusal_naming(&theirs));
        env.but(format!("pick {theirs} -b feature"))
            .assert()
            .success();
        env.but("push feature").assert().success();
        assert_eq!(remote_log(&env, "feature", "%s"), "theirs.txt\nmine\nfirst");
    }
}

/// The branch's reflog is gone then, but not the one of `origin/feature`.
#[test]
fn a_rewritten_branch_goes_out_after_it_was_deleted_and_restored() {
    for prepare in [
        "true",
        // As in a clone with `--depth 1` or `--single-branch`.
        "git config remote.origin.fetch +refs/heads/main:refs/remotes/origin/main
         git update-ref -d refs/remotes/origin/feature",
        "git config core.logAllRefUpdates false && rm .git/logs/refs/{heads,remotes/origin}/feature",
    ] {
        let env = repo_with_pushed_feature();
        env.invoke_bash(prepare);
        for content in ["amended", "again"] {
            amend_feature(&env, content);
            env.but("branch delete feature").assert().success();
            env.but("undo").assert().success();
            env.but("push feature").assert().success();
        }

        let theirs = commit_on_remote(&env, "feature", "theirs.txt");
        amend_feature(&env, "once more");
        env.but("branch delete feature").assert().success();
        env.but("undo").assert().success();
        env.but("push feature")
            .assert()
            .failure()
            .stderr_eq(refusal_naming(&theirs));
    }
}

#[test]
fn commits_brought_in_from_the_remote_can_change_before_the_push() {
    let env = repo_with_pushed_feature();
    let theirs = ["theirs.txt"; 2].map(|name| commit_on_remote(&env, "feature", name));
    env.invoke_git("fetch -q");
    env.but(format!("pick {} -b feature", theirs.join(" ")))
        .assert()
        .success();
    env.file("theirs.txt", "changed\n");
    env.but("amend -t feature theirs.txt").assert().success();
    env.but("push feature").assert().success();
    assert_eq!(
        remote_log(&env, "feature", "%s"),
        "theirs.txt\ntheirs.txt\nmine\nfirst"
    );
}

#[test]
fn force_push_protection_keeps_commits_without_changes_too() {
    let env = repo_with_pushed_feature();
    env.invoke_bash(
        r#"cd "$(git config remote.origin.url)"
        git update-ref refs/heads/feature \
            "$(git commit-tree -m theirs.txt -p feature "feature^{tree}")""#,
    );
    let theirs = remote_log(&env, "feature", "%h")[..7].to_owned();
    amend_feature(&env, "amended");
    let projects = env.app_data_dir().join("com.gitbutler.app/projects.json");
    let off = std::fs::read_to_string(&projects).unwrap();
    let on = off.replace(
        r#""force_push_protection": false"#,
        r#""force_push_protection": true"#,
    );
    assert_ne!(on, off);
    std::fs::write(&projects, on).unwrap();

    env.but("push feature")
        .assert()
        .failure()
        .stderr_eq(refusal_naming(&theirs));
    env.but(format!("pick {theirs} -b feature"))
        .assert()
        .success();
    env.but("push feature").assert().success();
    assert_eq!(remote_log(&env, "feature", "%s"), "theirs.txt\nmine\nfirst");
}

#[test]
fn a_commit_from_the_remote_can_go_out_with_its_conflict_resolved() {
    let env = repo_with_pushed_feature();
    let theirs = commit_on_remote(&env, "feature", "mine.txt");
    amend_feature(&env, "amended");
    env.but("push feature").assert().failure();
    env.but(format!("pick {theirs} -b feature"))
        .assert()
        .success();
    env.file("resolved", "resolved\n");
    env.but("resolve apply mine.txt:1 --file resolved")
        .assert()
        .success();
    env.but("push feature").assert().success();
    assert_eq!(remote_log(&env, "feature", "%s"), "mine.txt\nmine\nfirst");
}

#[test]
fn commits_on_the_remote_can_be_replaced() {
    let env = repo_with_pushed_feature();
    commit_on_remote(&env, "feature", "theirs.txt");
    env.invoke_bash(
        r#"cd "$(git config remote.origin.url)"
        git update-ref refs/heads/feature \
            "$(git commit-tree -m revert -p feature "feature~^{tree}")""#,
    );
    amend_feature(&env, "amended");
    env.but("push feature")
        .assert()
        .failure()
        .stderr_eq(str![[r#"
Error: 'origin/feature' has commits that 'feature' doesn't:
  [..] theirs.txt
  [..] revert

Hint: To keep them, run `but pick [..] [..] -b feature`, then try again. If you don't want them, run `but push feature -s`

"#]]);
    env.but("push feature -s").assert().success();
    assert_eq!(remote_log(&env, "feature", "%s"), "mine\nfirst");
}

/// `origin/feature` is missing or out of date here.
#[test]
fn a_rewritten_branch_goes_out_even_if_the_last_fetch_missed_where_it_is() {
    for prepare in [
        // As in a clone with `--depth 1` or `--single-branch`.
        "git config remote.origin.fetch +refs/heads/main:refs/remotes/origin/main
         git update-ref -d refs/remotes/origin/feature",
        // That branch is gone from the remote, which fails every fetch.
        "git config --add remote.origin.fetch +refs/heads/gone:refs/remotes/origin/gone
         git update-ref -d refs/remotes/origin/feature",
        // As after a push to the remote's URL.
        "git update-ref refs/remotes/origin/feature main",
        "git push -q origin :feature && git update-ref refs/remotes/origin/feature feature",
    ] {
        let env = repo_with_pushed_feature();
        env.invoke_bash(prepare);
        for content in ["amended", "again"] {
            amend_feature(&env, content);
            env.but("push feature").assert().success();
            assert_eq!(
                remote_log(&env, "feature", "%H"),
                env.invoke_git("log --format=%H feature"),
                "the remote has the amended commit"
            );
        }
    }
}

/// The apps decide by `origin/feature` whether to force, so it can't show up where no fetch keeps
/// it current.
#[test]
fn a_push_adds_no_remote_tracking_branch_that_the_clone_does_not_fetch() {
    let env = repo_with_pushed_feature();
    env.invoke_bash(
        "git config remote.origin.fetch +refs/heads/main:refs/remotes/origin/main
         git update-ref -d refs/remotes/origin/feature",
    );
    let refs = env.invoke_git("for-each-ref refs/remotes --format=%(refname)");
    for content in ["amended", "again"] {
        amend_feature(&env, content);
        env.but("push feature").assert().success();
        assert_eq!(
            env.invoke_git("for-each-ref refs/remotes --format=%(refname)"),
            refs
        );
    }
    let theirs = commit_on_remote(&env, "feature", "theirs.txt");
    amend_feature(&env, "once more");
    env.but("push feature")
        .assert()
        .failure()
        .stderr_eq(refusal_naming(&theirs));
    assert_eq!(
        env.invoke_git("for-each-ref refs/remotes --format=%(refname)"),
        refs
    );
}

#[test]
fn a_push_keeps_that_they_took_a_file_out_of_my_commit() {
    let env = repo_with_pushed_feature();
    env.file("code.txt", "code\n");
    env.file("secret.txt", "secret\n");
    env.but("commit -b feature -m code").assert().success();
    env.but("push feature").assert().success();
    env.invoke_bash(
        r#"remote=$(git config remote.origin.url)
        git clone -q -b feature "$remote" "$remote.theirs" && cd "$remote.theirs"
        git rm -q secret.txt && git commit -q --amend --no-edit && git push -q --force"#,
    );
    let theirs = remote_log(&env, "feature", "%H");

    env.but("commit --empty -b feature -m more")
        .assert()
        .success();
    env.but("push feature").assert().failure();
    assert_eq!(remote_log(&env, "feature", "%H"), theirs);
}

#[test]
fn a_refused_push_names_only_their_commits_if_they_put_them_below_mine() {
    let env = repo_with_pushed_feature();
    env.invoke_bash(
        r#"remote=$(git config remote.origin.url)
        git clone -q "$remote" "$remote.theirs" && cd "$remote.theirs"
        git checkout -q --detach origin/feature~1
        echo theirs >theirs.txt && git add . && git commit -q -m theirs.txt
        git cherry-pick origin/feature && git push -q --force origin HEAD:feature"#,
    );
    let theirs = remote_log(&env, "feature~1", "%h")[..7].to_owned();
    amend_feature(&env, "amended");
    env.but("push feature")
        .assert()
        .failure()
        .stderr_eq(refusal_naming(&theirs));
    env.but(format!("pick {theirs} -b feature"))
        .assert()
        .success();
    env.but("push feature").assert().success();
    assert_eq!(remote_log(&env, "feature", "%s"), "theirs.txt\nmine\nfirst");
}

/// As with a fork to push to. Git forgets `origin/feature` when it prunes, as what it fetches from
/// doesn't have that.
#[test]
fn a_push_to_another_url_than_the_fetch_checks_what_is_there() {
    let env = repo_with_pushed_feature();
    env.invoke_bash(
        r#"fork=$(git config remote.origin.url); upstream=$fork.upstream
        git init -q --bare "$upstream" && git push -q "$upstream" main
        git config remote.origin.pushurl "$fork" && git config remote.origin.url "$upstream"
        git fetch -q --prune origin"#,
    );
    amend_feature(&env, "amended");
    env.but("push feature").assert().success();

    // Someone else's branch with that name isn't in the way where a push doesn't go.
    env.invoke_bash(
        r#"cd "$(git config remote.origin.url)"
        git update-ref refs/heads/feature \
            "$(git commit-tree -m unrelated -p main "$(git hash-object -w -t tree /dev/null)")""#,
    );
    env.invoke_git("fetch -q origin");
    amend_feature(&env, "amended more");
    env.but("push feature --dry-run").assert().success();
    env.but("push feature").assert().success();

    env.invoke_bash(
        r#"cd "$(git config remote.origin.pushurl)"
        git update-ref refs/heads/feature \
            "$(git commit-tree -m theirs.txt -p feature "main^{tree}")""#,
    );
    env.invoke_git("fetch -q --prune origin");
    let fork = env.invoke_git("config remote.origin.pushurl");
    let theirs = env.invoke_git(&format!("--git-dir {fork} log -1 --format=%h feature"));
    amend_feature(&env, "again");
    env.but("push feature")
        .assert()
        .failure()
        .stderr_eq(refusal_naming(&theirs[..7]));
}

/// Git can't store `origin/feature/two` then.
#[test]
fn a_branch_goes_out_next_to_an_outdated_one_with_its_prefix() {
    let env = repo_with_pushed_feature();
    env.invoke_git("push -q origin :feature");
    env.invoke_git("update-ref refs/remotes/origin/feature main");
    env.but("reword feature -m feature/two").assert().success();
    for content in ["amended", "again"] {
        env.file("mine.txt", format!("{content}\n"));
        env.but("amend -t feature/two mine.txt").assert().success();
        env.but("push feature/two").assert().success();
    }
    assert_eq!(
        remote_log(&env, "feature/two", "%H"),
        env.invoke_git("log --format=%H feature/two")
    );

    let theirs = commit_on_remote(&env, "feature/two", "theirs.txt");
    env.file("mine.txt", "once more\n");
    env.but("amend -t feature/two mine.txt").assert().success();
    env.but("push feature/two").assert().failure();
    assert_eq!(
        remote_log(&env, "feature/two", "%h")[..7],
        theirs,
        "what can't be fetched into `origin/feature/two` is still kept"
    );
}

/// GitHub does that to the rest of a stack once the pull request at the bottom is merged, and for
/// its "Update branch" button.
#[test]
fn a_branch_that_was_only_rebased_on_the_remote_still_goes_out() {
    let env = repo_with_pushed_feature();
    commit_on_remote(&env, "main", "new-on-main.txt");
    env.invoke_bash(
        r#"cd "$(git config remote.origin.url)"
        tree=$(git merge-tree --write-tree main feature)
        git update-ref refs/heads/feature "$(git commit-tree -m mine -p main $tree)""#,
    );
    env.but("pull").assert().success();
    amend_feature(&env, "amended");
    let mine = env.invoke_git("rev-parse feature");
    env.but(format!("reword {mine} -m better"))
        .assert()
        .success();
    env.but("push feature").assert().success();
    assert_eq!(
        remote_log(&env, "feature", "%H"),
        env.invoke_git("log --format=%H feature")
    );

    // A commit on top of that is still someone's, even if it takes back what the merge brought in.
    commit_on_remote(&env, "main", "newer-on-main.txt");
    env.invoke_bash(
        r#"cd "$(git config remote.origin.url)"
        tree=$(git merge-tree --write-tree main feature)
        git update-ref refs/heads/feature "$(git commit-tree -m merge -p feature -p main $tree)"
        git update-ref refs/heads/feature \
            "$(git commit-tree -m theirs.txt -p feature "feature^^{tree}")""#,
    );
    let theirs = remote_log(&env, "feature", "%h")[..7].to_owned();
    env.but("pull").assert().success();
    amend_feature(&env, "again");
    env.but("push feature")
        .assert()
        .failure()
        .stderr_eq(refusal_naming(&theirs));
}

#[test]
fn a_partial_clone_asks_for_the_files_to_compare() {
    let env = repo_with_pushed_feature();
    commit_on_remote(&env, "feature", "mine.txt");
    env.invoke_git("fetch -q");
    env.invoke_bash(
        r#"blob=$(git rev-parse origin/feature:mine.txt)
        rm -f ".git/objects/${blob:0:2}/${blob:2}"
        git config remote.origin.promisor true"#,
    );
    amend_feature(&env, "amended");
    env.but("push feature").assert().failure().stderr_eq(str![[r#"
Error: This partial clone hasn't downloaded the files of all commits on 'origin/feature'. Run `git log -m --stat [..] --not [..]` to download them, then try again.

"#]]);
}

/// For a fork's pull request, GitHub's "Update branch" merges the target from another remote.
#[test]
fn a_fork_that_github_updated_still_goes_out() {
    let env = repo_with_pushed_feature();
    env.invoke_bash(
        r#"upstream=$(git config remote.origin.url).upstream
        git init -q --bare "$upstream" && git push -q "$upstream" main
        git remote add upstream "$upstream" && git fetch -q upstream
        git branch -q --set-upstream-to=upstream/main main"#,
    );
    env.but("config target upstream/main --push-remote origin")
        .assert()
        .success();
    commit_on_remote(&env, "main", "new-on-main.txt");
    env.invoke_bash(
        r#"upstream=$(git config remote.upstream.url); cd "$(git config remote.origin.url)"
        git push -q "$upstream" main
        tree=$(git merge-tree --write-tree main feature)
        git update-ref refs/heads/feature "$(git commit-tree -m merge -p feature -p main $tree)""#,
    );
    amend_feature(&env, "amended");
    env.but("push feature").assert().success();
    assert_eq!(remote_log(&env, "feature", "%s"), "mine\nfirst");
}

#[test]
fn a_push_leaves_out_branches_that_are_only_behind_their_remote() {
    let env = repo_with_pushed_feature();
    commit_on_remote(&env, "feature", "theirs.txt");
    env.invoke_git("fetch -q");
    env.but("push").assert().success().stdout_eq(str![[r#"
No branches have unpushed commits.

"#]]);

    env.but("branch new top -A feature").assert().success();
    env.file("top.txt", "top\n");
    env.but("commit -b top -m top").assert().success();
    for command in ["push top --dry-run", "push --dry-run"] {
        env.but(command).assert().success().stdout_eq(str![[r#"
...
┌─ Branch: top ↑ (on top of feature)
│   → Would push to: origin/top
...
Summary: Would push 1 commit across 1 branch
...
"#]]);
    }
    env.but("push top").assert().success().stdout_eq(str![[r#"

✓ Push completed successfully

  top -> origin/top ((new branch) -> [..])

"#]]);
    assert_eq!(remote_log(&env, "feature", "%s"), "theirs.txt\nmine\nfirst");

    // Once rewritten, the branch below has something to push, which would replace theirs.
    amend_feature(&env, "amended");
    for command in ["push top", "push top --dry-run"] {
        env.but(command).assert().failure().stderr_eq(str![[r#"
Error: 'origin/feature' has commits that 'feature' doesn't:
  [..] theirs.txt

Hint: To keep them, run `but pick [..] -b feature`, then try again. If you don't want them, run `but push feature -s`

"#]]);
    }
}

#[test]
fn stacked_branches_that_swapped_names_both_go_out() {
    let env = repo_with_pushed_feature();
    env.but("branch new top -A feature").assert().success();
    env.but("commit --empty -b top -m top").assert().success();
    env.but("push top").assert().success();
    for (from, to) in [("feature", "old"), ("top", "feature"), ("old", "top")] {
        env.but(format!("reword {from} -m {to}")).assert().success();
    }
    env.but("push feature").assert().success();
    assert_eq!(remote_log(&env, "feature", "%s"), "top\nmine\nfirst");
    assert_eq!(remote_log(&env, "top", "%s"), "mine\nfirst");
}

/// Git makes `origin/main` the upstream of a branch or worktree started from it.
#[test]
fn a_branch_made_from_the_target_upstream_goes_to_its_own_remote_branch() {
    let env = clone_of_empty_repo_with_commit();
    env.but("push").assert().success();
    add_worktree_with_commit(&env, "wt", "origin/main");
    env.invoke_git("switch -q -c plain origin/main");
    env.invoke_git("commit -q --allow-empty -m second");

    for branch in ["plain", "wt"] {
        env.but(format!("push {branch} --dry-run"))
            .assert()
            .success()
            .stdout_eq(format!("...\n[..]Would push to: origin/{branch}\n...\n"));
        env.but(format!("push {branch}")).assert().success();
        assert_eq!(
            env.invoke_git(&format!("rev-parse --abbrev-ref {branch}@{{upstream}}")),
            "origin/main",
            "the upstream stays, so `git pull` still gets what is new on main"
        );
    }
    assert_eq!(
        env.invoke_git("ls-remote --heads origin"),
        env.invoke_git("for-each-ref refs/heads --format=%(objectname)%09%(refname)"),
        "each branch is on the remote under its own name, and main didn't move"
    );
}

#[test]
fn the_target_branch_goes_to_a_new_empty_remote() {
    let env = clone_of_empty_repo_with_commit();
    env.but("push").assert().success();
    // As after cloning a template, `origin/main` is still that of the old remote.
    env.invoke_bash(
        "git init -q --bare .git/mine.git && git remote set-url origin \"$PWD/.git/mine.git\"",
    );
    env.invoke_git("commit -q --allow-empty -m mine");
    env.but("push").assert().success();
    assert_eq!(
        env.invoke_git("--git-dir .git/mine.git log --format=%s main"),
        "mine\nfirst"
    );
}

#[test]
fn a_target_branch_with_the_workspace_commit_is_not_published() {
    let env = clone_of_empty_repo_with_commit();
    for branch in ["one", "two"] {
        env.but(format!("branch new {branch}")).assert().success();
        env.but(format!("apply {branch}")).assert().success();
    }
    env.invoke_git("branch -f main gitbutler/workspace");

    env.but("push main").assert().failure().stderr_eq(str![[r#"
Error: main is built on GitButler's workspace commit, [..]

"#]]);
}

#[test]
fn a_target_branch_with_conflicted_commits_is_not_published() {
    let env = clone_of_empty_repo_with_commit();
    env.invoke_bash(
        r#"git branch other
        for content in a b c; do echo $content >first.txt; git commit -qam $content; done"#,
    );
    let [last, first] = ["main", "main~2"].map(|rev| env.invoke_git(&format!("rev-parse {rev}")));
    env.but(format!("move {last} --below {first}"))
        .assert()
        .success();
    // This takes the branch out of the lanes.
    env.but("switch other").assert().success();
    env.file("second.txt", "content\n");
    env.but("commit -b other -m second").assert().success();

    // Nothing else goes out, as it would become the default branch.
    env.but("push").assert().failure().stdout_eq(str![[r#"


✗ Failed to push 2 branches:
    main - Cannot push branch 'main': the push would include 1 conflicted commit.
Conflicted commits: [..]

Hint: Start resolving with `but switch main`, then `but resolve conflicts [..]`, then push again
    other - 'main' has to be published first.

"#]]);
    env.but("push --dry-run")
        .assert()
        .failure()
        .stderr_eq(str![[r#"
Error: would refuse to push 2 of 2 branches

"#]]);
    env.but("push other").assert().success();
}

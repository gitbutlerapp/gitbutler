use snapbox::str;

use crate::{
    command::{
        push::{
            clone_of_empty_repo_with_commit, push_theirs, put_unrelated_main_on_remote,
            shell_quote_path,
        },
        util::add_worktree_with_commit,
    },
    utils::{CommandExt, Sandbox},
};

fn single_branch_integration_scenario() -> Sandbox {
    let env = Sandbox::open_with_default_settings("repo-with-remote-and-head");
    env.but("status").env("NO_BG_TASKS", "1").assert().success();
    let repo = env.open_repo();
    let mut project_meta = env.project_meta();
    project_meta.target_ref = Some(
        but_core::ref_metadata::LocalRefName::new("refs/heads/main".try_into().unwrap()).unwrap(),
    );
    project_meta.target_commit_id = Some(
        repo.rev_parse_single("refs/remotes/origin/main")
            .unwrap()
            .detach(),
    );
    project_meta.persist(&repo).unwrap();
    env.invoke_git(
        "config --replace-all remote.origin.fetch +refs/heads/main:refs/remotes/origin/main",
    );
    env.invoke_git("remote set-url origin .");
    env
}

fn commit_file(env: &Sandbox, branch: &str) {
    env.file(format!("{branch}.txt"), format!("{branch}\n"));
    env.but(format!("commit -b {branch} -m 'add {branch}'"))
        .assert()
        .success();
}

fn merge_into_upstream(env: &Sandbox, branch: &str, add_upstream_commit: bool) {
    let head = env.invoke_git("symbolic-ref --short HEAD");
    env.invoke_git("checkout main");
    env.invoke_git(&format!("merge --no-ff -m 'merge {branch}' {branch}"));
    if add_upstream_commit {
        env.file("upstream.txt", "upstream\n");
        env.invoke_git("add upstream.txt");
        env.invoke_git("commit -m 'add upstream'");
    }
    env.invoke_git(&format!("checkout {head}"));
    env.invoke_git("fetch origin");
}

fn target_branch_pull_scenario(diverged: bool) -> Sandbox {
    let env = Sandbox::init_scenario_with_target_and_default_settings(
        "pull-two-integrated-stacks-with-local-target",
    );
    env.setup_metadata_at_target(&["A", "B"], "A~1");
    let old_target = env
        .project_meta()
        .target_commit_id
        .expect("fixture has a target commit");
    if diverged {
        let local_commit = env.invoke_git(&format!(
            "commit-tree {old_target}^{{tree}} -p {old_target} -m local-main"
        ));
        env.invoke_git(&format!("update-ref refs/heads/main {local_commit}"));
    }
    env
}

fn single_branch_target_branch_pull_scenario(diverged: bool) -> Sandbox {
    target_branch_pull_scenario(diverged)
}

fn assert_pull_fast_forwards_local_target(env: Sandbox) {
    assert_ne!(rev_parse(&env, "main"), rev_parse(&env, "origin/main"));

    env.but("pull").assert().success();

    assert_eq!(
        rev_parse(&env, "main"),
        rev_parse(&env, "origin/main"),
        "pull should fast-forward the local target branch"
    );
}

fn assert_pull_preserves_diverged_local_target(env: Sandbox) {
    let local_main = rev_parse(&env, "main");

    env.but("pull").assert().success();

    assert_eq!(
        rev_parse(&env, "main"),
        local_main,
        "pull must preserve local commits on a diverged target branch"
    );
    assert_ne!(rev_parse(&env, "main"), rev_parse(&env, "origin/main"));
}

#[test]
fn pull_fast_forwards_the_local_target_branch() {
    assert_pull_fast_forwards_local_target(target_branch_pull_scenario(false));
}

#[test]
fn pull_fast_forwards_local_target_while_work_remains() {
    let env = target_branch_pull_scenario(false);
    commit_file(&env, "remaining");
    let old_target = rev_parse(&env, "main");
    let upstream = rev_parse(&env, "origin/main");
    assert_ne!(old_target, upstream, "local target starts behind upstream");

    env.but("pull --check").assert().success();
    assert_eq!(
        rev_parse(&env, "main"),
        old_target,
        "preview must not move main"
    );
    env.but("pull").assert().success();
    assert_eq!(
        env.invoke_git("symbolic-ref --short HEAD"),
        "remaining",
        "the one stack left is checked out instead of taking the checkout-replacement path"
    );
    assert_eq!(
        rev_parse(&env, "main"),
        upstream,
        "pull must also advance main when work remains"
    );
    assert_eq!(
        env.project_meta().target_commit_id.unwrap().to_string(),
        upstream,
        "stored cutoff advances with main"
    );

    env.but("undo").assert().success();
    assert_eq!(
        rev_parse(&env, "main"),
        old_target,
        "undo restores the local target"
    );
    env.but("redo").assert().success();
    assert_eq!(
        rev_parse(&env, "main"),
        upstream,
        "redo advances the local target again"
    );
}

#[test]
fn pull_goes_ahead_with_a_repository_without_a_commit() {
    let env = target_branch_pull_scenario(false);
    env.invoke_git("init without-commit");
    assert_pull_fast_forwards_local_target(env);
}

fn local_target_only_pull_scenario() -> Sandbox {
    let env = target_branch_pull_scenario(false);
    let old_target = rev_parse(&env, "main");
    commit_file(&env, "remaining");
    env.but("pull").assert().success();
    // The workspace and cutoff are current, but the local target has fallen behind.
    env.invoke_git(&format!("update-ref refs/heads/main {old_target}"));
    env
}

#[test]
fn pull_check_reports_a_local_target_only_fast_forward() {
    let env = local_target_only_pull_scenario();
    let old_target = rev_parse(&env, "main");
    let output = env
        .but("pull --json --check")
        .allow_json()
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let output: serde_json::Value = serde_json::from_slice(&output).unwrap();
    assert_eq!(
        output["upstreamCommits"]["count"], 0,
        "the cutoff is current"
    );
    assert_eq!(
        output["upToDate"], false,
        "the local target still needs updating"
    );
    assert_eq!(
        rev_parse(&env, "main"),
        old_target,
        "preview must not move main"
    );
}

#[test]
fn pull_fast_forwards_only_the_local_target_with_undo_and_redo() {
    let env = local_target_only_pull_scenario();
    let old_target = rev_parse(&env, "main");
    let upstream = rev_parse(&env, "origin/main");
    let feature = rev_parse(&env, "remaining");
    let cutoff = env.project_meta().target_commit_id;
    env.but("pull").assert().success();
    assert_eq!(
        rev_parse(&env, "main"),
        upstream,
        "pull advances only the lagging target"
    );
    assert_eq!(
        rev_parse(&env, "remaining"),
        feature,
        "feature commits stay unchanged"
    );
    assert_eq!(
        env.project_meta().target_commit_id,
        cutoff,
        "the cutoff stays unchanged"
    );
    env.but("undo").assert().success();
    assert_eq!(
        rev_parse(&env, "main"),
        old_target,
        "undo restores the target"
    );
    env.but("redo").assert().success();
    assert_eq!(
        rev_parse(&env, "main"),
        upstream,
        "redo advances the target"
    );
}

#[test]
fn pull_leaves_a_diverged_local_target_alone_when_the_workspace_is_current() {
    let env = local_target_only_pull_scenario();
    let old_target = rev_parse(&env, "main");
    let divergent = env.invoke_git(&format!(
        "commit-tree {old_target}^{{tree}} -p {old_target} -m local-main"
    ));
    env.invoke_git(&format!("update-ref refs/heads/main {divergent}"));
    env.but("pull").assert().success();
    assert_eq!(
        rev_parse(&env, "main"),
        divergent,
        "pull must preserve divergent local work"
    );
}

#[test]
fn pull_leaves_a_local_target_checked_out_in_an_archived_worktree_alone() {
    let env = local_target_only_pull_scenario();
    let old_target = rev_parse(&env, "main");
    let worktree = env.app_data_dir().join("linked-main");
    env.invoke_git(&format!("worktree add -q \"{}\" main", worktree.display()));
    env.but("worktree archive linked-main").assert().success();
    env.but("pull").assert().success();
    assert_eq!(
        rev_parse(&env, "main"),
        old_target,
        "pull must not move a branch checked out in a worktree GitButler doesn't manage"
    );
}

#[test]
fn pull_fast_forwards_a_local_target_checked_out_in_an_active_worktree() {
    let env = local_target_only_pull_scenario();
    let worktree = env.app_data_dir().join("linked-main");
    env.invoke_git(&format!("worktree add -q \"{}\" main", worktree.display()));
    env.but("pull").assert().success();
    let upstream = rev_parse(&env, "origin/main");
    assert_eq!(
        rev_parse(&env, "main"),
        upstream,
        "pull advances the lagging target"
    );
    let worktree_arg = shell_words::quote(&worktree.display().to_string()).into_owned();
    assert_eq!(
        env.invoke_git(&format!("-C {worktree_arg} rev-parse HEAD")),
        upstream,
        "the active worktree's checkout follows its branch"
    );
    assert_eq!(
        env.invoke_git(&format!("-C {worktree_arg} status --porcelain")),
        "",
        "the active worktree is left clean"
    );
}

#[test]
fn pull_preserves_diverged_local_target_while_workspace_remains_checked_out() {
    let env = target_branch_pull_scenario(true);
    commit_file(&env, "remaining");
    assert_pull_preserves_diverged_local_target(env);
}

#[test]
fn undo_and_redo_restore_the_local_target_branch() {
    let env = target_branch_pull_scenario(false);
    let old_target = rev_parse(&env, "main");
    let new_target = rev_parse(&env, "origin/main");

    env.but("pull").assert().success();
    env.but("undo").assert().success();
    assert_eq!(
        rev_parse(&env, "main"),
        old_target,
        "undo should restore the local target branch"
    );

    env.but("redo").assert().success();
    assert_eq!(
        rev_parse(&env, "main"),
        new_target,
        "redo should fast-forward the local target branch again"
    );
}

#[test]
fn undo_leaves_a_local_target_checked_out_in_a_linked_worktree_unchanged() {
    let env = target_branch_pull_scenario(false);
    env.but("pull").assert().success();
    // Free main for the linked worktree without adding an oplog entry: undo must target pull.
    env.invoke_git("switch -c after-pull");
    let target = rev_parse(&env, "main");
    let checkout_head = rev_parse(&env, "HEAD");
    let worktree = env.app_data_dir().join("linked-main");
    env.invoke_git(&format!("worktree add -q \"{}\" main", worktree.display()));

    env.but("undo").assert().failure().stderr_eq(str![[r#"
Error: Cannot restore branch 'main' because it is checked out in worktrees: [..]

Hint: Reverse the operation with its inverse instead, such as `but move <commit> --branch <branch>`, `but reword <commit>` or `but uncommit <commit>`

"#]]);

    assert_eq!(
        rev_parse(&env, "main"),
        target,
        "undo must not move a branch checked out in a linked worktree"
    );
    assert_eq!(
        rev_parse(&env, "HEAD"),
        checkout_head,
        "a refused undo must not change the current checkout"
    );
    assert_eq!(
        env.invoke_git("symbolic-ref --short HEAD"),
        "after-pull",
        "a refused undo must not change the checked-out branch"
    );
}

#[test]
fn single_branch_pull_fast_forwards_the_local_target_branch() {
    assert_pull_fast_forwards_local_target(single_branch_target_branch_pull_scenario(false));
}

#[test]
fn pull_leaves_a_diverged_local_target_branch_unchanged() {
    assert_pull_preserves_diverged_local_target(target_branch_pull_scenario(true));
}

#[test]
fn single_branch_pull_leaves_a_diverged_local_target_branch_unchanged() {
    assert_pull_preserves_diverged_local_target(single_branch_target_branch_pull_scenario(true));
}

#[test]
fn single_branch_pull_preserves_main_after_pushing_it() {
    let env = single_branch_integration_scenario();
    let remote = env.app_data_dir().join("origin.git");
    let remote_arg = shell_words::quote(&remote.display().to_string()).into_owned();
    env.invoke_bash(format!(
        "git clone -q --bare . {remote_arg} && git remote set-url origin {remote_arg}"
    ));
    env.invoke_git("branch --set-upstream-to=origin/main main");
    env.invoke_git("commit --allow-empty -m 'on main'");

    env.but("push").assert().success();
    // Pushing advances origin/main and preserves the local checkout.
    snapbox::assert_data_eq!(
        env.git_log(),
        str![[r#"
* 1eef6fe (HEAD -> main, origin/main, origin/HEAD) on main
* 85efbe4 M

"#]]
    );

    // Ideally we wouldn't show main as merged but with the hint telling you to pull its fine
    env.but("status").assert().success().stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ ma [main] [HEAD] (merged upstream)
┊●   sxu on main (no changes)
├╯
┊
┊● 1eef6fe (main, upstream: origin/main) 1 new commit
├╯ 85efbe4 (common base) 2000-01-02 M

Hint: origin/main moved ahead; run `but pull` to update the workspace
Hint: branches marked `(merged upstream)` have landed; run `but pull` to remove them, or start new work on another branch

"#]]);

    env.but("pull").assert().success();

    // Integrating the pushed commits must preserve main and keep it checked out.
    snapbox::assert_data_eq!(
        env.git_log(),
        str![[r#"
* 1eef6fe (HEAD -> main, origin/main, origin/HEAD) on main
* 85efbe4 (gitbutler/target) M

"#]]
    );
    env.but("status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┴ 1eef6fe (common base, main, origin/main, HEAD) 2000-01-02 on main

Hint: run `but branch new` to create a new branch to work on

"#]]);
}

#[test]
fn single_branch_pull_preserves_develop_after_pushing_it() {
    let env = single_branch_integration_scenario();
    env.invoke_git("branch -m main develop");
    let remote = env.app_data_dir().join("origin.git");
    let remote_arg = shell_words::quote(&remote.display().to_string()).into_owned();
    env.invoke_bash(format!(
        "git clone -q --bare . {remote_arg} && git remote set-url origin {remote_arg}"
    ));
    env.invoke_git(
        "config --replace-all remote.origin.fetch +refs/heads/develop:refs/remotes/origin/develop",
    );
    env.invoke_git("fetch origin");
    env.invoke_git("symbolic-ref refs/remotes/origin/HEAD refs/remotes/origin/develop");
    env.invoke_git("update-ref -d refs/remotes/origin/main");
    env.invoke_git("branch --set-upstream-to=origin/develop develop");
    let mut project_meta = env.project_meta();
    project_meta.target_ref = Some(
        but_core::ref_metadata::LocalRefName::new("refs/heads/develop".try_into().unwrap())
            .unwrap(),
    );
    project_meta.persist(&env.open_repo()).unwrap();

    env.invoke_git("commit --allow-empty -m 'on develop'");
    env.but("push").assert().success();
    // A differently named integration branch must behave just like main.
    snapbox::assert_data_eq!(
        env.git_log(),
        str![[r#"
* 0a170f9 (HEAD -> develop, origin/develop, origin/HEAD) on develop
* 85efbe4 M

"#]]
    );

    env.but("pull").assert().success();
    // Pull must preserve the configured integration branch and its checkout.
    snapbox::assert_data_eq!(
        env.git_log(),
        str![[r#"
* 0a170f9 (HEAD -> develop, origin/develop, origin/HEAD) on develop
* 85efbe4 (gitbutler/target) M

"#]]
    );
}

#[test]
fn single_branch_pull_preserves_integrated_develop_below_feature() {
    let env = single_branch_integration_scenario();
    env.invoke_git("branch -m main develop");
    let remote = env.app_data_dir().join("origin.git");
    let remote_arg = shell_words::quote(&remote.display().to_string()).into_owned();
    env.invoke_bash(format!(
        "git clone -q --bare . {remote_arg} && git remote set-url origin {remote_arg}"
    ));
    env.invoke_git(
        "config --replace-all remote.origin.fetch +refs/heads/develop:refs/remotes/origin/develop",
    );
    env.invoke_git("fetch origin");
    env.invoke_git("symbolic-ref refs/remotes/origin/HEAD refs/remotes/origin/develop");
    env.invoke_git("update-ref -d refs/remotes/origin/main");
    env.invoke_git("branch --set-upstream-to=origin/develop develop");
    let mut project_meta = env.project_meta();
    project_meta.target_ref = Some(
        but_core::ref_metadata::LocalRefName::new("refs/heads/develop".try_into().unwrap())
            .unwrap(),
    );
    project_meta.persist(&env.open_repo()).unwrap();

    env.invoke_git("commit --allow-empty -m 'on develop'");
    env.but("commit -b feature --above develop -m 'on feature'")
        .assert()
        .success();
    env.but("switch develop").assert().success();
    env.but("push").assert().success();
    env.but("switch feature").assert().success();
    // Develop is integrated, but feature still has its own work above the target.
    snapbox::assert_data_eq!(
        env.git_log(),
        str![[r#"
* 1a76327 (HEAD -> feature) on feature
* 0a170f9 (origin/develop, origin/HEAD, develop) on develop
* 85efbe4 (gitbutler/target) M

"#]]
    );

    env.but("pull").assert().success();
    // Deleting ordinary integrated refs must not delete the local integration branch.
    snapbox::assert_data_eq!(
        env.git_log(),
        str![[r#"
* 1a76327 (HEAD -> feature) on feature
* 0a170f9 (origin/develop, origin/HEAD, develop) on develop
* 85efbe4 (gitbutler/target) M

"#]]
    );
}

#[test]
fn undo_and_redo_restore_checkout_after_integrated_feature_switches_to_main() {
    let env = single_branch_integration_scenario();
    env.invoke_git("branch --set-upstream-to=origin/main main");
    env.but("branch new A").assert().success();
    commit_file(&env, "A");
    merge_into_upstream(&env, "A", true);
    env.but("pull").assert().success();

    env.but("undo").assert().success();
    // Undo restores the integrated feature and its checkout, without moving main.
    snapbox::assert_data_eq!(
        env.git_log(),
        str![[r#"
* 5aa8cbc (origin/main, origin/HEAD, main) add upstream
*   7608f76 merge A
|/  
| * 2bc0e49 (HEAD -> A) add A
|/  
* 85efbe4 (gitbutler/target) M

"#]]
    );

    env.but("redo").assert().success();
    // Redo restores the checkout of the existing target branch, not a generated branch.
    snapbox::assert_data_eq!(
        env.git_log(),
        str![[r#"
* 5aa8cbc (HEAD -> main, origin/main, origin/HEAD) add upstream
*   7608f76 merge A
|/  
| * 2bc0e49 add A
|/  
* 85efbe4 (gitbutler/target) M

"#]]
    );
}

#[test]
fn single_branch_pull_checks_out_main_after_fast_forwarding_it() {
    let env = single_branch_integration_scenario();
    env.invoke_git("branch --set-upstream-to=origin/main main");
    let old_main = rev_parse(&env, "main");
    env.but("branch new A").assert().success();
    commit_file(&env, "A");
    merge_into_upstream(&env, "A", true);

    // Keep the merged history only in the remote. Pull must fetch it while local main
    // and its remote-tracking ref still point at the pre-merge base.
    let remote = env.app_data_dir().join("origin.git");
    let remote_arg = shell_words::quote(&remote.display().to_string()).into_owned();
    env.invoke_bash(format!(
        "git clone -q --bare . {remote_arg} && git remote set-url origin {remote_arg}"
    ));
    env.invoke_git(&format!("update-ref refs/heads/main {old_main}"));
    env.invoke_git(&format!("update-ref refs/remotes/origin/main {old_main}"));
    snapbox::assert_data_eq!(
        env.git_log(),
        str![[r#"
* 2bc0e49 (HEAD -> A) add A
* 85efbe4 (origin/main, origin/HEAD, main, gitbutler/target) M

"#]]
    );

    env.but("pull --check").assert().success();
    // Fetching during a preview must not advance local main or change the checkout.
    snapbox::assert_data_eq!(
        env.git_log(),
        str![[r#"
* 5aa8cbc (origin/main, origin/HEAD) add upstream
*   7608f76 merge A
|/  
| * 2bc0e49 (HEAD -> A) add A
|/  
* 85efbe4 (main, gitbutler/target) M

"#]]
    );

    env.but("pull").assert().success();

    // The fast-forwardable local target should become the checkout, not a canned branch.
    env.but("status")
        .env("NO_BG_TASKS", "1")
        .assert()
        .success()
        .stderr_eq(str![])
        .stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┴ 5aa8cbc (common base, main, origin/main, HEAD) 2000-01-02 add upstream

Hint: run `but branch new` to create a new branch to work on

"#]]);
    snapbox::assert_data_eq!(
        env.git_log(),
        str![[r#"
* 5aa8cbc (HEAD -> main, origin/main, origin/HEAD) add upstream
*   7608f76 merge A
|/  
| * 2bc0e49 add A
|/  
* 85efbe4 (gitbutler/target) M

"#]]
    );

    env.but("undo").assert().success();
    // Undo restores both main's old tip and the deleted feature checkout.
    snapbox::assert_data_eq!(
        env.git_log(),
        str![[r#"
* 5aa8cbc (origin/main, origin/HEAD) add upstream
*   7608f76 merge A
|/  
| * 2bc0e49 (HEAD -> A) add A
|/  
* 85efbe4 (main, gitbutler/target) M

"#]]
    );

    env.but("redo").assert().success();
    // Redo fast-forwards main and restores its checkout together.
    snapbox::assert_data_eq!(
        env.git_log(),
        str![[r#"
* 5aa8cbc (HEAD -> main, origin/main, origin/HEAD) add upstream
*   7608f76 merge A
|/  
| * 2bc0e49 add A
|/  
* 85efbe4 (gitbutler/target) M

"#]]
    );
}

#[test]
fn single_branch_pull_checks_out_main_when_feature_is_fully_integrated() {
    let env = single_branch_integration_scenario();
    env.invoke_git("branch --set-upstream-to=origin/main main");
    env.but("branch new A").assert().success();
    commit_file(&env, "A");
    merge_into_upstream(&env, "A", true);

    // The feature is integrated, and main is already at the updated target tip.
    snapbox::assert_data_eq!(
        env.git_log(),
        str![[r#"
* 5aa8cbc (origin/main, origin/HEAD, main) add upstream
*   7608f76 merge A
|/  
| * 2bc0e49 (HEAD -> A) add A
|/  
* 85efbe4 (gitbutler/target) M

"#]]
    );

    env.but("pull").assert().success();

    // Reuse main instead of creating an empty replacement branch for the removed feature.
    snapbox::assert_data_eq!(
        env.git_log(),
        str![[r#"
* 5aa8cbc (HEAD -> main, origin/main, origin/HEAD) add upstream
*   7608f76 merge A
|/  
| * 2bc0e49 add A
|/  
* 85efbe4 (gitbutler/target) M

"#]]
    );
    env.but("status")
        .env("NO_BG_TASKS", "1")
        .assert()
        .success()
        .stderr_eq(str![])
        .stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┴ 5aa8cbc (common base, main, origin/main, HEAD) 2000-01-02 add upstream

Hint: run `but branch new` to create a new branch to work on

"#]]);
}

#[test]
fn single_branch_pull_replaces_integrated_checkout_when_main_is_in_another_worktree() {
    let env = single_branch_integration_scenario();
    env.but("branch new A").assert().success();
    commit_file(&env, "A");
    let old_head = rev_parse(&env, "A");
    merge_into_upstream(&env, "A", true);
    let worktree = env.app_data_dir().join("linked-main");
    let worktree_arg = shell_words::quote(&worktree.display().to_string()).into_owned();
    env.invoke_git(&format!("worktree add -q {worktree_arg} main"));

    env.but("status")
        .env("NO_BG_TASKS", "1")
        .assert()
        .success()
        .stderr_eq(str![])
        .stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [A] [HEAD] (merged upstream)
┊●   tyt add A
├╯
┊
┊╭┄ ma:@ [uncommitted] {linked-main} (no changes)
┊├┄ ma [main] (merged upstream)
┊●   oul add upstream
┊●   osy merge A
├╯
┊
┊● 5aa8cbc (main, upstream: origin/main) 2 new commits
├╯ 85efbe4 (common base) 2000-01-02 M

Hint: origin/main moved ahead; run `but pull` to update the workspace
Hint: linked-main is behind origin/main; run `but pull` to update it
Hint: branches marked `(merged upstream)` have landed; run `but pull` to remove them, or start new work on another branch

"#]]);

    env.but("pull --check")
        .assert()
        .success()
        .stderr_eq(str![])
        .stdout_eq(str![[r#"

Base branch:	origin/main
Upstream:	2 new commits on origin/main

  5aa8cbc add upstream 
  7608f76 merge A 

Branch Status
  [integrated] A
  [ok] main

Run `but pull` to update your branches

"#]]);
    assert_eq!(
        rev_parse(&env, "HEAD"),
        old_head,
        "pull --check is a dry run"
    );
    assert!(
        git_ref_exists(&env, "refs/heads/A"),
        "pull --check must not remove the integrated branch"
    );

    env.but("pull").assert().success();

    env.but("status")
        .env("NO_BG_TASKS", "1")
        .assert()
        .success()
        .stderr_eq(str![])
        .stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ br [a-branch-1] [HEAD] (no commits)
├╯
┊
┊╭┄ ma:@ [uncommitted] {linked-main} (no changes)
┊├┄ ma [main] (no commits)
├╯
┊
┴ 5aa8cbc (common base, main, origin/main) 2000-01-02 add upstream

Hint: run `but help` for all commands

"#]]);
    assert!(
        !git_ref_exists(&env, "refs/heads/A"),
        "pull should remove the fully integrated branch"
    );
    assert_ne!(
        env.invoke_git("symbolic-ref --short HEAD"),
        "A",
        "the removed checkout should be replaced"
    );
    assert_eq!(
        rev_parse(&env, "HEAD"),
        rev_parse(&env, "origin/main"),
        "the replacement checkout should point at the advanced target"
    );
    assert!(!git_ref_exists(&env, but_core::WORKSPACE_REF_NAME));
}

#[test]
fn single_branch_pull_allows_restoring_workspace_after_integrated_branch_is_removed() {
    let env = single_branch_integration_scenario();
    env.but("branch new A").assert().success();
    commit_file(&env, "A");

    // Remember A as applied in a managed workspace, then return to single-branch mode.
    env.but("switch --workspace").assert().success();
    env.but("switch A").assert().success();
    assert!(
        git_ref_exists(&env, but_core::WORKSPACE_REF_NAME),
        "the saved workspace must exist before integrating its branch"
    );

    merge_into_upstream(&env, "A", false);
    env.but("pull").assert().success();
    assert!(
        !git_ref_exists(&env, "refs/heads/A"),
        "pull must remove the integrated branch while outside the saved workspace"
    );

    env.but("switch main").assert().success();
    env.but("status")
        .assert()
        .success()
        .stderr_eq(str![])
        .stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┴ 7608f76 (common base, main, origin/main, HEAD) 2000-01-02 merge A

Hint: run `but branch new` to create a new branch to work on

"#]]);

    // Restoring the saved workspace must not attempt to reapply the deleted branch.
    env.but("switch --workspace")
        .assert()
        .success()
        .stderr_eq(str![])
        .stdout_eq(str![[r#"
Switched to workspace

"#]]);
    env.but("status")
        .assert()
        .success()
        .stderr_eq(str![])
        .stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┴ 7608f76 (common base, main, origin/main) 2000-01-02 merge A

Hint: run `but branch new` to create a new branch to work on

"#]]);
}

#[test]
fn single_branch_pull_prunes_an_integrated_lower_branch() {
    let env = single_branch_integration_scenario();
    env.but("branch new C").assert().success();
    commit_file(&env, "C");
    env.but("branch new A --above C").assert().success();
    commit_file(&env, "A");
    let old_head = rev_parse(&env, "A");
    let old_lower = rev_parse(&env, "C");
    merge_into_upstream(&env, "C", true);

    env.but("status")
        .env("NO_BG_TASKS", "1")
        .assert()
        .success()
        .stderr_eq(str![])
        .stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [A] [HEAD]
┊●   uxq add A
┊│
┊├┄ h0 [C] (merged upstream)
┊●   ovp add C
├╯
┊
┊● dba3edc (main, upstream: origin/main) 2 new commits
├╯ 85efbe4 (common base) 2000-01-02 M

Hint: origin/main moved ahead; run `but pull` to update the workspace
Hint: branches marked `(merged upstream)` have landed; run `but pull` to remove them, or start new work on another branch

"#]]);

    env.but("pull --check")
        .assert()
        .success()
        .stderr_eq(str![])
        .stdout_eq(str![[r#"

Base branch:	origin/main
Upstream:	2 new commits on origin/main

  dba3edc add upstream 
  509b051 merge C 

Branch Status
  [ok] A
  [integrated] C

Run `but pull` to update your branches

"#]]);
    assert_eq!(rev_parse(&env, "A"), old_head, "pull --check is a dry run");
    assert_eq!(rev_parse(&env, "C"), old_lower, "pull --check is a dry run");

    env.but("pull").assert().success();

    env.but("status")
        .env("NO_BG_TASKS", "1")
        .assert()
        .success()
        .stderr_eq(str![])
        .stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [A] [HEAD]
┊●   uxq add A
├╯
┊
┴ dba3edc (common base, main, origin/main) 2000-01-02 add upstream

Hint: run `but help` for all commands

"#]]);
    assert!(
        !git_ref_exists(&env, "refs/heads/C"),
        "pull should remove the integrated lower branch"
    );
    assert_eq!(
        env.invoke_git("symbolic-ref --short HEAD"),
        "A",
        "the surviving top branch should stay checked out"
    );
    assert_eq!(
        rev_parse(&env, "A^"),
        rev_parse(&env, "origin/main"),
        "the surviving branch should be rebased onto the advanced target"
    );
    assert!(!git_ref_exists(&env, but_core::WORKSPACE_REF_NAME));
}

#[test]
fn single_branch_pull_keeps_an_empty_branch_above_an_integrated_branch() {
    let env = single_branch_integration_scenario();
    env.but("branch new bottom").assert().success();
    commit_file(&env, "bottom");
    env.but("branch new top --above bottom").assert().success();
    let old_tip = rev_parse(&env, "top");
    merge_into_upstream(&env, "bottom", false);

    env.but("status")
        .env("NO_BG_TASKS", "1")
        .assert()
        .success()
        .stderr_eq(str![])
        .stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ to [top] [HEAD] (no commits)
┊│
┊├┄ bo [bottom] (merged upstream)
┊●   lwy add bottom
├╯
┊
┊● 3ea7b57 (main, upstream: origin/main) 1 new commit
├╯ 85efbe4 (common base) 2000-01-02 M

Hint: origin/main moved ahead; run `but pull` to update the workspace
Hint: branches marked `(merged upstream)` have landed; run `but pull` to remove them, or start new work on another branch

"#]]);

    env.but("pull --check")
        .assert()
        .success()
        .stderr_eq(str![])
        .stdout_eq(str![[r#"

Base branch:	origin/main
Upstream:	1 new commits on origin/main

  3ea7b57 merge bottom 

Branch Status
  [ok] top
  [integrated] bottom

Run `but pull` to update your branches

"#]]);
    assert_eq!(rev_parse(&env, "top"), old_tip, "pull --check is a dry run");
    assert_eq!(
        rev_parse(&env, "bottom"),
        old_tip,
        "pull --check must preserve the integrated lower branch"
    );

    env.but("pull").assert().success();

    env.but("status")
        .env("NO_BG_TASKS", "1")
        .assert()
        .success()
        .stderr_eq(str![])
        .stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ to [top] [HEAD] (no commits)
├╯
┊
┴ 3ea7b57 (common base, main, origin/main) 2000-01-02 merge bottom

Hint: run `but help` for all commands

"#]]);
    assert!(
        !git_ref_exists(&env, "refs/heads/bottom"),
        "pull should remove the integrated lower branch"
    );
    assert!(
        git_ref_exists(&env, "refs/heads/top"),
        "the local-only empty top branch should survive"
    );
    assert_eq!(
        env.invoke_git("symbolic-ref --short HEAD"),
        "top",
        "the empty top branch should stay checked out"
    );
    assert_eq!(
        rev_parse(&env, "top"),
        rev_parse(&env, "origin/main"),
        "the empty top branch should advance to the target"
    );
    assert!(!git_ref_exists(&env, but_core::WORKSPACE_REF_NAME));
}

/// A main pushed without `-u` is the target inferred for a project without one. It's made to track
/// origin/main, so the pull that infers it already brings in what landed there, and keeps what
/// main has that origin/main doesn't.
#[test]
fn pull_infers_untracked_main_as_target_tracking_origin() {
    let env = Sandbox::open_with_default_settings("repo-with-remote-and-head");
    let remote = env.app_data_dir().join("origin.git");
    let remote = shell_words::quote(&remote.display().to_string()).into_owned();
    env.invoke_bash(format!(
        "git clone -q --bare . {remote} && git remote set-url origin {remote}"
    ));
    env.invoke_git("branch --unset-upstream main");
    env.invoke_git("commit --allow-empty -m unpublished");
    let upstream = env.invoke_git("commit-tree origin/main^{tree} -p origin/main -m upstream");
    env.invoke_git(&format!("push -q {remote} {upstream}:refs/heads/main"));

    env.but("pull").assert().success();
    assert_eq!(
        env.invoke_git("log --format=%s main"),
        "unpublished\nupstream\nM",
        "the first pull brings in origin/main and keeps main's unpublished commit on top"
    );
}

/// A target stored without tracking, like 0.23.1 stored a `main` pushed without `-u`, isn't
/// fetched, so a pull names the command that makes it track origin/main.
#[test]
fn pull_hints_to_track_remote_branch_for_untracked_stored_target() {
    let env = Sandbox::open_with_default_settings("repo-with-remote-and-head");
    let remote = env.app_data_dir().join("origin.git");
    let remote = shell_words::quote(&remote.display().to_string()).into_owned();
    env.invoke_bash(format!(
        "git clone -q --bare . {remote} && git remote set-url origin {remote}"
    ));
    env.invoke_git("branch --unset-upstream main");
    env.invoke_git("config gitbutler.project.targetRef refs/heads/main");
    env.invoke_bash("git config gitbutler.project.targetCommitId $(git rev-parse main)");
    env.invoke_git("config gitbutler.project.portedMeta true");

    env.but("pull").assert().success().stdout_eq(str![[r#"

No new commits found
Hint: main tracks no remote branch, so `but pull` doesn't fetch origin/main; run `but config target main` to make it track origin/main

Everything is up to date

"#]]);
    env.but("pull --check").assert().success().stdout_eq(str![[r#"

Base branch:	main
Incoming:	0 new commits on main
Hint: main tracks no remote branch, so `but pull` doesn't fetch origin/main; run `but config target main` to make it track origin/main

Up to date

"#]]);

    env.but("config target main").assert().success();
    // Once main tracks origin/main, the pull fetches it and the hint is gone.
    env.but("pull --check")
        .assert()
        .success()
        .stdout_eq(str![[r#"

Base branch:	origin/main
Upstream:	0 new commits on origin/main

Up to date

"#]]);
}

/// An unreachable remote that is not the target's must not block pulling: `fetch_from_remotes`
/// only fails when the target's own fetch remote failed, so a dead unrelated remote (old fork,
/// deleted mirror) is tolerated.
#[test]
fn pull_ignores_unreachable_unrelated_remote() {
    let env = single_branch_integration_scenario();
    env.invoke_git("remote add broken /nonexistent/path/broken.git");

    env.but("pull").assert().success();
}

#[test]
fn pull_follows_a_target_named_differently_than_its_upstream() {
    let env = Sandbox::open_with_default_settings("repo-with-remote-and-head");
    let remote = env.app_data_dir().join("origin.git");
    let remote = shell_words::quote(&remote.display().to_string()).into_owned();
    env.invoke_bash(format!(
        "git clone -q --bare . {remote} && git remote set-url origin {remote}
         git branch -m main trunk"
    ));
    env.but("config target trunk").assert().success();
    env.but("branch new work").assert().success();
    commit_file(&env, "work");
    env.invoke_bash(
        "git push -q origin $(git commit-tree -p trunk -m more trunk^{tree}):refs/heads/main",
    );

    env.but("pull").assert().success();

    assert_eq!(
        env.invoke_git("log --format=%s -2 work"),
        "add work\nmore",
        "work moves on to what landed on origin/main"
    );
}

/// `but pull --check` stands in for `git fetch`, so it also gets what no branch tracks yet.
#[test]
fn pull_check_fetches_a_remote_added_just_now() {
    let env = single_branch_integration_scenario();
    env.invoke_bash(
        "git clone -q --bare . .git/alice.git && git remote add alice \"$PWD/.git/alice.git\"",
    );

    env.but("pull --check").assert().success();

    env.invoke_git("rev-parse --verify refs/remotes/alice/main");
}

/// With the network down every remote fails, and only the target's failure stops the pull, so
/// that's the reason to show. `broken` sorts first, so the first failure isn't the target's.
#[test]
fn pull_shows_gits_reason_when_the_target_remote_is_unreachable() {
    let env = single_branch_integration_scenario();
    env.invoke_git("remote set-url origin /nonexistent/path/origin.git");
    env.invoke_git("remote add broken /nonexistent/path/broken.git");

    env.but("pull").assert().failure().stderr_eq(str![[r#"
Error: fatal: '/nonexistent/path/origin.git' does not appear to be a git repository
fatal: Could not read from remote repository.

Please make sure you have the correct access rights
and the repository exists.

Hint: Check the remote's URL with `git remote -v`, your network connection and your credentials, then retry

"#]]);
}

/// Git reports a refused key as "Permission denied", which is a failure of its own kind.
#[cfg(unix)]
#[test]
fn pull_shows_gits_reason_when_ssh_refuses_the_credentials() {
    let env = single_branch_integration_scenario();
    let fake_ssh = env.app_data_dir().join("fake-ssh");
    let fake_ssh = fake_ssh.display();
    env.invoke_bash(format!(
        r#"
        printf '#!/bin/sh\necho "git@example.invalid: Permission denied (publickey)." >&2\nexit 255\n' > {fake_ssh}
        chmod +x {fake_ssh}
        git config core.sshCommand {fake_ssh}
        git remote set-url origin ssh://git@example.invalid/project.git
        "#
    ));

    env.but("pull").assert().failure().stderr_eq(str![[r#"
Error: git@example.invalid: Permission denied (publickey).
fatal: Could not read from remote repository.

Please make sure you have the correct access rights
and the repository exists.

Hint: Check the remote's URL with `git remote -v`, your network connection and your credentials, then retry

"#]]);
}

#[test]
fn pull_prunes_integrated_stack_and_checks_out_the_remaining_stack() {
    let env = Sandbox::init_scenario_with_target_and_default_settings(
        "pull-one-of-two-stacks-integrated",
    );
    env.setup_metadata_at_target(&["A", "B"], "origin/main");

    env.but("status").assert().success().stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [A] (no commits)
├╯
┊
┊╭┄ h0 [B]
┊●   lrm add B
├╯
┊
┊● 26ecc90 (main, upstream: origin/main) 2 new commits
├╯ 0dc3733 (common base) 2000-01-02 add M

Hint: origin/main moved ahead; run `but pull` to update the workspace

"#]]);

    env.but("pull").assert().success();

    env.but("status").assert().success().stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [B] [HEAD]
┊◐   lrm add B
├╯
┊
┴ 26ecc90 (common base, main, origin/main) 2000-01-02 add upstream

Hint: run `but help` for all commands

"#]]);

    assert!(
        !git_ref_exists(&env, "refs/heads/A"),
        "the branch already integrated into the target should be removed"
    );
    assert!(
        git_ref_exists(&env, "refs/heads/B"),
        "the remaining stack should stay"
    );
    assert_eq!(
        env.invoke_git("symbolic-ref --short HEAD"),
        "B",
        "the one stack left is checked out on its own"
    );
    assert!(
        !git_ref_exists(&env, "refs/heads/gitbutler/workspace"),
        "no workspace is kept for a single stack"
    );
    assert_ne!(
        rev_parse(&env, "B"),
        rev_parse(&env, "origin/main"),
        "the remaining stack keeps its commit rather than being taken to the target"
    );
    assert_eq!(
        status_stack_count(&env),
        1,
        "exactly the remaining stack should stay applied"
    );
}

#[test]
fn pull_prunes_integrated_branch_from_partial_stack() {
    let env = Sandbox::init_scenario_with_target_and_default_settings(
        "pull-partially-integrated-multi-branch-stack",
    );
    env.setup_single_stack_metadata_at_target(&["A", "C"], "refs/heads/base");

    env.but("status").assert().success().stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [A]
┊●   ozt add A
┊│
┊├┄ h0 [C] (merged upstream)
┊●   rkq add C
├╯
┊
┊● d4cb681 (main, upstream: origin/main) 2 new commits
├╯ 0dc3733 (common base) 2000-01-02 add M

Hint: origin/main moved ahead; run `but pull` to update the workspace
Hint: branches marked `(merged upstream)` have landed; run `but pull` to remove them, or start new work on another branch

"#]]);

    env.but("pull").assert().success();

    env.but("status").assert().success().stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [A] [HEAD]
┊◐   ozt add A
├╯
┊
┴ d4cb681 (common base, main, origin/main) 2000-01-02 add upstream

Hint: run `but help` for all commands

"#]]);

    assert!(
        git_ref_exists(&env, "refs/heads/A"),
        "the remaining top branch should stay in the workspace"
    );
    assert_eq!(
        status_branch_names(&env),
        vec!["A"],
        "workspace status should contain only the rebased top branch after pruning the integrated lower branch"
    );
    assert_eq!(
        status_stack_count(&env),
        1,
        "the partially integrated stack should remain applied through its top branch"
    );
}

#[test]
fn pull_keeps_empty_branch_above_merged_branch() {
    let env = Sandbox::init_scenario_with_target_and_default_settings(
        "upstream-merged-branch-below-empty-branch",
    );
    env.setup_single_stack_metadata_at_target(&["top", "bottom"], "refs/heads/main");
    env.invoke_git("remote set-url origin .");

    env.but("pull").assert().success();

    assert_eq!(
        status_branch_names(&env),
        vec!["top"],
        "pull should prune only the genuinely merged lower branch and preserve the empty top branch"
    );
    assert!(
        git_ref_exists(&env, "refs/heads/top"),
        "the empty top branch was not merged itself and must survive"
    );
    assert!(
        !git_ref_exists(&env, "refs/heads/bottom"),
        "the lower branch landed upstream and should be removed"
    );
}

#[test]
fn pull_check_uses_workspace_dry_run_for_partial_stack() {
    let env = Sandbox::init_scenario_with_target_and_default_settings(
        "pull-partially-integrated-multi-branch-stack",
    );
    env.setup_single_stack_metadata_at_target(&["A", "C"], "refs/heads/base");

    env.but("status").assert().success().stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [A]
┊●   ozt add A
┊│
┊├┄ h0 [C] (merged upstream)
┊●   rkq add C
├╯
┊
┊● d4cb681 (main, upstream: origin/main) 2 new commits
├╯ 0dc3733 (common base) 2000-01-02 add M

Hint: origin/main moved ahead; run `but pull` to update the workspace
Hint: branches marked `(merged upstream)` have landed; run `but pull` to remove them, or start new work on another branch

"#]]);

    env.but("pull --check")
        .assert()
        .success()
        .stdout_eq(str![[r#"

Base branch:	origin/main
Upstream:	2 new commits on origin/main

  d4cb681 add upstream[..]
  a4cc6be merge C[..]

Branch Status
  [ok] A
  [integrated] C

Run `but pull` to update your branches

"#]]);

    assert!(
        git_ref_exists(&env, "refs/heads/C"),
        "dry-run check should not remove the integrated lower branch"
    );
    assert_eq!(
        status_branch_names(&env),
        vec!["A", "C"],
        "dry-run check should leave both stack branches in workspace status"
    );

    env.but("status").assert().success().stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [A]
┊●   ozt add A
┊│
┊├┄ h0 [C] (merged upstream)
┊●   rkq add C
├╯
┊
┊● d4cb681 (main, upstream: origin/main) 2 new commits (checked [..] ago)
├╯ 0dc3733 (common base) 2000-01-02 add M

Hint: origin/main moved ahead; run `but pull` to update the workspace
Hint: branches marked `(merged upstream)` have landed; run `but pull` to remove them, or start new work on another branch

"#]]);
}

#[test]
fn pull_check_reports_conflicted_branches_as_rebasable() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("upstream-conflicted");
    env.setup_metadata_at_target(&["A"], "refs/heads/base");
    env.invoke_git("remote set-url origin .");

    env.but("status").assert().success().stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [A]
┊●   nyo A-change
├╯
┊
┊● bdfcf28 (main, upstream: origin/main) 1 new commit
├╯ efc9211 (common base) 2000-01-02 base

Hint: origin/main moved ahead; run `but pull` to update the workspace

"#]]);

    let output = env
        .but("pull --json --check")
        .allow_json()
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let output: serde_json::Value = serde_json::from_slice(&output).unwrap();
    let branch_status = output["branchStatuses"]
        .as_array()
        .and_then(|statuses| statuses.iter().find(|status| status["name"] == "A"))
        .expect("pull check should report branch A status");

    assert_eq!(
        branch_status["status"], "conflicted",
        "conflicted dry-run branch should be reported as conflicted"
    );
    assert_eq!(
        branch_status["rebasable"], true,
        "conflicted dry-run branch should remain rebasable"
    );

    env.but("pull").assert().success();

    env.but("status").assert().success().stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [A]
┊◐   nyo A-change (no changes) {conflicted}
├╯
┊
┴ bdfcf28 (common base, main, origin/main) 2000-01-02 main-change

Hint: run `but help` for all commands

"#]]);
}

#[test]
fn pull_checks_out_main_after_all_stacks_integrate() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("pull-two-integrated-stacks");
    env.setup_metadata_at_target(&["A", "B"], "origin/main");

    env.but("status").assert().success().stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [A] (no commits)
├╯
┊
┊╭┄ h0 [B] (no commits)
├╯
┊
┊● 7e5d4e1 (main, upstream: origin/main) 3 new commits
├╯ 0dc3733 (common base) 2000-01-02 add M

Hint: origin/main moved ahead; run `but pull` to update the workspace

"#]]);

    env.but("pull").assert().success();

    env.but("status").assert().success().stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┴ 7e5d4e1 (common base, main, origin/main, HEAD) 2000-01-02 add upstream

Hint: run `but branch new` to create a new branch to work on

"#]]);

    assert_eq!(
        env.invoke_git("symbolic-ref --short HEAD"),
        "main",
        "the local target should become the checkout after all stacks integrate"
    );
    assert_eq!(rev_parse(&env, "HEAD"), rev_parse(&env, "origin/main"));
    assert!(
        env.open_repo()
            .try_find_reference(but_core::WORKSPACE_REF_NAME)
            .unwrap()
            .is_none(),
        "the empty managed workspace reference should be removed"
    );
    assert_eq!(
        status_stack_count(&env),
        0,
        "checking out the local target should leave no stacks"
    );

    env.but("status").assert().success().stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┴ 7e5d4e1 (common base, main, origin/main, HEAD) 2000-01-02 add upstream

Hint: run `but branch new` to create a new branch to work on

"#]]);
}

#[test]
fn pull_checks_out_main_after_the_last_stack_integrates() {
    let env = Sandbox::init_scenario_with_target_and_default_settings(
        "pull-one-of-two-stacks-integrated",
    );
    env.setup_metadata_at_target(&["A", "B"], "origin/main");

    env.but("pull").assert().success();
    assert_eq!(
        env.invoke_git("symbolic-ref --short HEAD"),
        "B",
        "B is checked out on its own once A integrated"
    );

    env.invoke_bash(
        r#"
        merged=$(git commit-tree "$(git merge-tree --write-tree main B)" -p main -p B -m "merge B")
        git update-ref refs/heads/main "$merged"
        git update-ref refs/remotes/origin/main "$merged"
        "#,
    );

    env.but("pull").assert().success();

    assert_eq!(
        env.invoke_git("symbolic-ref --short HEAD"),
        "main",
        "integrating the last stack must not leave an empty managed workspace checked out"
    );
    assert_eq!(rev_parse(&env, "HEAD"), rev_parse(&env, "origin/main"));
    assert!(
        env.open_repo()
            .try_find_reference(but_core::WORKSPACE_REF_NAME)
            .unwrap()
            .is_none(),
        "the empty managed workspace reference should be removed"
    );
}

#[test]
fn pull_reparents_empty_workspace_when_target_advances() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("zero-stacks");
    env.setup_metadata_at_target(&[], "origin/main");
    env.invoke_git("remote set-url origin .");

    env.invoke_git("checkout main");
    env.file("upstream.txt", "upstream\n");
    env.invoke_git("add upstream.txt");
    env.invoke_git("commit -m upstream-change");
    env.invoke_git("checkout gitbutler/workspace");

    env.but("status").assert().success().stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┴ 0dc3733 (common base, origin/main) 2000-01-02 add M

Hint: run `but branch new` to create a new branch to work on

"#]]);

    env.but("pull").assert().success();

    env.but("status").assert().success().stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┴ 526bb83 (common base, main, origin/main) 2000-01-02 upstream-change

Hint: run `but branch new` to create a new branch to work on

"#]]);

    assert_eq!(
        rev_parse(&env, "gitbutler/workspace^"),
        rev_parse(&env, "origin/main"),
        "an empty workspace should still move forward when the target advances"
    );
}

#[test]
fn pull_does_not_report_branch_rebase_conflicts_as_worktree_conflicts() {
    let env = Sandbox::init_scenario_with_target_and_default_settings(
        "pull-branch-and-dirty-worktree-conflict",
    );
    env.setup_metadata_at_target(&["A"], "main");

    env.file("shared.txt", "local\nunchanged\nextra local work\n");

    env.but("status").assert().success().stdout_eq(str![[r#"
╭┄ @ [uncommitted]
┊   ot M shared.txt
┊
┊╭┄ g0 [A]
┊●   vxp local change
├╯
┊
┊● 247c151 (main, upstream: origin/main) 1 new commit
├╯ fa11d0d (common base) 2000-01-02 base

Hint: origin/main moved ahead; run `but pull` to update the workspace
Hint: run `but diff` to see uncommitted changes and `but commit -b <branch> -m "message" <id>` to commit them

"#]]);

    let output = env.but("pull").output().unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);

    assert!(
        stdout.contains("Rebase resulted in some conflicts"),
        "pull should proceed to the branch conflict workflow instead of stopping at the worktree gate; stdout:\n{stdout}"
    );
    assert!(
        !stdout.contains("uncommitted changes in the worktree"),
        "branch rebase conflicts should not be reported as dirty worktree conflicts; stdout:\n{stdout}"
    );
    assert_eq!(
        status_branch_names(&env),
        vec!["A"],
        "conflicted branch should remain in the workspace after pull"
    );
    assert!(
        branch_has_conflicted_commit(&env, "A"),
        "pull should materialize the rebase conflict on a commit inside branch A"
    );

    env.but("status").assert().success().stdout_eq(str![[r#"
╭┄ @ [uncommitted]
┊   ot M shared.txt
┊
┊╭┄ g0 [A]
┊◐   vxp local change (no changes) {conflicted}
├╯
┊
┴ 247c151 (common base, main, origin/main) 2000-01-02 upstream change

Hint: run `but diff` to see uncommitted changes and `but commit -b <branch> -m "message" <id>` to commit them

"#]]);
}

#[test]
fn pull_json_reports_branch_rebase_conflicts_as_successful_integration() {
    let env = Sandbox::init_scenario_with_target_and_default_settings(
        "pull-branch-and-dirty-worktree-conflict",
    );
    env.setup_metadata_at_target(&["A"], "main");

    env.but("status").assert().success().stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [A]
┊●   vxp local change
├╯
┊
┊● 247c151 (main, upstream: origin/main) 1 new commit
├╯ fa11d0d (common base) 2000-01-02 base

Hint: origin/main moved ahead; run `but pull` to update the workspace

"#]]);

    let output = env
        .but("pull --json")
        .allow_json()
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let output: serde_json::Value = serde_json::from_slice(&output).unwrap();

    assert_eq!(
        output["status"], "completed_with_conflicts",
        "branch rebase conflicts should complete pull with conflicts instead of blocking integration"
    );
    assert_eq!(
        output["summary"]["branchesConflicted"], 1,
        "pull summary should count the branch that now contains a conflicted commit"
    );
    assert_eq!(
        output["conflicts"][0]["branch"], "A",
        "pull JSON should identify the branch that needs conflict resolution"
    );
    assert!(
        branch_has_conflicted_commit(&env, "A"),
        "pull should leave the conflicted commit visible in branch status"
    );

    env.but("status").assert().success().stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [A]
┊◐   vxp local change (no changes) {conflicted}
├╯
┊
┴ 247c151 (common base, main, origin/main) 2000-01-02 upstream change

Hint: run `but help` for all commands

"#]]);
}

#[test]
fn single_branch_pull_points_conflicts_at_resolve_apply() {
    let env = Sandbox::open_scenario_with_target_and_default_settings(
        "single-branch-conflict-in-bottom-commit",
    );

    // `but resolve <commit>` refuses while a branch is checked out, so the
    // instructions use the commands that resolve without changing HEAD.
    env.but("pull").assert().success().stdout_eq(str![[r#"
...
To resolve conflicts:
  1. Run `but resolve conflicts` to show the conflicts of the oldest conflicted commit
  2. Resolve each conflict with `but resolve apply`, as that output describes

To undo this operation:
  Run `but undo`

"#]]);
}

#[test]
fn pull_reports_conflict_in_lower_branch_of_stack() {
    let env = Sandbox::init_scenario_with_target_and_default_settings(
        "pull-conflict-in-lower-branch-of-stack",
    );
    env.setup_single_stack_metadata_at_target(&["A", "B"], "main");

    env.but("status").assert().success().stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [A]
┊●   [..] top change
┊│
┊├┄ h0 [B]
┊●   [..] bottom change
├╯
┊
┊● 7f73771 (main, upstream: origin/main) 1 new commit
├╯ 8fa27c9 (common base) 2000-01-02 base

Hint: origin/main moved ahead; run `but pull` to update the workspace

"#]]);

    env.but("pull").assert().success().stdout_eq(str![[r#"

Found 1 upstream commits on origin/main
   [..] upstream change

Updating 2 active branches...

Rebase resulted in some conflicts

Summary
────────
  A - rebased
  B - conflicted
      rou [conflict] bottom change

To resolve conflicts:
  1. Run `but resolve conflicts` to show the conflicts of the oldest conflicted commit
  2. Resolve each conflict with `but resolve apply`, as that output describes

To undo this operation:
  Run `but undo`

"#]]);

    env.but("status").assert().success().stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [A] [HEAD]
┊◐   rvk top change
┊│
┊├┄ h0 [B]
┊◐   rou bottom change (no changes) {conflicted}
├╯
┊
┴ 7f73771 (common base, main, origin/main) 2000-01-02 upstream change

Hint: run `but help` for all commands

"#]]);
}

#[test]
fn pull_reports_conflicts_in_multiple_branches_of_stack() {
    let env = Sandbox::init_scenario_with_target_and_default_settings(
        "pull-conflicts-in-both-branches-of-stack",
    );
    env.setup_single_stack_metadata_at_target(&["A", "B"], "main");

    env.but("status").assert().success().stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [A]
┊●   [..] top change
┊│
┊├┄ h0 [B]
┊●   [..] bottom change
├╯
┊
┊● e4933d8 (main, upstream: origin/main) 1 new commit
├╯ 67519c0 (common base) 2000-01-02 base

Hint: origin/main moved ahead; run `but pull` to update the workspace

"#]]);

    env.but("pull").assert().success().stdout_eq(str![[r#"

Found 1 upstream commits on origin/main
   [..] upstream change

Updating 2 active branches...

Rebase resulted in some conflicts

Summary
────────
  A - conflicted
      trk [conflict] bottom change
      wmr [conflict] top change
  B - conflicted
      trk [conflict] bottom change

To resolve conflicts:
  1. Start with: `but resolve trk`. Worktree files show no conflict markers until this checks the commit out
  2. Edit files to resolve the conflicts
  3. Run `but resolve finish` to finalize the resolution

To undo this operation:
  Run `but undo`

"#]]);

    env.but("status").assert().success().stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [A]
┊◐   wmr top change (no changes) {conflicted}
┊│
┊├┄ h0 [B]
┊◐   trk bottom change (no changes) {conflicted}
├╯
┊
┴ e4933d8 (common base, main, origin/main) 2000-01-02 upstream change

Hint: run `but help` for all commands

"#]]);
}

#[test]
fn pull_does_not_write_conflict_markers_into_uncommitted_files() {
    // A dirty worktree edit on the same path a branch rebase conflicts on used to be at risk of
    // silently receiving conflict markers. Modern integration materializes the conflict onto the
    // commit instead, so the uncommitted file must be left untouched.
    let env = Sandbox::init_scenario_with_target_and_default_settings(
        "pull-branch-and-dirty-worktree-conflict",
    );
    env.setup_metadata_at_target(&["A"], "main");

    env.file("shared.txt", "local\nunchanged\nextra local work\n");

    env.but("pull").assert().success();

    let shared = std::fs::read_to_string(env.projects_root().join("shared.txt")).unwrap();
    assert!(
        !shared.contains("<<<<<<<"),
        "pull must not write conflict markers into uncommitted files; got:\n{shared}"
    );
    assert!(
        branch_has_conflicted_commit(&env, "A"),
        "the rebase conflict should be materialized on branch A's commit, not the worktree file"
    );
}

#[test]
fn pull_reports_worktree_conflict_paths() {
    let env = Sandbox::init_scenario_with_target_and_default_settings(
        "pull-dirty-worktree-conflicts-with-clean-rebase",
    );
    env.setup_metadata_at_target(&["A"], "main");

    // The branch rebases cleanly, but this uncommitted edit conflicts with the upstream change
    // to `shared.txt` on the resulting workspace head.
    env.file("shared.txt", "dirty local\nmore local work\n");

    env.but("pull").assert().success().stdout_eq(str![[r#"

Found 1 upstream commits on origin/main
   [..] upstream change

Updating 1 active branches...

Rebase successful

Summary
────────
  A - rebased

To undo this operation:
  Run `but undo`

⚠ A conflict occurred during checkout. Run `but status` for more information.

"#]]);

    env.but("status").assert().success().stdout_eq(str![[r#"
╭┄ @ [uncommitted]
┊    shared.txt {conflicted}
┊
┊╭┄ g0 [A] [HEAD]
┊◐   zyx add A
├╯
┊
┴ 7f73771 (common base, main, origin/main) 2000-01-02 upstream change
⚠ Uncommitted file conflicts: edit each file to the wanted contents (or delete it), then run `but resolve <path>...` to mark it resolved.

Hint: run `but help` for all commands

"#]]);
}

/// `two-stacks` with `wt-inside` resting on stack `A`, `wt-outside` resting on the target,
/// `wt-detached` checked out at the target with nothing of its own, and `origin/main` one commit
/// ahead of the stored target.
fn worktrees_behind_target_scenario() -> Sandbox {
    let env = Sandbox::init_scenario_with_target_and_default_settings("two-stacks");
    env.setup_metadata(&["A", "B"]);
    // The first read archives every worktree already on disk.
    env.but("status").assert().success();
    add_worktree_with_commit(&env, "wt-inside", "A");
    add_worktree_with_commit(&env, "wt-outside", "main");
    env.invoke_git(&format!(
        "worktree add -q --detach {} main",
        env.app_data_dir().join("worktrees/wt-detached").display()
    ));

    add_upstream_commit(&env);
    env
}

/// A pull takes no commit off the branches of linked worktrees, so undoing it restores the
/// workspace and leaves them rebased, rather than refusing because they moved.
#[test]
fn undo_after_pull_leaves_worktree_branches_rebased() {
    let env = worktrees_behind_target_scenario();
    let tips_before = env.invoke_git("rev-parse A B");
    env.but("pull").assert().success();
    let worktree_tips = env.invoke_git("rev-parse wt-inside wt-outside");

    env.but("undo").assert().success();

    assert_eq!(
        env.invoke_git("rev-parse A B"),
        tips_before,
        "undo must restore the workspace's branches"
    );
    assert_eq!(
        env.invoke_git("rev-parse wt-inside wt-outside"),
        worktree_tips,
        "undo must leave the worktrees' branches where the pull put them"
    );
}

/// Put a commit adding `upstream.txt` on `origin/main`, for the next fetch to find.
fn add_upstream_commit(env: &Sandbox) {
    env.invoke_git(
        "config --replace-all remote.origin.fetch +refs/heads/main:refs/remotes/origin/main",
    );
    env.invoke_git("remote set-url origin .");
    env.invoke_git("checkout main");
    env.file("upstream.txt", "upstream\n");
    env.invoke_git("add upstream.txt");
    env.invoke_git("commit -m upstream-change");
    env.invoke_git("checkout gitbutler/workspace");
}

fn contains_target(env: &Sandbox, branch: &str) -> bool {
    env.invoke_git(&format!("merge-base origin/main {branch}")) == rev_parse(env, "origin/main")
}

#[test]
fn pull_points_worktree_conflicts_at_their_branch() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("two-stacks");
    env.setup_metadata(&["A", "B"]);
    // The first read archives every worktree already on disk.
    env.but("status").assert().success();
    env.invoke_bash(format!(
        r#"
        git worktree add -q -b wt-conflict "{wt}" main
        (cd "{wt}" && echo worktree >upstream.txt && git add upstream.txt && git commit -q -m "add upstream.txt in worktree")
        "#,
        wt = env.app_data_dir().join("worktrees/wt-conflict").display()
    ));
    add_upstream_commit(&env);

    env.but("pull").assert().success().stdout_eq(str![[r#"
...
  wt-conflict - conflicted
      [..] add upstream.txt in worktree

To resolve conflicts:
  `wt-conflict` is in a worktree. Run `but resolve conflicts wt-conflict`, then `but resolve apply <path>:<N> --commit wt-conflict`

To undo this operation:
  Run `but undo`

"#]]);

    // Without a target, the lookup finds the worktree's commit, so nothing claims all is well.
    let conflicts = str![[r#"
Conflicts in commit [..] on branch wt-conflict

upstream.txt
── conflict 1 of 1
<<< ours (new base)
upstream
||| base

>>> theirs (this commit)
worktree

Resolve with `but resolve apply <path>[:<N>] --ours|--theirs` or pipe mixed content into `but resolve apply <path>:<N>`. `but resolve --ai` resolves everything at once.

"#]];
    env.but("resolve conflicts")
        .assert()
        .success()
        .stdout_eq(conflicts.clone());
    env.but("resolve conflicts wt-conflict")
        .assert()
        .success()
        .stdout_eq(conflicts);

    // The listing names the commit as `but status` does.
    let status = status_json(&env);
    let commit = status["worktrees"][0]["branches"][0]["commits"]
        .as_array()
        .expect("the worktree lane lists its commits")
        .iter()
        .find(|commit| commit["conflicted"].as_bool() == Some(true))
        .and_then(|commit| commit["cliId"].as_str())
        .expect("the worktree holds a conflicted commit");
    env.but("resolve").assert().success().stdout_eq(format!(
        r#"Found conflicted commits:

Branch: wt-conflict
  ● {commit} [conflict] add upstream.txt in worktree

Run `but resolve conflicts <branch>` to see a branch's conflicts and how to resolve them.
"#
    ));

    // Edit mode can't check that commit out, so it points at the route that works.
    env.but(format!("resolve {commit}"))
        .assert()
        .failure()
        .stderr_eq(str![[r#"
Error: Commit [..] can't be checked out for resolution because it is not on a branch applied to the workspace.

Hint: Run `but resolve conflicts [..]`, then `but resolve apply <path>:<N> --commit [..]`. Deletions, renames and binary files can't be resolved this way

"#]]);

    env.but("resolve apply upstream.txt --ours")
        .assert()
        .success();
    env.but("resolve conflicts")
        .assert()
        .success()
        .stdout_eq(str![[r#"
No conflicted commits found.

"#]]);
}

/// A commit conflicting on a lower branch of a worktree's lane, and a detached worktree's commit,
/// which has no branch to go by.
#[test]
fn resolve_finds_conflicts_on_lower_branches_and_detached_worktrees() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("two-stacks");
    env.setup_metadata(&["A", "B"]);
    // The first read archives every worktree already on disk.
    env.but("status").assert().success();
    env.invoke_bash(format!(
        r#"
        git worktree add -q -b wt-top "{lower}" main
        (cd "{lower}" && echo worktree >upstream.txt && git add upstream.txt && git commit -q -m "lower commit" && git branch wt-lower \
          && echo top >top.txt && git add top.txt && git commit -q -m "top commit")
        git worktree add -q --detach "{detached}" main
        (cd "{detached}" && echo detached >upstream.txt && git add upstream.txt && git commit -q -m "detached commit")
        "#,
        lower = env.app_data_dir().join("worktrees/wt-top").display(),
        detached = env.app_data_dir().join("worktrees/wt-detached").display(),
    ));
    add_upstream_commit(&env);
    env.but("pull").assert().success();

    // A branch includes the conflicts below it, as in a workspace stack.
    for branch in ["wt-lower", "wt-top"] {
        env.but(format!("resolve conflicts {branch}"))
            .assert()
            .success()
            .stdout_eq(str![[r#"
Conflicts in commit [..] on branch wt-[..]
...
>>> theirs (this commit)
worktree
...
"#]]);
    }
    env.but("resolve conflicts wt-detached")
        .assert()
        .success()
        .stdout_eq(str![[r#"
Conflicts in commit [..] on branch wt-detached
...
>>> theirs (this commit)
detached
...
"#]]);
}

/// A worktree can rest on another, whose conflicts then have to go first: resolving them can
/// conflict the commit above again. Lanes follow the worktrees' names, so the branch names here
/// sort the other way around.
#[test]
fn resolve_conflicts_starts_with_the_worktree_another_rests_on() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("two-stacks");
    env.setup_metadata(&["A", "B"]);
    // The first read archives every worktree already on disk.
    env.but("status").assert().success();
    env.invoke_bash(format!(
        r#"
        git worktree add -q -b z-parent "{parent}" main
        (cd "{parent}" && echo parent >upstream.txt && git add upstream.txt && git commit -q -m "parent commit")
        git worktree add -q -b a-child "{child}" z-parent
        (cd "{child}" && echo child >upstream.txt && git commit -q -am "child commit")
        "#,
        parent = env.app_data_dir().join("worktrees/first").display(),
        child = env.app_data_dir().join("worktrees/second").display(),
    ));
    add_upstream_commit(&env);
    env.but("pull").assert().success();

    env.but("resolve conflicts")
        .assert()
        .success()
        .stdout_eq(str![[r#"
Conflicts in commit [..] on branch z-parent
...
>>> theirs (this commit)
parent

1 other conflicted commit exists — scope with `but resolve conflicts <branch>`.
...
"#]]);
}

/// A worktree branch without conflicts is an ordinary "nothing to do".
#[test]
fn resolve_conflicts_on_a_clean_worktree_branch_reports_none() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("two-stacks");
    env.setup_metadata(&["A", "B"]);
    // The first read archives every worktree already on disk.
    env.but("status").assert().success();
    add_worktree_with_commit(&env, "wt-clean", "main");

    env.but("resolve conflicts wt-clean")
        .assert()
        .success()
        .stdout_eq(str![[r#"
Branch "wt-clean" has no conflicted commits.

"#]]);
}

#[test]
fn pull_rebases_worktrees_and_workspace() {
    let env = worktrees_behind_target_scenario();

    env.but("pull").assert().success().stdout_eq(str![[r#"

Found 1 upstream commits on origin/main
   526bb83 upstream-change

Updating 4 active branches...

Rebase successful

Summary
────────
  A - rebased
  B - rebased
  wt-inside - rebased
  wt-outside - rebased

To undo this operation:
  Run `but undo`

"#]]);

    env.but("status").assert().success().stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊ ╭┄ wt:@ [uncommitted] {wt-inside} (no changes)
┊ ├┄ wt [wt-inside]
┊ ●   nsn add W
┊╭╯
┊├┄ g0 [A]
┊●   tpm add A
├╯
┊
┊╭┄ h0 [B]
┊●   lrm add B
├╯
┊
┊╭┄ i0:@ [uncommitted] {wt-detached} (no changes)
┊├┄ i0 (no commits)
├╯ 0dc3733 (1 commit behind origin/main)
┊
┊╭┄ ou:@ [uncommitted] {wt-outside} (no changes)
┊├┄ ou [wt-outside]
┊●   swk add W
├╯
┊
┴ 526bb83 (common base, main, origin/main) 2000-01-02 upstream-change

Hint: run `but help` for all commands

"#]]);
    for branch in ["A", "B", "wt-inside", "wt-outside"] {
        assert!(
            contains_target(&env, branch),
            "{branch} should have been rebased onto the target"
        );
    }
    assert!(
        env.app_data_dir()
            .join("worktrees/wt-outside/upstream.txt")
            .exists(),
        "the worktree's checkout follows its rebased branch"
    );
}

#[test]
fn pull_update_workspace_leaves_worktrees_on_the_target_for_later() {
    let env = worktrees_behind_target_scenario();

    env.but("pull --update=workspace")
        .assert()
        .success()
        .stdout_eq(str![[r#"

Found 1 upstream commits on origin/main
   526bb83 upstream-change

Updating 3 active branches...

Rebase successful

Summary
────────
  A - rebased
  B - rebased
  wt-inside - rebased

To undo this operation:
  Run `but undo`

"#]]);
    for branch in ["A", "B", "wt-inside"] {
        assert!(
            contains_target(&env, branch),
            "{branch} is in the workspace or stacked on it, so it was rebased"
        );
    }
    assert!(
        !contains_target(&env, "wt-outside"),
        "a worktree resting on the target is not part of the workspace"
    );

    // The workspace is current, so only the lanes of the worktrees left on the old target say
    // how far behind they are, and the hint names the one a pull would move.
    env.but("status").assert().success().stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊ ╭┄ wt:@ [uncommitted] {wt-inside} (no changes)
┊ ├┄ wt [wt-inside]
┊ ●   nsn add W
┊╭╯
┊├┄ g0 [A]
┊●   tpm add A
├╯
┊
┊╭┄ h0 [B]
┊●   lrm add B
├╯
┊
┊╭┄ i0:@ [uncommitted] {wt-detached} (no changes)
┊├┄ i0 (no commits)
├╯ 0dc3733 (1 commit behind origin/main)
┊
┊╭┄ ou:@ [uncommitted] {wt-outside} (no changes)
┊├┄ ou [wt-outside]
┊●   swk add W
├╯ 0dc3733 (1 commit behind origin/main)
┊
┴ 526bb83 (common base, main, origin/main) 2000-01-02 upstream-change

Hint: wt-outside is behind origin/main; run `but pull` to update it

"#]]);
    let wt_outside_base = status_json(&env)["worktrees"]
        .as_array()
        .unwrap()
        .iter()
        .find(|wt| wt["name"] == "wt-outside")
        .unwrap()["base"]
        .clone();
    assert_eq!(
        wt_outside_base["behind"], 1,
        "the worktree's base lacks the one upstream commit"
    );

    env.but("pull --update=worktrees")
        .assert()
        .success()
        .stdout_eq(str![[r#"

No new upstream commits found

Updating 1 active branches...

Rebase successful

Summary
────────
  wt-outside - rebased

To undo this operation:
  Run `but undo`

"#]]);
    assert!(
        contains_target(&env, "wt-outside"),
        "the worktree catches up although the workspace is already up to date"
    );

    env.but("pull").assert().success().stdout_eq(str![[r#"

No new upstream commits found

Everything is up to date

"#]]);
}

#[test]
fn pull_update_worktrees_leaves_the_workspace_for_later() {
    let env = worktrees_behind_target_scenario();

    env.but("pull --update=worktrees")
        .assert()
        .success()
        .stdout_eq(str![[r#"

Found 1 upstream commits on origin/main
   526bb83 upstream-change

Updating 1 active branches...

Rebase successful

Summary
────────
  wt-outside - rebased

To undo this operation:
  Run `but undo`

"#]]);
    assert!(
        contains_target(&env, "wt-outside"),
        "a worktree resting on the target was rebased"
    );
    for branch in ["A", "B", "wt-inside"] {
        assert!(
            !contains_target(&env, branch),
            "{branch} is in the workspace or stacked on it, so it was left alone"
        );
    }
    env.but("status").assert().success().stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊ ╭┄ wt:@ [uncommitted] {wt-inside} (no changes)
┊ ├┄ wt [wt-inside]
┊ ●   nsn add W
┊╭╯
┊├┄ g0 [A]
┊●   tpm add A
├╯
┊
┊╭┄ h0 [B]
┊●   lrm add B
├╯
┊
┊╭┄ i0:@ [uncommitted] {wt-detached} (no changes)
┊├┄ i0 (no commits)
├╯
┊
┊╭┄ ou:@ [uncommitted] {wt-outside} (no changes)
┊├┄ ou [wt-outside]
┊●   swk add W
├╯ 526bb83 (origin/main)
┊
┊● 526bb83 (main, upstream: origin/main) 1 new commit (checked 0 seconds ago)
├╯ 0dc3733 (common base) 2000-01-02 add M

Hint: origin/main moved ahead; run `but pull` to update the workspace

"#]]);

    env.but("pull --update=workspace")
        .assert()
        .success()
        .stdout_eq(str![[r#"

Found 1 upstream commits on origin/main
   526bb83 upstream-change

Updating 3 active branches...

Rebase successful

Summary
────────
  A - rebased
  B - rebased
  wt-inside - rebased

To undo this operation:
  Run `but undo`

"#]]);
    for branch in ["A", "B", "wt-inside"] {
        assert!(
            contains_target(&env, branch),
            "{branch} catches up although the stored target already advanced"
        );
    }
}

#[test]
fn single_branch_pull_update_worktrees_leaves_main_checked_out_for_later() {
    let env = single_branch_integration_scenario();
    add_worktree_with_commit(&env, "wt-outside", "main");
    let main = rev_parse(&env, "main");
    // A remote whose `main` has a commit `main` lacks, for the next fetch to find.
    let upstream = env.invoke_git(&format!(
        "commit-tree {main}^{{tree}} -p {main} -m upstream-change"
    ));
    let remote = env.app_data_dir().join("remote.git");
    let remote = shell_words::quote(&remote.display().to_string()).into_owned();
    env.invoke_git(&format!("init -q --bare {remote}"));
    env.invoke_git(&format!("push -q {remote} {upstream}:refs/heads/main"));
    env.invoke_git(&format!("remote set-url origin {remote}"));
    assert_ne!(
        rev_parse(&env, "origin/main"),
        upstream,
        "the commit is only on the remote until a fetch"
    );

    env.but("pull --update=worktrees").assert().success();
    assert!(
        contains_target(&env, "wt-outside"),
        "a worktree resting on the target was rebased"
    );
    assert_eq!(
        rev_parse(&env, "HEAD"),
        main,
        "main is the checkout here, which only updating the workspace moves"
    );

    env.but("pull --update=workspace").assert().success();
    assert_eq!(
        rev_parse(&env, "HEAD"),
        upstream,
        "main follows the target once the workspace is updated"
    );
}

#[test]
fn pull_check_previews_only_what_update_selects() {
    let env = worktrees_behind_target_scenario();

    env.but("pull --check --update=worktrees")
        .assert()
        .success()
        .stdout_eq(str![[r#"

Base branch:	origin/main
Upstream:	1 new commits on origin/main

  526bb83 upstream-change 

Branch Status
  [ok] wt-outside

Run `but pull` to update your branches

"#]]);
    env.but("pull --check")
        .assert()
        .success()
        .stdout_eq(str![[r#"

Base branch:	origin/main
Upstream:	1 new commits on origin/main

  526bb83 upstream-change 

Branch Status
  [ok] A
  [ok] B
  [ok] wt-inside
  [ok] wt-outside

Run `but pull` to update your branches

"#]]);
}

#[test]
fn pull_leaves_a_worktree_detached_when_its_commit_landed() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("two-stacks");
    env.setup_metadata(&["A", "B"]);
    // The first read archives every worktree already on disk.
    env.but("status").assert().success();
    let wt = env.app_data_dir().join("worktrees/wt-detached");
    env.invoke_bash(format!(
        r#"
        git worktree add -q --detach "{wt}" main
        cd "{wt}" && echo landed >landed.txt && git add landed.txt && git commit -q -m "add landed"
        "#,
        wt = wt.display()
    ));
    add_upstream_commit(&env);
    env.invoke_bash(format!(
        r#"
        git checkout -q main
        git cherry-pick "$(git -C "{wt}" rev-parse HEAD)"
        git checkout -q gitbutler/workspace
        "#,
        wt = wt.display()
    ));

    env.but("pull").assert().success();

    let worktree = gix::open(&wt).unwrap();
    assert!(
        worktree.head().unwrap().is_detached(),
        "it had no branch checked out before, so it has none after"
    );
    assert_eq!(
        worktree.head_id().unwrap().to_string(),
        rev_parse(&env, "origin/main"),
        "its only commit landed, so nothing is left on top of the upstream"
    );

    env.invoke_bash(
        "git update-ref refs/heads/main $(git commit-tree main^{tree} -p main -m next)",
    );
    // Git refuses to fetch into `origin/main` if a worktree has it checked out.
    env.but("pull").assert().success();
}

#[test]
fn pull_reports_conflicts_in_a_detached_worktree() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("two-stacks");
    env.setup_metadata(&["A", "B"]);
    // The first read archives every worktree already on disk.
    env.but("status").assert().success();
    // `add local` conflicts with the upstream commit while `add other` on top of it applies
    // cleanly: a worktree cannot check out a conflicted commit, and so cannot end on one.
    but_testsupport::invoke_bash_at_dir(
        &format!(
            r#"
        git worktree add -q --detach "{wt}" main
        (cd "{wt}" &&
          echo local >upstream.txt && git add upstream.txt && git commit -q -m "add local" &&
          echo other >other.txt && git add other.txt && git commit -q -m "add other")
        "#,
            wt = env.app_data_dir().join("worktrees/wt-detached").display()
        ),
        env.projects_root(),
    );
    add_upstream_commit(&env);

    env.but("pull --check")
        .assert()
        .success()
        .stdout_eq(str![[r#"

Base branch:	origin/main
Upstream:	1 new commits on origin/main

  526bb83 upstream-change 

Branch Status
  [ok] A
  [ok] B
  [conflict - rebasable] wt-detached

Run `but pull` to update your branches

"#]]);
    env.but("pull").assert().success().stdout_eq(str![[r#"

Found 1 upstream commits on origin/main
   526bb83 upstream-change

Updating 3 active branches...

Rebase resulted in some conflicts

Summary
────────
  A - rebased
  B - rebased
  wt-detached - conflicted
      [..] [conflict] add local

To resolve conflicts:
  `wt-detached` is in a worktree. Run `but resolve conflicts wt-detached`, then `but resolve apply <path>:<N> --commit wt-detached`

To undo this operation:
  Run `but undo`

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
├╯
┊
┊╭┄ i0:@ [uncommitted] {wt-detached} (no changes)
┊├┄ i0
┊●   wqu add other
┊●   qnu add local (no changes) {conflicted}
├╯
┊
┴ 526bb83 (common base, main, origin/main) 2000-01-02 upstream-change

Hint: run `but help` for all commands

"#]]);
}

fn git_ref_exists(env: &Sandbox, ref_name: &str) -> bool {
    env.open_repo()
        .try_find_reference(ref_name)
        .unwrap()
        .is_some()
}

fn rev_parse(env: &Sandbox, spec: &str) -> String {
    let values = rev_parse_all(env, spec);
    let [value] = values.as_slice() else {
        panic!("expected exactly one rev for {spec}, got {values:?}");
    };
    value.clone()
}

fn rev_parse_all(env: &Sandbox, spec: &str) -> std::vec::Vec<std::string::String> {
    env.invoke_git(&format!("rev-parse {spec}"))
        .lines()
        .map(str::to_owned)
        .collect()
}

/// Merging a PR with `gh pr merge --delete-branch` deletes the local branch as well, so `but pull`
/// finds the merged commits in a lane without a name.
fn merged_and_deleted_branch_scenario() -> Sandbox {
    let env = Sandbox::init_scenario_with_target_and_default_settings(
        "pull-one-of-two-stacks-integrated",
    );
    env.setup_metadata_at_target(&["A", "B"], "origin/main");
    env
}

#[test]
fn pull_drops_a_merged_stack_whose_branch_was_deleted() {
    let env = merged_and_deleted_branch_scenario();
    commit_file(&env, "C");
    env.invoke_git("branch -D A");

    env.but("pull").assert().success();

    assert_eq!(
        rev_parse_all(&env, "gitbutler/workspace^@"),
        rev_parse_all(&env, "C B"),
        "only the remaining stacks are in the workspace"
    );
    env.but("status").assert().success().stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [C]
┊◐   tyk add C
├╯
┊
┊╭┄ h0 [B]
┊◐   lrm add B
├╯
┊
┴ 26ecc90 (common base, main, origin/main) 2000-01-02 add upstream

Hint: run `but help` for all commands

"#]]);
}

#[test]
fn pull_update_worktrees_keeps_a_merged_stack_whose_branch_was_deleted_for_later() {
    let env = merged_and_deleted_branch_scenario();
    commit_file(&env, "C");
    // The first read archives every worktree already on disk.
    env.but("status").assert().success();
    add_worktree_with_commit(&env, "wt-feature", "B^");
    env.invoke_git("branch -D A");
    let parents_before = rev_parse_all(&env, "gitbutler/workspace^@");

    env.but("pull --update worktrees").assert().success();

    assert_eq!(
        rev_parse_all(&env, "gitbutler/workspace^@"),
        parents_before,
        "no stack has the target yet, so dropping the lane would remove its files"
    );
    assert!(env.projects_root().join("A").exists());
    assert_eq!(
        rev_parse(&env, "wt-feature^"),
        rev_parse(&env, "origin/main"),
        "the worktree is updated"
    );
}

#[test]
fn pull_checks_out_the_only_stack_left_after_a_merged_branch_was_deleted() {
    let env = merged_and_deleted_branch_scenario();
    env.invoke_git("branch -D A");

    env.but("pull").assert().success();

    assert_eq!(env.invoke_git("symbolic-ref --short HEAD"), "B");
    assert_eq!(
        rev_parse(&env, "B^"),
        rev_parse(&env, "origin/main"),
        "the stack is rebased onto the target"
    );
}

/// Point `gitbutler/workspace` to a workspace commit with the tree of `tree` and the given `parents`.
fn recreate_workspace_commit(env: &Sandbox, tree: &str, parents: &str) {
    let message = env.invoke_git("log -1 --format=%B gitbutler/workspace");
    let commit = env.invoke_git(&format!(
        "commit-tree {tree}^{{tree}} {parents} -m '{message}'"
    ));
    env.invoke_git(&format!("reset --hard {commit}"));
}

#[test]
fn pull_drops_a_workspace_parent_the_target_already_has() {
    let env = merged_and_deleted_branch_scenario();
    commit_file(&env, "C");
    let old_target = rev_parse(&env, "B^");
    env.invoke_git("branch -D A");
    recreate_workspace_commit(&env, "HEAD", &format!("-p {old_target} -p B -p C"));

    env.but("pull").assert().success();

    assert_eq!(
        rev_parse_all(&env, "gitbutler/workspace^@"),
        rev_parse_all(&env, "C B"),
        "the old target is no stack, so it doesn't stay in the workspace"
    );
}

#[test]
fn pull_moves_a_workspace_with_nothing_but_a_deleted_merged_branch_to_the_target() {
    let env = Sandbox::init_scenario_with_target_and_default_settings(
        "pull-one-of-two-stacks-integrated",
    );
    env.setup_metadata_at_target(&["A"], "origin/main");
    recreate_workspace_commit(&env, "A", "-p A");
    env.invoke_git("branch -D A B");

    env.but("pull").assert().success();

    assert_eq!(
        rev_parse_all(&env, "HEAD^@"),
        rev_parse_all(&env, "origin/main"),
        "the workspace rests on the updated target"
    );
}

#[test]
fn pull_drops_a_merged_stack_that_only_other_refs_point_to() {
    // Neither ref is a branch in the workspace.
    for other_ref in ["refs/remotes/origin/A", "refs/heads/gitbutler/target"] {
        let env = merged_and_deleted_branch_scenario();
        commit_file(&env, "C");
        env.invoke_git(&format!("update-ref {other_ref} A"));
        env.invoke_git("branch -D A");

        env.but("pull").assert().success();

        assert_eq!(
            rev_parse_all(&env, "gitbutler/workspace^@"),
            rev_parse_all(&env, "C B"),
            "{other_ref} doesn't keep the merged stack in the workspace"
        );
    }
}

#[test]
fn pull_keeps_merged_files_when_a_deleted_merged_branch_is_all_that_is_left() {
    let env = merged_and_deleted_branch_scenario();
    env.invoke_git("branch -D A");
    env.invoke_git("checkout -q --detach origin/main");
    env.invoke_git("merge -q --no-ff -m 'merge B' B");
    env.invoke_git("update-ref refs/remotes/origin/main HEAD");
    env.invoke_git("checkout -q gitbutler/workspace");

    env.but("pull").assert().success();

    assert_eq!(
        rev_parse_all(&env, "HEAD^@"),
        rev_parse_all(&env, "origin/main"),
        "the workspace rests on the updated target"
    );
    assert!(
        env.projects_root().join("B").exists(),
        "the file of the branch that was just merged stays"
    );
}

#[test]
fn pull_updates_the_files_when_only_stacked_empty_branches_are_left() {
    let env = Sandbox::init_scenario_with_target_and_default_settings(
        "pull-one-of-two-stacks-integrated",
    );
    env.setup_metadata_at_target(&["A", "B"], "B^");
    env.but("unapply B").assert().success();
    env.but("branch new lower").assert().success();
    env.but("branch new upper --above lower").assert().success();

    env.but("pull").assert().success();

    assert!(
        env.projects_root().join("upstream").exists(),
        "the files of the updated target are checked out"
    );
}

#[test]
fn pull_keeps_stacked_empty_branches_that_are_up_to_date() {
    let env = Sandbox::init_scenario_with_target_and_default_settings(
        "pull-one-of-two-stacks-integrated",
    );
    env.setup_metadata_at_target(&["A", "B"], "B^");
    env.but("unapply B").assert().success();
    env.but("branch new old-lower").assert().success();
    env.but("branch new old-upper --above old-lower")
        .assert()
        .success();
    env.but("pull").assert().success();
    env.but("branch new lower").assert().success();
    env.but("branch new upper --above lower").assert().success();

    env.but("pull").assert().success();

    assert_eq!(
        status_stack_count(&env),
        1,
        "new branches at the target aren't merged ones"
    );
}

#[test]
fn pull_keeps_stacked_empty_branches_next_to_another_stack() {
    let env = Sandbox::init_scenario_with_target_and_default_settings(
        "pull-one-of-two-stacks-integrated",
    );
    env.setup_metadata_at_target(&["A", "B"], "B^");
    env.but("branch new lower").assert().success();
    env.but("branch new upper --above lower").assert().success();

    env.but("pull").assert().success();

    assert_eq!(
        status_stack_count(&env),
        2,
        "B and the empty stack stay, only the merged A goes"
    );
}

#[test]
fn pull_update_worktrees_leaves_a_workspace_with_nothing_but_a_deleted_merged_branch() {
    let env = merged_and_deleted_branch_scenario();
    // The first read archives every worktree already on disk.
    env.but("status").assert().success();
    add_worktree_with_commit(&env, "wt-feature", "B^");
    env.invoke_git("branch -D A");
    env.but("unapply B").assert().success();
    let head = rev_parse(&env, "HEAD");

    env.but("pull --update worktrees").assert().success();

    assert_eq!(
        rev_parse(&env, "wt-feature^"),
        rev_parse(&env, "origin/main"),
        "the worktree is updated"
    );
    assert_eq!(
        rev_parse(&env, "HEAD"),
        head,
        "the workspace waits for an update of its own"
    );
}

fn status_stack_count(env: &Sandbox) -> usize {
    let status = status_json(env);
    status["stacks"].as_array().map_or(0, Vec::len)
}

fn status_branch_names(env: &Sandbox) -> Vec<String> {
    let status = status_json(env);
    status["stacks"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|stack| stack["branches"].as_array().into_iter().flatten())
        .filter_map(|branch| branch["name"].as_str().map(str::to_owned))
        .collect()
}

fn branch_has_conflicted_commit(env: &Sandbox, branch_name: &str) -> bool {
    let status = status_json(env);
    status["stacks"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|stack| stack["branches"].as_array().into_iter().flatten())
        .filter(|branch| branch["name"].as_str() == Some(branch_name))
        .flat_map(|branch| branch["commits"].as_array().into_iter().flatten())
        .any(|commit| commit["conflicted"].as_bool() == Some(true))
}

fn status_json(env: &Sandbox) -> serde_json::Value {
    let output = env
        .but("status --json")
        .allow_json()
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    serde_json::from_slice(&output).unwrap()
}

/// A repository without a remote, in the managed workspace, with branches `one` and `two`.
fn sandbox_without_remote_with_two_branches() -> Sandbox {
    let env = Sandbox::empty();
    env.but("init --commit").assert().success();
    env.but("switch --workspace").assert().success();
    env.file("one.txt", "one\n");
    env.but("commit -b one -m 'add one'").assert().success();
    env.file("two.txt", "two\n");
    env.but("commit -b two -m 'add two'").assert().success();
    env
}

/// Without a remote, the target is the local `main`. After merging branches into it with git,
/// `but pull` removes them, just as it does for branches merged upstream.
#[test]
fn pull_without_remote_removes_branches_merged_into_main() {
    let env = sandbox_without_remote_with_two_branches();
    env.invoke_bash("git switch -q main && git merge -q one && git merge -q --no-edit two");

    env.but("pull")
        .env("NO_BG_TASKS", "1")
        .assert()
        .success()
        .stderr_eq(str![])
        .stdout_eq(str![[r#"

Found 2 new commits on main
   [..] Merge branch 'two'
   [..] add one

Updating 1 active branches...

Rebase successful

Branch one has been merged into main and removed

Summary
────────
  one - integrated

To undo this operation:
  Run `but undo`

"#]]);

    // Both branches are gone, and HEAD stays on main.
    snapbox::assert_data_eq!(
        env.git_log(),
        str![[r#"
*   [..] (gitbutler/workspace) GitButler Workspace Commit
|/  
| | * [..] (HEAD -> main) Merge branch 'two'
| |/| 
| |/  
|/|   
* | [..] add two
| * [..] add one
|/  
* [..] (gitbutler/target) Initial commit

"#]]
    );
    env.but("status")
        .env("NO_BG_TASKS", "1")
        .assert()
        .success()
        .stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┴ [..] (common base, main, HEAD) 2000-01-02 Merge branch 'two'

Hint: run `but branch new` to create a new branch to work on

"#]]);
}

/// Without a remote, `main` can move while the workspace stays checked out. `but pull` then
/// removes the branch now on `main` and rebases the others onto it, and `--check` reports it.
#[test]
fn pull_without_remote_updates_the_workspace_onto_main() {
    let env = sandbox_without_remote_with_two_branches();
    env.invoke_git("update-ref refs/heads/main one");

    env.but("pull --check")
        .env("NO_BG_TASKS", "1")
        .assert()
        .success()
        .stderr_eq(str![])
        .stdout_eq(str![[r#"

Base branch:	main
Incoming:	1 new commits on main

  [..] add one

Branch Status
  [ok] two
  [integrated] one

Run `but pull` to update your branches

"#]]);

    env.but("pull")
        .env("NO_BG_TASKS", "1")
        .assert()
        .success()
        .stderr_eq(str![])
        .stdout_eq(str![[r#"

Found 1 new commits on main
   [..] add one

Updating 2 active branches...

Rebase successful

Branch one has been merged into main and removed

Summary
────────
  two - rebased
  one - integrated

To undo this operation:
  Run `but undo`

"#]]);

    // one is gone and two now sits on main.
    snapbox::assert_data_eq!(
        env.git_log(),
        str![[r#"
* [..] (HEAD -> two) add two
* [..] (main) add one
* [..] (gitbutler/target) Initial commit

"#]]
    );

    env.but("pull")
        .env("NO_BG_TASKS", "1")
        .assert()
        .success()
        .stderr_eq(str![])
        .stdout_eq(str![[r#"

No new commits found

Everything is up to date

"#]]);
}

/// A target without an upstream has nothing to fetch, so an unreachable, unrelated remote must not
/// stop `but pull` from updating onto the local `main`.
#[test]
fn pull_without_upstream_ignores_unrelated_remotes() {
    let env = sandbox_without_remote_with_two_branches();
    env.invoke_git("remote add broken /nonexistent/path/broken.git");
    env.invoke_git("update-ref refs/heads/main one");

    env.but("pull --check")
        .env("NO_BG_TASKS", "1")
        .assert()
        .success();
    env.but("pull").env("NO_BG_TASKS", "1").assert().success();

    // one is gone and two now sits on main.
    snapbox::assert_data_eq!(
        env.git_log(),
        str![[r#"
* [..] (HEAD -> two) add two
* [..] (main) add one
* [..] (gitbutler/target) Initial commit

"#]]
    );
}

/// The local-only version of `pull_update_worktrees_leaves_the_workspace_for_later`: pulling only
/// the worktrees moves the stored target to `main`, and a later workspace pull must still find the
/// branches behind it.
#[test]
fn pull_without_remote_update_worktrees_leaves_the_workspace_for_later() {
    let env = sandbox_without_remote_with_two_branches();
    // The first read archives every worktree already on disk.
    env.but("status").assert().success();
    add_worktree_with_commit(&env, "wt-inside", "one");
    add_worktree_with_commit(&env, "wt-outside", "main");
    // Advance main with a commit none of the branches have.
    env.invoke_bash(
        r#"blob=$(echo main | git hash-object -w --stdin)
tree=$( (git ls-tree main; printf '100644 blob %s\tmain.txt\n' "$blob") | git mktree)
git update-ref refs/heads/main "$(git commit-tree "$tree" -p main -m main-change)""#,
    );
    let contains_main = |branch: &str| {
        env.invoke_git(&format!("merge-base main {branch}")) == env.invoke_git("rev-parse main")
    };

    env.but("pull --update=worktrees")
        .env("NO_BG_TASKS", "1")
        .assert()
        .success()
        .stdout_eq(str![[r#"

Found 1 new commits on main
   [..] main-change

Updating 1 active branches...

Rebase successful

Summary
────────
  wt-outside - rebased

To undo this operation:
  Run `but undo`

"#]]);
    assert!(
        contains_main("wt-outside"),
        "a worktree resting on the target was rebased"
    );
    for branch in ["one", "two", "wt-inside"] {
        assert!(
            !contains_main(branch),
            "{branch} is in the workspace or stacked on it, so it was left alone"
        );
    }

    env.but("pull --check --update=workspace")
        .env("NO_BG_TASKS", "1")
        .assert()
        .success()
        .stdout_eq(str![[r#"

Base branch:	main
Incoming:	1 new commits on main

  [..] main-change 

Branch Status
  [ok] two
  [ok] one
  [ok] wt-inside

Run `but pull` to update your branches

"#]]);
    env.but("pull --update=workspace")
        .env("NO_BG_TASKS", "1")
        .assert()
        .success()
        .stdout_eq(str![[r#"

Found 1 new commits on main
   [..] main-change

Updating 3 active branches...

Rebase successful

Summary
────────
  two - rebased
  one - rebased
  wt-inside - rebased

To undo this operation:
  Run `but undo`

"#]]);
    for branch in ["one", "two", "wt-inside"] {
        assert!(
            contains_main(branch),
            "{branch} catches up although the stored target already advanced"
        );
    }
}

#[test]
fn pull_without_the_target_on_the_remote_names_the_next_command() {
    let env = Sandbox::empty();
    env.invoke_bash(
        "git init --bare --initial-branch=main remote.git\n\
         git clone remote.git repo\n\
         git -C repo commit --allow-empty -m first",
    );

    for command in ["pull", "pull --check", "pull --json"] {
        env.but(format!("-C repo {command}"))
            .assert()
            .failure()
            .stdout_eq(str![""])
            .stderr_eq(str![[r#"
Error: There is nothing to pull, as 'origin/main' doesn't exist.

Hint: Run `but push` to publish your commits

"#]]);
    }

    // With other branches there, the remote may have renamed the target.
    env.invoke_git("-C repo push origin main:other");
    env.but("-C repo pull")
        .assert()
        .failure()
        .stderr_eq(str![[r#"
Error: There is nothing to pull, as 'origin/main' doesn't exist.

Hint: Run `but config target <remote>/<branch>` to choose a branch that the remote has, or `but push main` to publish 'main'

"#]]);
}

#[test]
fn pull_puts_local_commits_on_an_unrelated_upstream() {
    // Someone else was first to push to the empty repository this is a clone of.
    let on_main = clone_of_empty_repo_with_commit();
    put_unrelated_main_on_remote(&on_main, "theirs.txt");

    let on_branches = clone_of_empty_repo_with_commit();
    on_branches.file("second.txt", "content\n");
    on_branches
        .but("commit -b feature -m second")
        .assert()
        .success();
    on_branches.file("third.txt", "content\n");
    on_branches
        .but("commit -b other -m third")
        .assert()
        .success();
    put_unrelated_main_on_remote(&on_branches, "theirs.txt");

    // The remote was only added once there were commits, and there is a branch on it already.
    let linked = Sandbox::empty();
    linked.file("first.txt", "content\n");
    linked.invoke_bash(
        "git init -q -b main . && git add . && git commit -q -m first
        git init -q --bare -b main .git/remote.git
        git remote add origin \"$PWD/.git/remote.git\"",
    );
    put_unrelated_main_on_remote(&linked, "theirs.txt");
    linked.invoke_bash(
        "git fetch -q origin && git branch -q -u origin/main
        git switch -q -c feature && git commit -q --allow-empty -m second",
    );
    linked
        .but("commit --empty -b other -m third")
        .assert()
        .success();

    for (env, branch, expected) in [
        (on_main, "main", "first\ntheirs"),
        (on_branches, "feature", "second\nfirst\ntheirs"),
        (linked, "feature", "second\nfirst\ntheirs"),
    ] {
        let branches = "for-each-ref refs/heads/main refs/heads/feature refs/heads/other";
        let before = env.invoke_git(branches);
        env.but("pull").assert().success();
        env.but("undo").assert().success();
        assert_eq!(env.invoke_git(branches), before, "undo covers every branch");

        env.but("pull").assert().success();
        assert_eq!(
            env.invoke_git(&format!("log --format=%s {branch}")),
            expected,
            "no commit is lost"
        );
        assert_eq!(
            env.invoke_git("ls-files first.txt theirs.txt"),
            "first.txt\ntheirs.txt",
            "and neither are their files"
        );

        env.but("push").assert().success();
        assert_eq!(
            env.invoke_git("log --format=%s origin/main"),
            "first\ntheirs",
            "the commit that was on the remote stays there"
        );
    }
}

#[test]
fn pull_keeps_local_commits_if_an_unrelated_upstream_was_merged_by_hand() {
    let env = clone_of_empty_repo_with_commit();
    put_unrelated_main_on_remote(&env, "theirs.txt");
    env.invoke_git("pull -q --no-rebase --no-edit --allow-unrelated-histories origin main");

    env.but("pull").assert().success();
    env.but("push").assert().success();
    assert_eq!(
        env.invoke_git("log --format=%s origin/main"),
        "first\ntheirs"
    );
}

#[test]
fn pull_keeps_the_first_commit_of_a_branch_if_main_moved_to_an_unrelated_upstream() {
    let env = clone_of_empty_repo_with_commit();
    env.but("commit --empty -b feature -m second")
        .assert()
        .success();
    put_unrelated_main_on_remote(&env, "theirs.txt");
    env.invoke_bash("git fetch -q && git branch -q -f main origin/main");

    env.but("pull").assert().success();
    assert_eq!(
        env.invoke_git("log --format=%s feature"),
        "second\nfirst\ntheirs"
    );
}

#[test]
fn pull_works_without_upstream_after_the_history_was_restarted() {
    let env = Sandbox::empty();
    env.invoke_bash("git init -q -b main . && git commit -q --allow-empty -m first");
    env.but("status").assert().success();
    env.invoke_bash(
        "git switch -q --orphan fresh && git commit -q --allow-empty -m restarted
        git branch -q -D main && git branch -m main",
    );

    env.but("pull").assert().success();
    assert_eq!(env.invoke_git("log --format=%s"), "restarted");
}

#[test]
fn pull_reports_conflicts_with_an_unrelated_upstream() {
    let env = clone_of_empty_repo_with_commit();
    put_unrelated_main_on_remote(&env, "first.txt");

    env.but("pull").assert().success().stdout_eq(str![[r#"

Found 1 upstream commits on origin/main
   9e3980b theirs

Updating 1 active branches...

Rebase resulted in some conflicts

Summary
────────
  main - conflicted
      [..] [conflict] first

To resolve conflicts:
  1. Run `but resolve conflicts` to show the conflicts of the oldest conflicted commit
  2. Resolve each conflict with `but resolve apply`, as that output describes

To undo this operation:
  Run `but undo`

"#]]);
}

#[test]
fn pull_leaves_out_history_that_an_unrelated_one_replaced_upstream() {
    let env = clone_of_empty_repo_with_commit();
    env.but("push").assert().success();
    env.file("second.txt", "content\n");
    env.but("commit -b feature -m second").assert().success();
    put_unrelated_main_on_remote(&env, "theirs.txt");

    env.but("pull").assert().success();
    assert_eq!(
        env.invoke_git("log --format=%s"),
        "second\ntheirs",
        "the first commit was upstream, and was removed there"
    );
}

#[test]
fn pull_works_after_a_rewrite_that_pruned_the_old_history() {
    let env = clone_of_empty_repo_with_commit();
    env.but("push").assert().success();
    env.but("commit --empty -b feature -m second")
        .assert()
        .success();
    // As `git filter-repo` and a force push do.
    env.invoke_bash(
        r#"git update-ref refs/heads/main "$(git commit-tree -m rewritten main^{tree})"
        git update-ref refs/heads/gitbutler/target main
        git reset -q --hard "$(git commit-tree -m second -p main main^{tree})"
        git push -q -f origin main
        git for-each-ref --format='delete %(refname)' refs/gitbutler | git update-ref --stdin
        git reflog expire --expire=now --all && git gc -q --prune=now
        ! git cat-file -e "$(git config gitbutler.project.targetCommitId)""#,
    );
    env.but("status").assert().success();

    env.invoke_bash(
        r#"cd "$(git remote get-url origin)"
        git update-ref refs/heads/main "$(git commit-tree -m theirs -p main main^{tree})""#,
    );
    env.but("pull").assert().success();
    assert_eq!(
        env.invoke_git("log --format=%s"),
        "second\ntheirs\nrewritten"
    );
}

#[test]
fn pull_leaves_a_branch_with_a_history_of_its_own_alone() {
    let env = clone_of_empty_repo_with_commit();
    env.invoke_bash("git switch -q --orphan gh-pages && git commit -q --allow-empty -m pages");
    put_unrelated_main_on_remote(&env, "theirs.txt");

    env.but("pull").assert().success();
    assert_eq!(env.invoke_git("log --format=%s"), "pages");
}

/// Git starts a branch on what was last fetched, which is newer than where `but pull` stopped.
#[test]
fn pull_keeps_branches_started_on_a_newer_target() {
    let env = clone_of_empty_repo_with_commit();
    env.but("push").assert().success();
    push_theirs(&env);
    env.invoke_git("fetch -q");
    // A branch that landed by a fast-forward is on a commit that the target was at, too.
    add_worktree_with_commit(&env, "landed", "origin/main");
    env.invoke_git("push -q origin landed:main");
    let idle = shell_quote_path(&env.app_data_dir().join("idle"));
    env.invoke_git(&format!("worktree add -q -b idle {idle} origin/main"));
    env.invoke_git("switch -q -c checked-out main");
    env.invoke_git("rebase -q origin/main");
    push_theirs(&env);

    env.but("pull").assert().success();

    assert_eq!(
        env.invoke_git("for-each-ref refs/heads --format=%(refname:short) --points-at origin/main"),
        "a-branch-1\nchecked-out\nidle\nmain",
        "the landed branch made way for a new one, and the others moved along"
    );
    assert_eq!(env.invoke_git("branch --show-current"), "checked-out");
    assert_eq!(
        env.invoke_git(&format!("-C {idle} branch --show-current")),
        "idle"
    );
}

#[test]
fn pull_moves_a_checked_out_branch_started_on_a_newer_target() {
    for get_target in ["pull", "fetch"] {
        let env = clone_of_empty_repo_with_commit();
        env.but("push").assert().success();
        push_theirs(&env);
        env.invoke_git(&format!("{get_target} -q"));
        env.invoke_git("switch -q -c idle origin/main");

        for _ in 0..2 {
            push_theirs(&env);
            env.but("pull").assert().success();

            assert_eq!(
                env.invoke_git("branch --points-at origin/main --format=%(HEAD)%(refname:short)"),
                "*idle\n main",
                "after git {get_target}"
            );
        }
    }
}

#[test]
fn pull_keeps_the_checked_out_branch_next_to_one_started_on_a_newer_target() {
    let env = clone_of_empty_repo_with_commit();
    env.but("push").assert().success();
    push_theirs(&env);
    env.invoke_git("pull -q");
    env.invoke_git("branch idle main");
    add_worktree_with_commit(&env, "work", "main");
    env.but("branch new checked-out").assert().success();
    push_theirs(&env);
    env.invoke_git("fetch -q origin main:main");

    env.but("pull").assert().success();

    assert_eq!(
        env.invoke_git("branch --points-at origin/main --format=%(HEAD)%(refname:short)"),
        "*checked-out\n main"
    );
}

#[test]
fn pull_succeeds_with_a_branch_started_on_the_checked_out_landed_one() {
    let env = clone_of_empty_repo_with_commit();
    env.but("push").assert().success();
    env.invoke_git("switch -q -c landed");
    env.invoke_git("commit -q --allow-empty -m mine");
    env.invoke_git("push -q origin landed:main");
    env.invoke_git("fetch -q origin main:main");
    env.invoke_git("branch idle main");
    add_worktree_with_commit(&env, "work", "main");
    push_theirs(&env);
    env.invoke_git("fetch -q origin main:main");

    env.but("pull").assert().success();

    assert_eq!(env.invoke_git("branch --show-current"), "landed");
    assert_eq!(env.invoke_git("log --format=%s origin/main..work"), "add W");
    assert_eq!(env.invoke_git("log --format=%s work..origin/main"), "");
}

/// `other` and the target both lead through `idle`, which must stay in the workspace.
#[test]
fn pull_keeps_a_lane_started_on_a_newer_target() {
    let env = clone_of_empty_repo_with_commit();
    env.but("push").assert().success();
    push_theirs(&env);
    env.invoke_git("fetch -q");
    env.invoke_git("switch -q -c other origin/main");
    env.invoke_git("commit -q --allow-empty -m other");
    env.invoke_git("switch -q -c idle origin/main");
    env.but("apply other").assert().success();
    push_theirs(&env);

    env.but("pull").assert().success().stdout_eq(str![[r#"

Found 1 upstream commits on origin/main
   [..] theirs

Updating 2 active branches...

Rebase successful

Summary
────────
  other - rebased
  idle - rebased

To undo this operation:
  Run `but undo`

"#]]);

    env.but("status").assert().success().stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ ot [other] [HEAD]
┊●   [..] other (no changes)
┊│
┊├┄ id [idle] (no commits)
├╯
┊
┴ [..] (common base, main, origin/main) 2000-01-02 theirs

Hint: run `but help` for all commands

"#]]);
}

/// It started on commits that are new to us, which together with it change only what the first did.
#[test]
fn pull_keeps_a_revert_started_on_a_newer_target() {
    let env = clone_of_empty_repo_with_commit();
    env.but("push").assert().success();
    env.invoke_bash(
        "git switch -q --detach
         for file in one two; do echo $file > $file && git add $file && git commit -q -m $file; done
         git push -q origin HEAD:main
         git switch -q -c undo-two && git revert HEAD",
    );

    env.but("pull").assert().success();

    assert_eq!(
        env.invoke_git("log --format=%s undo-two"),
        "Revert \"two\"\ntwo\none\nfirst"
    );
}

#[test]
fn pull_follows_a_force_push_to_the_target() {
    let rewritten = "$(git commit-tree -m rewritten -p main~1 main^{tree})";
    for (branch, replacement, upstream) in [
        ("main", rewritten, "rewritten\nfirst"),
        ("main", "main~1", "first"),
        ("feature", rewritten, "rewritten\nfirst"),
        ("gitbutler/workspace", rewritten, "rewritten\nfirst"),
    ] {
        let env = clone_of_empty_repo_with_commit();
        env.invoke_git("commit -q --allow-empty -m second");
        env.but("push").assert().success();
        env.but("pull").assert().success();
        if branch != "main" {
            env.but("commit --empty -b feature -m own")
                .assert()
                .success();
        }
        if branch == "gitbutler/workspace" {
            env.but("branch new other").assert().success();
        }
        assert_eq!(env.invoke_git("branch --show-current"), branch);
        env.invoke_bash(format!(
            r#"cd "$(git remote get-url origin)" && git update-ref refs/heads/main {replacement}"#
        ));

        env.but("pull").assert().success().stdout_eq(str![[r#"
...
origin/main doesn't have all commits you were based on, as after a force push
...
"#]]);
        env.but("undo").assert().success();
        assert_eq!(
            env.invoke_git("log --format=%s main"),
            "second\nfirst",
            "undo brings the local target back, with {branch} checked out"
        );
        env.but("pull").assert().success();
        env.but("push").assert().success();

        for target in ["main", "origin/main"] {
            assert_eq!(
                env.invoke_git(&format!("log --format=%s {target}")),
                upstream,
                "{target} has what was force-pushed, with {branch} checked out"
            );
        }
        if branch != "main" {
            assert_eq!(
                env.invoke_git("log --format=%s feature"),
                format!("own\n{upstream}")
            );
        }
    }
}

#[test]
fn pull_keeps_a_local_target_with_its_own_commits_after_a_force_push() {
    let env = clone_of_empty_repo_with_commit();
    env.but("push").assert().success();
    env.but("commit --empty -b feature -m second")
        .assert()
        .success();
    // It was upstream for a moment, but the workspace never took it from there.
    env.invoke_bash(
        r#"git update-ref refs/heads/main "$(git commit-tree -m own -p main main^{tree})"
        git push -q origin main
        git push -q -f origin "$(git commit-tree -m theirs -p main~1 main^{tree}):main""#,
    );

    env.but("pull").assert().success();
    assert_eq!(env.invoke_git("log --format=%s main"), "own\nfirst");
    assert_eq!(
        env.invoke_git("log --format=%s feature"),
        "second\ntheirs\nfirst"
    );
}

#[test]
fn pull_keeps_a_local_target_from_before_it_had_an_upstream() {
    let env = Sandbox::empty();
    env.invoke_bash(
        r#"git init -q -b main . && git commit -q --allow-empty -m first
        git init -q --bare -b main .git/remote.git
        git push -q .git/remote.git "$(git commit-tree -m theirs -p main main^{tree}):refs/heads/main"
        git commit -q --allow-empty -m own"#,
    );
    env.but("commit --empty -b feature -m second")
        .assert()
        .success();
    env.invoke_bash(
        r#"git remote add origin "$PWD/.git/remote.git"
        git fetch -q origin && git branch -q -u origin/main main"#,
    );

    env.but("pull").assert().success();
    assert_eq!(env.invoke_git("log --format=%s main"), "own\nfirst");
}

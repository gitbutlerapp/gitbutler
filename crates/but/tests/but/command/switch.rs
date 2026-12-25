use snapbox::{assert_data_eq, str};

use crate::utils::CommandExt as _;
use crate::utils::Sandbox;

#[test]
fn switch_runs_post_checkout() {
    for hooks_path in [".git/hooks", ".custom-hooks"] {
        let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
        env.setup_metadata(&["A"]);
        env.invoke_git(&format!("config core.hooksPath {hooks_path}"));
        env.file(
            format!("{hooks_path}/post-checkout"),
            "#!/bin/sh\nprintf '%s\\n' \"$@\" > .git/checkout-args\ngit symbolic-ref HEAD >> .git/checkout-args\n",
        );
        env.invoke_bash(format!("chmod +x {hooks_path}/post-checkout"));

        for target in ["A", "A", "main", "--workspace"] {
            let old_head = env.invoke_git("rev-parse HEAD");
            env.but(format!("switch {target}")).assert().success();
            let new_head = env.invoke_git("rev-parse HEAD");
            let head_ref = env.invoke_git("symbolic-ref HEAD");
            assert_eq!(
                std::fs::read_to_string(env.projects_root().join(".git/checkout-args")).unwrap(),
                format!("{old_head}\n{new_head}\n1\n{head_ref}\n"),
                "hook receives checkout arguments and runs after HEAD changes"
            );
        }
    }
}

#[test]
fn switch_does_not_run_post_checkout_when_checkout_fails_or_workspace_is_unchanged() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);
    env.file(
        ".git/hooks/post-checkout",
        "#!/bin/sh\ntouch .git/hook-ran\n",
    );
    env.invoke_bash("chmod +x .git/hooks/post-checkout");

    env.but("switch --workspace").assert().success();
    env.but("switch nonexistent").assert().failure();
    env.file("A", "uncommitted changes");
    env.but("switch main").assert().failure();
    assert!(
        !env.projects_root().join(".git/hook-ran").exists(),
        "neither a failed checkout nor an unchanged workspace should run hooks"
    );
}

#[test]
fn switch_post_checkout_failure_keeps_checkout() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);
    env.file(
        ".git/hooks/post-checkout",
        "#!/bin/sh\necho hook-failed >&2\nexit 1\n",
    );
    env.invoke_bash("chmod +x .git/hooks/post-checkout");
    env.but("switch A").assert().failure().stderr_eq(str![[r#"
Error: Post-checkout hook failed (exit status: 1): hook-failed

"#]]);
    assert_eq!(
        env.invoke_git("symbolic-ref HEAD"),
        "refs/heads/A",
        "hook failure must not undo checkout"
    );
}

fn status_json(env: &crate::utils::Sandbox) -> serde_json::Value {
    let output = env.but("status --json").allow_json().output().unwrap();
    serde_json::from_slice(&output.stdout)
        .map_err(|err| anyhow::anyhow!("status output should be valid JSON: {err}"))
        .unwrap()
}

fn assert_workspace_status(env: &crate::utils::Sandbox) {
    env.but("status")
        .assert()
        .success()
        .stderr_eq(str![])
        .stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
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
fn switches_to_existing_branch_by_short_name() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);

    assert_workspace_status(&env);

    env.but("switch A")
        .assert()
        .success()
        .stderr_eq(str![])
        .stdout_eq(str![[r#"
Switched to branch 'A'

"#]]);

    assert_eq!(env.invoke_git("rev-parse --abbrev-ref HEAD"), "A");
}

#[test]
fn switches_to_existing_branch_by_full_ref() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);

    assert_workspace_status(&env);
    // A slip like `git branch refs/heads/A` makes such a branch, which must not be taken for `A`.
    env.invoke_git("update-ref refs/heads/refs/heads/A main");

    env.but("switch refs/heads/A")
        .assert()
        .success()
        .stderr_eq(str![])
        .stdout_eq(str![[r#"
Switched to branch 'A'

"#]]);

    assert_eq!(env.invoke_git("rev-parse --abbrev-ref HEAD"), "A");
}

#[test]
fn switches_to_existing_branch_with_remote_like_name() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);

    env.invoke_git("branch origin/main main");

    env.but("switch origin/main")
        .assert()
        .success()
        .stderr_eq(str![])
        .stdout_eq(str![[r#"
Switched to branch 'origin/main'

"#]]);

    assert_eq!(
        env.invoke_git("rev-parse --symbolic-full-name HEAD"),
        "refs/heads/origin/main"
    );
}

#[test]
fn switches_to_existing_branch_by_workspace_cli_id() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);

    assert_workspace_status(&env);

    let status = status_json(&env);
    let branch_cli_id = status["stacks"][0]["branches"][0]["cliId"]
        .as_str()
        .expect("branch cli id should exist");

    env.but(format!("switch {branch_cli_id}"))
        .assert()
        .success()
        .stderr_eq(str![])
        .stdout_eq(str![[r#"
Switched to branch 'A'

"#]]);

    assert_eq!(env.invoke_git("rev-parse --abbrev-ref HEAD"), "A");
}

#[test]
fn switching_to_lower_branch_only_shows_it_in_single_branch_mode() {
    let env = crate::utils::Sandbox::init_scenario_with_target_and_default_settings(
        "one-stack-two-dependent-branches",
    );
    env.setup_single_stack_metadata_at_target(&["B", "A"], "origin/main");

    // The managed workspace shows the complete stack before switching.
    env.but("status")
        .assert()
        .success()
        .stderr_eq(str![])
        .stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [B]
┊●   wwm add B
┊│
┊├┄ h0 [A]
┊●   tpm add A
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);

    env.but("switch A").assert().success();

    assert_eq!(env.invoke_git("rev-parse --abbrev-ref HEAD"), "A");
    // Switching to A should hide B above it from single-branch status.
    env.but("status")
        .assert()
        .success()
        .stderr_eq(str![])
        .stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [A] [HEAD]
┊●   tpm add A
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);
}

#[test]
fn switching_to_reordered_empty_branch_preserves_lower_branches() {
    let env = crate::utils::Sandbox::init_scenario_with_target_and_default_settings("zero-stacks");
    env.but("branch new A").assert().success();
    env.but("branch new B").assert().success();
    env.but("branch new D --above A").assert().success();
    env.but("branch new C --above D").assert().success();
    env.but("move A --above D").assert().success();

    env.but("status")
        .assert()
        .success()
        .stderr_eq(str![])
        .stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [B] (no commits)
├╯
┊
┊╭┄ h0 [C] (no commits)
┊│
┊├┄ i0 [A] (no commits)
┊│
┊├┄ j0 [D] (no commits)
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);

    env.but("switch A")
        .assert()
        .success()
        .stderr_eq(str![])
        .stdout_eq(str![[r#"
Switched to branch 'A'

"#]]);
    assert_eq!(env.invoke_git("rev-parse --abbrev-ref HEAD"), "A");

    env.but("status")
        .assert()
        .success()
        .stderr_eq(str![])
        .stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [A] [HEAD] (no commits)
┊│
┊├┄ h0 [D] (no commits)
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);
}

#[test]
fn switches_back_to_workspace() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);
    env.invoke_git("checkout A");

    env.but("switch --workspace")
        .assert()
        .success()
        .stderr_eq(str![])
        .stdout_eq(str![[r#"
Switched to workspace

"#]]);

    assert_eq!(
        env.invoke_git("rev-parse --abbrev-ref HEAD"),
        "gitbutler/workspace"
    );

    assert_workspace_status(&env);
}

#[test]
fn bare_switch_requires_terminal_input() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);

    env.but("switch")
        .assert()
        .failure()
        .stdout_eq(str![])
        .stderr_eq(str![[r#"
Error: Terminal input not available. Specify a branch or use `--workspace`

"#]]);

    assert_eq!(
        env.invoke_git("rev-parse --abbrev-ref HEAD"),
        "gitbutler/workspace",
        "missing terminal input must not switch branches"
    );
}

#[test]
fn rejects_workspace_with_target() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);

    env.but("switch --workspace A")
        .assert()
        .failure()
        .stdout_eq(str![])
        .stderr_eq(str![[r#"
error: the argument '--workspace' cannot be used with '[TARGET]'

Usage: but switch --workspace [TARGET]

For more information, try '--help'.

"#]]);
}

#[test]
fn switches_to_a_branch_only_a_remote_has() {
    // Git allows this name, and unlike `origin/HEAD` it's a branch.
    for name in ["feature/HEAD", "origin/feature/HEAD"] {
        let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
        env.setup_metadata(&["A"]);
        env.invoke_git("update-ref refs/remotes/origin/feature/HEAD A");
        // A tag doesn't hide the branch.
        env.invoke_git(&format!("tag {name} main"));

        env.but(format!("switch {name}"))
            .assert()
            .success()
            .stderr_eq(str![])
            .stdout_eq(str![[r#"
Switched to branch 'feature/HEAD'

"#]]);

        assert_eq!(
            env.invoke_git("rev-parse --symbolic-full-name HEAD @{upstream}"),
            "refs/heads/feature/HEAD\nrefs/remotes/origin/feature/HEAD",
            "`{name}` creates a local branch that tracks the remote's"
        );
    }
}

#[test]
fn local_branch_goes_before_cli_id_and_that_before_a_remote_branch() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);
    assert_workspace_status(&env);
    env.invoke_git("update-ref refs/remotes/origin/g0 main");

    env.but("switch g0").assert().success();
    assert_eq!(env.invoke_git("symbolic-ref HEAD"), "refs/heads/A");

    env.invoke_git("branch g0 main");
    env.but("switch g0").assert().success();
    assert_eq!(env.invoke_git("symbolic-ref HEAD"), "refs/heads/g0");
}

#[test]
fn a_branch_of_several_remotes_needs_the_remote_name() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);
    env.invoke_git("remote add upstream .");
    env.invoke_git("update-ref refs/remotes/origin/remote-feature main");
    env.invoke_git("update-ref refs/remotes/upstream/remote-feature A");

    env.but("switch remote-feature")
        .assert()
        .failure()
        .stdout_eq(str![])
        .stderr_eq(str![[r#"
Error: Several remotes have a branch 'remote-feature': origin/remote-feature, upstream/remote-feature

Hint: Include the remote's name, such as 'origin/remote-feature'

"#]]);

    env.but("switch upstream/remote-feature").assert().success();
    assert_eq!(
        env.invoke_git("rev-parse --symbolic-full-name HEAD @{upstream}"),
        "refs/heads/remote-feature\nrefs/remotes/upstream/remote-feature"
    );

    // The local branch now has the commits of `upstream`.
    env.but("switch origin/remote-feature")
        .assert()
        .failure()
        .stdout_eq(str![])
        .stderr_eq(str![[r#"
Error: A local branch 'remote-feature' already exists

Hint: Run `but switch remote-feature` to switch to it

"#]]);
}

#[test]
fn rejects_names_it_cannot_switch_to() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);
    env.invoke_git("config --add remote.origin.fetch +refs/pull/*/head:refs/remotes/pr/*");
    env.invoke_git("update-ref refs/remotes/pr/7 A");
    env.invoke_git("update-ref refs/remotes/origin/A/nested A");
    env.invoke_git("update-ref refs/remotes/origin/gitbutler/workspace A");
    env.invoke_bash("echo no reference > .git/COMMIT_EDITMSG");
    let before = env.invoke_git("for-each-ref");

    let not_found = "\nHint: Run `but branch list` to see the branches, or `but pull --check` first to fetch new ones from the remote\n";
    for (name, error, hint) in [
        (
            "origin/nope",
            "Could not find branch: 'origin/nope'",
            not_found,
        ),
        // Each remote has a reference of this name.
        ("HEAD", "Could not find branch: 'HEAD'", not_found),
        // Git takes an all-caps name for a file in `.git`.
        (
            "COMMIT_EDITMSG",
            "Could not find branch: 'COMMIT_EDITMSG'",
            not_found,
        ),
        (
            "pr/7",
            "Cannot create a local branch for 'pr/7'",
            "\nHint: Run `but worktree new <branch> -A refs/remotes/pr/7` to start a branch from it\n",
        ),
        (
            "origin/gitbutler/workspace",
            "The branch name 'gitbutler/workspace' is reserved",
            "\nHint: Run `but switch --workspace` to switch to your workspace\n",
        ),
        (
            "A/nested",
            "Branch name 'A/nested' collides with existing branch 'A'",
            "",
        ),
    ] {
        env.but(format!("switch {name}"))
            .assert()
            .failure()
            .stdout_eq(str![])
            .stderr_eq(format!("Error: {error}\n{hint}"));
    }
    assert_eq!(env.invoke_git("for-each-ref"), before);
}

#[test]
fn rejects_non_branch_cli_id() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);

    let status = status_json(&env);
    let commit_cli_id = status["stacks"][0]["branches"][0]["commits"][0]["cliId"]
        .as_str()
        .expect("commit cli id should exist");

    env.but(format!("switch {commit_cli_id}"))
        .assert()
        .failure()
        .stdout_eq(str![])
        .stderr_eq(str![[r#"
Error: Could not find branch: 'tpm'

Hint: Run `but branch list` to see the branches, or `but pull --check` first to fetch new ones from the remote

"#]]);
}

#[test]
fn switching_to_workspace_creates_workspace_if_necessary() {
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

    // no workspace exists
    assert_data_eq!(
        env.git_log(),
        str![[r#"
* b1540e5 (HEAD -> main, origin/main, origin/HEAD) M
* e31e6ca add init

"#]]
    );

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
┴ b1540e5 (common base, main, origin/main) 2000-01-02 M

Hint: run `but branch new` to create a new branch to work on

"#]]);

    // workspace exists
    assert_data_eq!(
        env.git_log(),
        str![[r#"
* be6b55d (HEAD -> gitbutler/workspace) GitButler Workspace Commit
* b1540e5 (origin/main, origin/HEAD, main, gitbutler/target) M
* e31e6ca add init

"#]]
    );
}

#[test]
fn switching_back_to_workspace_after_committing_in_single_branch_mode() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("two-stacks");
    env.setup_metadata(&["A", "B"]);

    env.but("status")
        .assert()
        .success()
        .stderr_eq(str![])
        .stdout_eq(str![[r#"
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
    env.but("commit -b A -m one").assert().success();
    env.but("commit -b A -m two").assert().success();

    env.but("status")
        .assert()
        .success()
        .stderr_eq(str![])
        .stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [A] [HEAD]
┊●   ppx two (no changes)
┊●   orn one (no changes)
┊●   tpm add A
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);

    assert_data_eq!(
        env.git_log(),
        str![[r#"
* e1df4fe (HEAD -> A) two
* 4a5164c one
| *   c128bce (gitbutler/workspace) GitButler Workspace Commit
| |/  
| |/  
|/|   
* | 9477ae7 add A
| * d3e2ba3 (B) add B
|/  
* 0dc3733 (origin/main, origin/HEAD, main, gitbutler/target) add M

"#]]
    );

    env.but("switch --workspace").assert().success();

    env.but("status")
        .assert()
        .success()
        .stderr_eq(str![])
        .stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [A]
┊●   ppx two (no changes)
┊●   orn one (no changes)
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

    assert_data_eq!(
        env.git_log(),
        str![[r#"
*   6769ac6 (HEAD -> gitbutler/workspace) GitButler Workspace Commit
|/  
| * d3e2ba3 (B) add B
* | e1df4fe (A) two
* | 4a5164c one
* | 9477ae7 add A
|/  
* 0dc3733 (origin/main, origin/HEAD, main, gitbutler/target) add M

"#]]
    );
}

#[test]
fn switching_back_to_workspace_when_already_in_workspace() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("zero-stacks");
    env.setup_metadata(&[]);

    env.but("switch --workspace")
        .assert()
        .success()
        .stdout_eq(str![[r#"
Already on workspace

"#]]);
}

#[test]
fn switching_back_to_workspace_that_conflicts_with_checked_out_branch() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("zero-stacks");
    env.setup_metadata(&[]);

    env.file("one", "one content");
    env.but("commit -b one -m 'add one'").assert().success();

    env.file("two", "two content");
    env.but("commit -b two -m 'add two'").assert().success();

    env.file("three", "three content");
    env.but("commit -b three -m 'add three'").assert().success();

    env.but("switch one").assert().success();
    env.file("two", "different two content");
    env.but("commit -m 'add two'").assert().success();

    env.but("switch --workspace")
        .assert()
        .success()
        .stdout_eq(str![[r#"
Switched to workspace

⚠ Failed to apply 'two' due to conflicts with existing stack

"#]]);

    env.but("status -f")
        .assert()
        .success()
        .stderr_eq(str![])
        .stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ th [three]
┊●   owr add three
┊│     owr:o A three
├╯
┊
┊╭┄ on [one]
┊●   llm add two
┊│     llm:t A two
┊●   onv add one
┊│     onv:k A one
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);
}

#[test]
fn switching_back_to_workspace_that_conflicts_with_multiple_branches() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("zero-stacks");
    env.setup_metadata(&[]);

    env.file("one", "one content");
    env.but("commit -b one -m 'add one'").assert().success();

    env.file("two", "two content");
    env.but("commit -b two -m 'add two'").assert().success();

    env.file("three", "three content");
    env.but("commit -b three -m 'add three'").assert().success();

    env.but("switch one").assert().success();
    env.file("two", "different two content");
    env.but("commit -m 'add two'").assert().success();

    env.but("switch three").assert().success();
    env.file("two", "different two content yet again");
    env.but("commit -m 'add two'").assert().success();

    env.but("switch --workspace")
        .assert()
        .success()
        .stdout_eq(str![[r#"
Switched to workspace

⚠ Failed to apply 'two', 'one' due to conflicts with existing stacks

"#]]);

    env.but("status -f")
        .assert()
        .success()
        .stderr_eq(str![])
        .stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ th [three]
┊●   uov add two
┊│     uov:t A two
┊●   owr add three
┊│     owr:o A three
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);
}

#[test]
fn switching_back_to_empty_workspace() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("zero-stacks");
    env.setup_metadata(&[]);

    env.but("branch new --switch").assert().success();
    env.but("commit --no-message").assert().success();

    env.but("switch --workspace")
        .assert()
        .success()
        .stdout_eq(str![[r#"
Switched to workspace

"#]]);

    env.but("status -f")
        .assert()
        .success()
        .stderr_eq(str![])
        .stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ br [a-branch-1]
┊●   tqv (no commit message) (no changes)
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);

    assert_data_eq!(
        env.git_log(),
        str![[r#"
* 24b9239 (HEAD -> gitbutler/workspace) GitButler Workspace Commit
* f41568d (a-branch-1) 
* 0dc3733 (origin/main, origin/HEAD, main, gitbutler/target) add M

"#]]
    );
}

#[test]
fn switching_back_to_workspace_from_main_when_workspace_exists() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);

    env.but("switch main").assert().success();

    env.but("switch --workspace")
        .assert()
        .success()
        .stdout_eq(str![[r#"
Switched to workspace

"#]]);

    env.but("status -f")
        .assert()
        .success()
        .stderr_eq(str![])
        .stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [A]
┊●   tpm add A
┊│     tpm:t A A
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but help` for all commands

"#]]);

    assert_data_eq!(
        env.git_log(),
        str![[r#"
* d4b6a25 (HEAD -> gitbutler/workspace) GitButler Workspace Commit
* 9477ae7 (A) add A
* 0dc3733 (origin/main, origin/HEAD, main, gitbutler/target) add M

"#]]
    );
}

#[test]
fn switching_back_to_workspace_ignores_deleted_branch() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);

    env.but("switch main").assert().success();
    // External deletion leaves A in the saved workspace metadata.
    env.invoke_git("branch -D A");

    // This shouldn't break switching back to the workspace.
    env.but("switch --workspace")
        .assert()
        .success()
        .stderr_eq(str![])
        .stdout_eq(str![[r#"
Switched to workspace

"#]]);

    assert_eq!(
        env.invoke_git("symbolic-ref HEAD"),
        "refs/heads/gitbutler/workspace",
        "restoring with no surviving branches must still check out the workspace"
    );
    env.but("status -f")
        .assert()
        .success()
        .stderr_eq(str![])
        .stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but branch new` to create a new branch to work on

"#]]);
}

#[test]
fn switching_back_to_workspace_from_main_with_existing_empty_workspace() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("zero-stacks");
    env.setup_metadata(&[]);

    env.but("switch main").assert().success();

    env.but("switch --workspace")
        .assert()
        .success()
        .stdout_eq(str![[r#"
Switched to workspace

"#]]);

    env.but("status -f")
        .assert()
        .success()
        .stderr_eq(str![])
        .stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: run `but branch new` to create a new branch to work on

"#]]);

    assert_data_eq!(
        env.git_log(),
        str![[r#"
* 979750e (HEAD -> gitbutler/workspace) GitButler Workspace Commit
* 0dc3733 (origin/main, origin/HEAD, main, gitbutler/target) add M

"#]]
    );
}

#[test]
fn switching_back_to_workspace_from_main_with_conflicts() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("zero-stacks");
    env.setup_metadata(&[]);

    env.file("one", "content of one");

    env.but("commit -b one -m 'add one'").assert().success();
    env.but("switch main").assert().success();

    env.but("status -f")
        .assert()
        .success()
        .stderr_eq(str![])
        .stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┴ 0dc3733 (common base, main, origin/main, HEAD) 2000-01-02 add M

Hint: run `but branch new` to create a new branch to work on

"#]]);

    // intentionally dont commit this file to cause conflicts
    env.file("one", "different content of one");

    // The workspace is entered even though the uncommitted file conflicts with `one`.
    env.but("switch --workspace")
        .assert()
        .success()
        .stderr_eq(str![])
        .stdout_eq(str![[r#"
Switched to workspace

"#]]);

    env.but("status -f")
        .assert()
        .success()
        .stderr_eq(str![])
        .stdout_eq(str![[r#"
╭┄ @ [uncommitted]
┊    one {conflicted}
┊
┊╭┄ on [one]
┊●   unl add one
┊│     unl:k A one
├╯
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M
⚠ Uncommitted file conflicts: edit each file to the wanted contents (or delete it), then run `but resolve <path>...` to mark it resolved.

Hint: run `but help` for all commands

"#]]);

    assert_data_eq!(
        env.git_log(),
        str![[r#"
* f5353ae (HEAD -> gitbutler/workspace) GitButler Workspace Commit
* 72aceac (one) add one
* 0dc3733 (origin/main, origin/HEAD, main, gitbutler/target) add M

"#]]
    );

    // Nothing is lost: the uncommitted content stays in the worktree, next to the committed one.
    assert_data_eq!(
        std::fs::read_to_string(env.projects_root().join("one")).unwrap(),
        str![[r#"
<<<<<<< ours
different content of one
=======
content of one
>>>>>>> theirs

"#]]
    );
}

#[test]
fn committing_with_empty_workspace_in_single_branch_mode_creates_a_new_branch() {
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

    env.but("commit -m 'my first commit'")
        .assert()
        .success()
        .stderr_eq(str![])
        .stdout_eq(str![[r#"
Created commit lsm on new branch 'a-branch-1'

"#]]);

    env.but("status")
        .assert()
        .success()
        .stderr_eq(str![])
        .stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ br [a-branch-1] [HEAD]
┊●   lsm my first commit (no changes)
├╯
┊
┴ b1540e5 (common base, main, origin/main) 2000-01-02 M

Hint: run `but help` for all commands

"#]]);

    assert_data_eq!(
        env.git_log(),
        str![[r#"
* ca6dec0 (HEAD -> a-branch-1) my first commit
* b1540e5 (origin/main, origin/HEAD, main, gitbutler/target) M
* e31e6ca add init

"#]]
    );
}

#[test]
fn switching_in_a_linked_worktree_is_refused() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("two-stacks");
    env.setup_metadata(&["A", "B"]);
    let wt_dir = super::util::add_dirty_worktree(&env, "wt-feature", "A");

    for command in ["switch B", "switch --workspace"] {
        env.but(command)
            .current_dir(&wt_dir)
            .assert()
            .failure()
            .stdout_eq(str![])
            .stderr_eq(str![[r#"
Error: Cannot switch from worktree wt-feature

Hint: Run `but switch` from the main worktree

"#]]);
    }

    assert_eq!(
        env.invoke_git("rev-parse --abbrev-ref HEAD"),
        "gitbutler/workspace",
        "the main checkout stays on the workspace"
    );
    assert_eq!(
        env.invoke_git(&format!(
            "-C '{}' rev-parse --abbrev-ref HEAD",
            wt_dir.display()
        )),
        "wt-feature",
        "the worktree stays on its branch"
    );
}

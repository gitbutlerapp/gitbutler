use crate::utils::{CommandExt as _, Sandbox};

/// A sandbox with the bare repository `remote.git`, whose default branch is `main`.
fn sandbox_with_remote() -> Sandbox {
    let env = Sandbox::empty();
    env.invoke_bash(
        r#"
        git init -q -b main seed
        cd seed
        echo content >file
        git add file
        git commit -qm init
        git branch feature
        git clone -q --bare . ../remote.git
        "#,
    );
    env
}

#[test]
fn a_clone_is_ready_to_use() {
    let env = sandbox_with_remote();
    env.but("clone remote.git")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
Cloned into [..]/remote with target branch 'main'

Hint: run `but branch new <branch>` there to start a branch, or `but apply <branch>` to work on one from the remote

"#]])
        .stderr_eq(snapbox::str![]);
    env.but("-C remote config target --json")
        .allow_json()
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
{
  "branch": "origin/main",
  "remote_url": "[..]remote.git",
  "sha": "[..]"
}

"#]]);
    assert_eq!(
        env.invoke_git("-C remote symbolic-ref --short HEAD"),
        "main",
        "cloning leaves the default branch checked out"
    );
}

#[test]
fn paths_are_relative_to_the_directory_but_runs_in() {
    let env = sandbox_with_remote();
    env.but("-C seed clone ../remote ../new/parent/clone --json")
        .allow_json()
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
{
  "path": "[..]/new/parent/clone",
  "targetBranch": "main"
}

"#]])
        .stderr_eq(snapbox::str![]);
    assert!(
        env.projects_root().join("new/parent/clone/file").exists(),
        "missing parents of the directory are created"
    );
}

#[test]
fn an_empty_repository_is_ready_for_its_first_commit() {
    let env = Sandbox::empty();
    env.invoke_bash("git init -q --bare empty.git");
    env.but("clone empty.git")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
Cloned an empty repository into [..]/empty

Hint: add files there and run `but commit -m <message>` to create the first commit. Then publish it with `git push`, as `but push` leaves out the target branch

"#]])
        .stderr_eq(snapbox::str![]);
    env.file("empty/file", "content\n");
    env.but("-C empty commit -m first").assert().success();
    env.invoke_git("-C empty push");
    env.invoke_git("-C empty.git rev-parse main");
}

#[test]
fn a_remote_without_a_usable_default_branch() {
    let env = sandbox_with_remote();
    env.invoke_bash(
        r#"
        git -C remote.git symbolic-ref HEAD refs/heads/missing
        git -C seed switch -q -c gitbutler/workspace
        "#,
    );
    for remote in ["remote.git", "seed"] {
        env.but(format!("clone {remote} {remote}-clone"))
            .assert()
            .success()
            .stdout_eq(snapbox::str![[r#"
Cloned into [..]-clone, but the remote has no default branch to use as the target

Hint: run `git switch <branch>` there, then `but config target origin/<branch>`

"#]]);
    }
    env.invoke_git("-C remote.git-clone switch main");
    env.but("-C remote.git-clone config target origin/main")
        .assert()
        .success();
    env.but("-C remote.git-clone status")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
...
┴ [..] (common base, main, origin/main, HEAD) [..]
...
"#]]);
    env.but("clone remote.git json --json")
        .allow_json()
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
{
  "path": "[..]/json"
}

"#]]);
}

#[test]
fn a_directory_in_use_is_left_alone() {
    let env = sandbox_with_remote();
    env.but("clone remote.git seed")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: [..]/seed already exists and is not an empty directory

Hint: It is a Git repository. Run `but -C [..]/seed status` to use it, or pass another directory with `but clone <repository> <directory>`

"#]]);
    env.but("clone remote.git seed/file")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: [..]/seed/file already exists and is not an empty directory

Hint: Pass another directory with `but clone <repository> <directory>`

"#]]);
}

#[test]
fn a_directory_that_cannot_be_created() {
    let env = sandbox_with_remote();
    env.but("clone remote.git seed/file/clone")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: Can't create [..]/seed/file/clone: [..]

Hint: Pass a directory you can write to with `but clone <repository> <directory>`

"#]]);
}

#[test]
fn a_repository_that_is_not_there() {
    let env = Sandbox::empty();
    env.but("clone owner/repo")
        .assert()
        .failure()
        .stdout_eq(snapbox::str![])
        .stderr_eq(snapbox::str![[r#"
Error: fatal: repository 'owner/repo' does not exist

Hint: If it is on GitHub, run `but clone https://github.com/owner/repo`

"#]]);
    env.but("clone ../repo")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: fatal: repository '../repo' does not exist

Hint: Pass the path of a local repository, or a full URL such as `https://github.com/<owner>/<repository>`

"#]]);
    env.but("clone http://127.0.0.1:1/owner/repo")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: fatal: unable to access 'http://127.0.0.1:1/owner/repo/': [..]

Hint: Check the URL and your network connection. A private repository looks like a missing one: for access, set up a Git credential helper, use its SSH URL, or run `git clone`, which can ask for a password

"#]]);
    env.but("clone git@host.invalid:owner/repo")
        .env("GIT_SSH_COMMAND", "echo refused >&2; false")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: refused
fatal: Could not read from remote repository.

Please make sure you have the correct access rights
and the repository exists.

Hint: Check the URL and your network connection. A private repository looks like a missing one if its host doesn't know your SSH key

"#]]);
    assert!(
        !env.projects_root().join("repo").exists(),
        "a failed clone leaves nothing behind"
    );
}

#[test]
fn files_that_cannot_be_checked_out() {
    let env = sandbox_with_remote();
    env.invoke_bash(
        r#"
        cd seed
        echo "file filter=missing" >.gitattributes
        git add .gitattributes
        git commit -qm filter
        git push -q ../remote.git main
        "#,
    );
    env.but("clone remote.git")
        .env("GIT_CONFIG_COUNT", "2")
        .env("GIT_CONFIG_KEY_0", "filter.missing.smudge")
        .env("GIT_CONFIG_VALUE_0", "false")
        .env("GIT_CONFIG_KEY_1", "filter.missing.required")
        .env("GIT_CONFIG_VALUE_1", "true")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: Git cloned the repository into [..]/remote, then failed
...
warning: Clone succeeded, but checkout failed.
...
Hint: There is no need to clone again. If files are missing, fix what Git reports, then run `git -C [..]/remote restore --staged --worktree :/`

"#]]);
    env.invoke_git("-C remote restore --staged --worktree :/");
    assert_eq!(
        env.invoke_git("-C remote status --short"),
        "",
        "the hinted command brings back every file"
    );
}

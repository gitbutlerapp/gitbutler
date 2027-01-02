//! Workspace operations in repositories with clean/smudge filters, like unlocked git-crypt repositories.

use bstr::ByteSlice;

use crate::utils::Sandbox;

fn read(env: &Sandbox, path: &str) -> Vec<u8> {
    std::fs::read(env.projects_root().join(path)).unwrap()
}

#[test]
fn unapply_and_apply_write_filtered_files_in_worktree_form() {
    let env =
        Sandbox::init_scenario_with_target_and_default_settings("one-stack-with-filtered-files");
    env.setup_metadata(&["A"]);

    env.but("unapply A").assert().success();
    assert_eq!(
        read(&env, "a.secret").as_bstr(),
        "base\n",
        "unapplying restores the smudged target version"
    );
    assert_eq!(env.git_status(), "", "the smudged file matches the target");

    env.but("apply A").assert().success();
    assert_eq!(
        read(&env, "a.secret").as_bstr(),
        "changed on A\n",
        "applying writes the smudged branch version"
    );
    assert_eq!(
        env.git_status(),
        "",
        "the smudged file matches the workspace"
    );
}

#[test]
fn pull_writes_filtered_files_in_worktree_form() {
    let env =
        Sandbox::init_scenario_with_target_and_default_settings("one-stack-with-filtered-files");
    env.setup_metadata(&["A"]);

    env.but("pull").assert().success();
    assert_eq!(
        read(&env, "b.secret").as_bstr(),
        "changed upstream\n",
        "the upstream change arrives smudged"
    );
    assert_eq!(
        read(&env, "a.secret").as_bstr(),
        "changed on A\n",
        "the stack's change stays smudged"
    );
    assert_eq!(
        env.git_status(),
        "",
        "the smudged files match the updated workspace"
    );
}

/// Pull so that stack A's commit, which changes the filtered `a.secret`, conflicts on
/// `file.txt`, and return its object ID.
fn pull_conflicting_commit_with_filtered_file() -> (Sandbox, String) {
    let env = Sandbox::init_scenario_with_target_and_default_settings(
        "upstream-conflicted-with-filtered-files",
    );
    env.setup_metadata_at_target(&["A"], "refs/heads/base");
    env.invoke_git("remote set-url origin .");
    env.but("pull").assert().success();
    let commit = env.invoke_git("rev-parse A");
    (env, commit)
}

#[test]
fn resolve_cancel_restores_uncommitted_filtered_files_in_worktree_form() {
    let (env, commit) = pull_conflicting_commit_with_filtered_file();
    env.file("a.secret", "edited before resolving\n");
    env.file("untracked.txt", "untracked\n");
    env.but(format!("resolve {commit}")).assert().success();

    env.but("resolve cancel --force").assert().success();
    assert_eq!(
        read(&env, "a.secret").as_bstr(),
        "edited before resolving\n",
        "the uncommitted edit comes back smudged"
    );
}

#[test]
fn resolve_cancel_leaves_no_conflict_in_the_index() {
    let (env, commit) = pull_conflicting_commit_with_filtered_file();
    let workspace_version = env.invoke_git("show HEAD:file.txt");
    env.but(format!("resolve {commit}")).assert().success();
    env.file("file.txt", format!("{workspace_version}\n"));

    env.but("resolve cancel --force").assert().success();
    assert_eq!(
        env.git_status(),
        "",
        "a conflicted file left as the workspace has it is no longer in conflict"
    );
}

#[test]
fn resolve_cancel_that_fails_keeps_the_conflict() {
    let (env, commit) = pull_conflicting_commit_with_filtered_file();
    env.file("c.secret", "untracked before resolving\n");
    env.but(format!("resolve {commit}")).assert().success();
    let conflict = env.invoke_git("ls-files --unmerged");
    assert_ne!(conflict, "");
    let smudge = env.invoke_git("config filter.secret.smudge");
    env.invoke_git("config filter.secret.smudge false");

    env.but("resolve cancel --force").assert().failure();
    assert_eq!(
        env.invoke_git("ls-files --unmerged"),
        conflict,
        "finishing later would take the conflict for resolved otherwise"
    );

    env.invoke_git(&format!("config filter.secret.smudge '{smudge}'"));
    env.but("resolve cancel --force").assert().success();
    assert_eq!(
        read(&env, "c.secret").as_bstr(),
        "untracked before resolving\n"
    );
}

/// Make moving `HEAD` fail after everything else about it was prepared.
fn block_moving_head(env: &Sandbox) -> impl FnOnce() {
    let reflog = env.projects_root().join(".git/logs/HEAD");
    let saved = reflog.with_file_name("HEAD.saved");
    std::fs::rename(&reflog, &saved).expect("HEAD has a reflog");
    std::fs::create_dir(&reflog).expect("the name is free");
    std::fs::write(reflog.join("file"), "").expect("the directory exists");
    move || {
        std::fs::remove_dir_all(&reflog).expect("it still is a directory");
        std::fs::rename(saved, reflog).expect("the name is free");
    }
}

#[test]
fn resolve_cancel_that_cannot_move_head_keeps_the_resolution() {
    let (env, commit) = pull_conflicting_commit_with_filtered_file();
    env.file("untracked.txt", "untracked before resolving\n");
    env.but(format!("resolve {commit}")).assert().success();
    env.file("file.txt", "resolved\n");
    let unblock = block_moving_head(&env);

    env.but("resolve cancel --force").assert().failure();
    assert_eq!(read(&env, "file.txt").as_bstr(), "resolved\n");
    assert_eq!(env.invoke_git("ls-files --unmerged").lines().count(), 3);
    assert!(
        !env.projects_root().join("untracked.txt").exists(),
        "finishing would add it to the commit"
    );

    unblock();
    env.but("resolve cancel --force").assert().success();
    assert_eq!(
        read(&env, "untracked.txt").as_bstr(),
        "untracked before resolving\n"
    );
}

#[test]
fn resolve_cancel_discards_edits_that_cannot_be_read() {
    let (env, commit) = pull_conflicting_commit_with_filtered_file();
    let clean = env.invoke_git("config filter.secret.clean");
    for failure in ["filter", "permission"] {
        env.file("a.secret", "edited before resolving\n");
        env.but(format!("resolve {commit}")).assert().success();
        env.file("a.secret", "edited while resolving\n");
        env.file("c.secret", "created while resolving\n");
        if failure == "filter" {
            env.invoke_git("config filter.secret.clean false");
        } else {
            #[cfg(unix)]
            for name in ["a.secret", "c.secret"] {
                use std::os::unix::fs::PermissionsExt as _;
                let path = env.projects_root().join(name);
                std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o000)).unwrap();
            }
        }

        env.but("resolve cancel --force").assert().success();
        assert_eq!(
            read(&env, "a.secret").as_bstr(),
            "edited before resolving\n",
            "{failure}"
        );
        assert!(!env.projects_root().join("c.secret").exists(), "{failure}");
        env.invoke_git(&format!("config filter.secret.clean '{clean}'"));
        assert_eq!(env.git_status(), " M a.secret\n", "{failure}");
    }
}

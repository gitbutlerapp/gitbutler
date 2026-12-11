use std::{path::Path, process::Command};

use but_db::{DbHandle, worktrees::worktrees_with_state};

#[test]
fn submodule_of_a_linked_worktree_is_not_a_linked_worktree() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    git(root, &["init", "-q", "sub"])?;
    git(
        &root.join("sub"),
        &["commit", "-qm", "init", "--allow-empty"],
    )?;
    git(root, &["init", "-q", "parent"])?;
    git(
        &root.join("parent"),
        &["submodule", "add", "-q", "../sub", "sub"],
    )?;
    git(&root.join("parent"), &["commit", "-qm", "add submodule"])?;
    git(
        &root.join("parent"),
        &["worktree", "add", "-q", "../parent-wt"],
    )?;
    git(
        &root.join("parent-wt"),
        &["submodule", "update", "-q", "--init"],
    )?;

    let repo = gix::open(root.join("parent-wt/sub"))?;
    let mut db = DbHandle::new_in_directory(root.join("db"))?;
    assert!(worktrees_with_state(&repo, &mut db)?.is_empty());

    let linked = gix::open(root.join("parent-wt"))?;
    assert!(
        worktrees_with_state(&linked, &mut db).is_err(),
        "actual linked worktrees are still refused"
    );
    Ok(())
}

fn git(dir: &Path, args: &[&str]) -> anyhow::Result<()> {
    let status = Command::new("git")
        .current_dir(dir)
        .args([
            "-c",
            "user.name=a",
            "-c",
            "user.email=a@example.com",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "protocol.file.allow=always",
        ])
        .args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .status()?;
    anyhow::ensure!(status.success(), "git {args:?} failed");
    Ok(())
}

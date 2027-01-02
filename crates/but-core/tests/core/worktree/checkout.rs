use bstr::ByteSlice;
use but_core::{
    RepositoryExt as _,
    worktree::{checkout, safe_checkout_from_head},
};
use but_testsupport::{
    CommandExt, git, git_at_dir, git_status, open_repo, read_only_in_memory_scenario,
    visualize_commit_graph_all, visualize_disk_tree_skip_dot_git, visualize_index,
    writable_scenario, writable_scenario_slow,
};
use gix::object::tree::EntryKind;
use snapbox::prelude::*;

use crate::worktree::utils::{build_commit, commit_files};

#[test]
fn checkout_refuses_a_file_directory_conflict_before_writing() -> anyhow::Result<()> {
    let (repo, _tmp) = writable_scenario("worktree-modification-the-target-deletes");
    let target = commit_files(
        &repo,
        "replace the locally modified file with a directory",
        &[("x", None), ("x/child", Some("target\n"))],
    )?;
    let before = repo_state(&repo)?;
    let error = safe_checkout_from_head(
        target,
        &repo,
        checkout::Options {
            allow_uncommitted_changes_to_conflict_with_new_head: true,
            ..Default::default()
        },
    )
    .expect_err("a file-directory conflict must be refused even if file conflicts are allowed");

    assert!(
        error.to_string().contains("file-directory conflict"),
        "{error:#}"
    );
    assert_eq!(
        repo_state(&repo)?,
        before,
        "checkout leaves the repository intact"
    );
    Ok(())
}

#[test]
fn update_unborn_head() -> anyhow::Result<()> {
    let (repo, _tmp) = writable_scenario("unborn-empty");
    snapbox::assert_data_eq!(visualize_commit_graph_all(&repo)?, snapbox::str![""]);
    snapbox::assert_data_eq!(git_status(&repo)?, snapbox::str![""]);

    let empty_tree = repo.empty_tree().id;
    let head_commit = repo.new_commit("init", empty_tree, None::<gix::ObjectId>)?;

    let out = safe_checkout_from_head(head_commit.id, &repo, Default::default())?;
    snapbox::assert_data_eq!(
        out.to_debug(),
        snapbox::str![[r#"
Outcome {
    head_update: "Update refs/heads/main to Some(Object(Sha1(31ec8eacfba4051fd673e4fe23c775e87896a463)))",
}

"#]]
    );

    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
* 31ec8ea (HEAD -> main) init

"#]]
    );
    snapbox::assert_data_eq!(git_status(&repo)?, snapbox::str![""]);
    Ok(())
}

#[test]
fn update_unborn_head_in_sha256_repository() -> anyhow::Result<()> {
    let tmp = but_testsupport::gix_testtools::tempfile::TempDir::new()?;
    git_at_dir(tmp.path())
        .args(["init", "--object-format=sha256"])
        .run();
    let repo = open_repo(tmp.path())?;

    let empty_tree = repo.empty_tree().id;
    let head_commit = repo.new_commit("init", empty_tree, None::<gix::ObjectId>)?;
    safe_checkout_from_head(head_commit.id, &repo, Default::default())?;

    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
* 2c00519 (HEAD -> main) init

"#]]
    );
    Ok(())
}

#[test]
fn deleting_what_the_worktree_already_deleted_leaves_no_index_entry() -> anyhow::Result<()> {
    let (repo, _tmp) = writable_scenario("worktree-deletion-the-target-also-makes");
    snapbox::assert_data_eq!(
        git_status(&repo)?,
        snapbox::str![[r#"
 D x

"#]]
    );

    let target = repo.rev_parse_single("b")?.detach();
    safe_checkout_from_head(target, &repo, Default::default())?;

    // Like `git checkout b`: both sides deleted `x`, so nothing is left to show.
    snapbox::assert_data_eq!(git_status(&repo)?, snapbox::str![""]);
    snapbox::assert_data_eq!(
        visualize_index(&*repo.index()?),
        snapbox::str![[r#"
100644:2fa992c keep

"#]]
    );
    Ok(())
}

#[test]
#[cfg(unix)]
fn deleting_below_a_directory_the_worktree_turned_into_a_symlink_leaves_no_index_entry()
-> anyhow::Result<()> {
    let (repo, _tmp) = writable_scenario("worktree-dir-turned-symlink-the-target-deletes");
    let workdir = repo.workdir().expect("non-bare");
    std::os::unix::fs::symlink("elsewhere", workdir.join("d"))?;

    let target = repo.rev_parse_single("b")?.detach();
    safe_checkout_from_head(target, &repo, Default::default())?;

    // Like Git, `d/x` behind the symlink isn't in the worktree, so both sides deleted it.
    snapbox::assert_data_eq!(
        git_status(&repo)?,
        snapbox::str![[r#"
?? d

"#]]
    );
    assert_eq!(
        std::fs::read_to_string(workdir.join("elsewhere/x"))?,
        "elsewhere\n",
        "nothing behind the symlink changes"
    );
    Ok(())
}

#[test]
fn deleting_a_file_the_worktree_replaced_with_a_directory_leaves_no_index_entry()
-> anyhow::Result<()> {
    let (repo, _tmp) = writable_scenario("worktree-deletion-the-target-also-makes");
    std::fs::create_dir(repo.workdir().expect("non-bare").join("x"))?;

    let target = repo.rev_parse_single("b")?.detach();
    safe_checkout_from_head(target, &repo, Default::default())?;

    // An empty directory isn't the file, so both sides deleted `x`. Git doesn't list empty directories.
    snapbox::assert_data_eq!(git_status(&repo)?, snapbox::str![""]);
    Ok(())
}

#[test]
fn checkout_keeps_the_stages_of_an_unresolved_conflict_the_worktree_deleted() -> anyhow::Result<()>
{
    let (repo, _tmp) = writable_scenario("worktree-deletion-the-target-also-makes");
    let base = repo.rev_parse_single("HEAD:x")?.detach();
    let ours = repo.write_blob("ours\n")?.detach();
    let theirs = repo.write_blob("theirs\n")?.detach();
    but_testsupport::git(&repo)
        .args(["update-index", "--force-remove", "x"])
        .run();
    let mut info = but_testsupport::git(&repo)
        .args(["update-index", "--index-info"])
        .stdin(std::process::Stdio::piped())
        .spawn()?;
    std::io::Write::write_all(
        info.stdin.as_mut().expect("piped"),
        format!("100644 {base} 1\tx\n100644 {ours} 2\tx\n100644 {theirs} 3\tx\n").as_bytes(),
    )?;
    assert!(info.wait()?.success());
    let stages = but_testsupport::git(&repo)
        .args(["ls-files", "-s", "x"])
        .output()?
        .stdout;
    assert_eq!(stages.lines().count(), 3, "the conflict is in the index");

    let target = repo.rev_parse_single("b")?.detach();
    let _ = safe_checkout_from_head(target, &repo, Default::default());

    // Git refuses to check out over an unresolved conflict. Whatever checkout does, the
    // conflict stays.
    assert_eq!(
        but_testsupport::git(&repo)
            .args(["ls-files", "-s", "x"])
            .output()?
            .stdout
            .as_bstr(),
        stages.as_bstr()
    );
    Ok(())
}

#[test]
fn checkout_keeps_a_staged_modification_the_worktree_deleted() -> anyhow::Result<()> {
    let (repo, _tmp) = writable_scenario("worktree-deletion-the-target-also-makes");
    let x = repo.workdir().expect("non-bare").join("x");
    std::fs::write(&x, "staged\n")?;
    but_testsupport::git(&repo).args(["add", "x"]).run();
    std::fs::remove_file(&x)?;
    let staged = but_testsupport::git(&repo)
        .args(["ls-files", "-s", "x"])
        .output()?
        .stdout;

    let target = repo.rev_parse_single("b")?.detach();
    safe_checkout_from_head(target, &repo, Default::default())?;

    // `git checkout b` refuses to lose the staged content. The checkout keeps it in the index.
    assert_eq!(
        but_testsupport::git(&repo)
            .args(["ls-files", "-s", "x"])
            .output()?
            .stdout
            .as_bstr(),
        staged.as_bstr()
    );
    Ok(())
}

#[test]
fn checkout_keeps_a_staged_mode_change_the_worktree_deleted() -> anyhow::Result<()> {
    let (repo, _tmp) = writable_scenario("worktree-deletion-the-target-also-makes");
    let x = repo.workdir().expect("non-bare").join("x");
    std::fs::write(&x, "one\n")?;
    but_testsupport::git(&repo)
        .args(["update-index", "--chmod=+x", "x"])
        .run();
    std::fs::remove_file(&x)?;
    let staged = but_testsupport::git(&repo)
        .args(["ls-files", "-s", "x"])
        .output()?
        .stdout;
    assert!(staged.starts_with(b"100755"), "the mode change is staged");

    let target = repo.rev_parse_single("b")?.detach();
    safe_checkout_from_head(target, &repo, Default::default())?;

    assert_eq!(
        but_testsupport::git(&repo)
            .args(["ls-files", "-s", "x"])
            .output()?
            .stdout
            .as_bstr(),
        staged.as_bstr()
    );
    Ok(())
}

#[test]
fn checkout_keeps_a_staged_addition_the_worktree_deleted() -> anyhow::Result<()> {
    let (repo, _tmp) = writable_scenario("staged-addition-deleted-from-worktree");
    snapbox::assert_data_eq!(
        git_status(&repo)?,
        snapbox::str![[r#"
AD n

"#]]
    );

    let target = repo.rev_parse_single("b")?.detach();
    safe_checkout_from_head(target, &repo, Default::default())?;

    // Like `git checkout b`: `b` doesn't know `n`, so the staged addition stays.
    snapbox::assert_data_eq!(
        git_status(&repo)?,
        snapbox::str![[r#"
AD n

"#]]
    );
    Ok(())
}

#[test]
fn a_worktree_modification_the_target_deletes_stays_a_conflict() -> anyhow::Result<()> {
    let (repo, _tmp) = writable_scenario("worktree-modification-the-target-deletes");

    let target = repo.rev_parse_single("b")?.detach();
    let out = safe_checkout_from_head(
        target,
        &repo,
        checkout::Options {
            allow_uncommitted_changes_to_conflict_with_new_head: true,
            ..Default::default()
        },
    )?;

    // Like `git checkout -m b`, the modified file stays, conflicted with its deletion.
    // GitButler's `ours` is the worktree, so the sides are swapped compared to Git.
    assert!(out.conflict_occurred);
    snapbox::assert_data_eq!(
        std::fs::read_to_string(repo.workdir().unwrap().join("x"))?,
        snapbox::str![[r#"
two

"#]]
    );
    snapbox::assert_data_eq!(
        git_status(&repo)?,
        snapbox::str![[r#"
UD x

"#]]
    );
    Ok(())
}

#[test]
fn deleting_below_a_directory_the_worktree_turned_into_a_file_leaves_no_index_entry()
-> anyhow::Result<()> {
    let (repo, _tmp) = writable_scenario("worktree-dir-turned-file-the-target-deletes");

    let target = repo.rev_parse_single("b")?.detach();
    safe_checkout_from_head(target, &repo, Default::default())?;

    // Both sides deleted `a/b`, and the file `a` the user put there stays untracked.
    snapbox::assert_data_eq!(
        git_status(&repo)?,
        snapbox::str![[r#"
?? a

"#]]
    );
    Ok(())
}

#[test]
fn no_op_trees_never_touch_worktree() -> anyhow::Result<()> {
    let repo = read_only_in_memory_scenario("all-file-types-renamed-and-modified")?;
    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
* 4e26689 (HEAD -> main) init

"#]]
    );
    snapbox::assert_data_eq!(
        visualize_index(&*repo.index()?),
        snapbox::str![[r#"
100755:01e79c3 executable
100644:3aac70f file
120000:c4c364c link

"#]]
    );
    snapbox::assert_data_eq!(
        git_status(&repo)?,
        snapbox::str![[r#"
 D executable
 D file
 D link
?? executable-renamed
?? file-renamed
?? link-renamed

"#]]
    );

    let a_commit = repo.head_commit()?;

    let out = safe_checkout_from_head(a_commit.id, &repo, Default::default())?;
    snapbox::assert_data_eq!(
        out.to_debug(),
        snapbox::str![[r#"
Outcome {
    head_update: "None",
}

"#]]
    );

    // Nothing changed
    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
* 4e26689 (HEAD -> main) init

"#]]
    );
    snapbox::assert_data_eq!(
        visualize_index(&*repo.index()?),
        snapbox::str![[r#"
100755:01e79c3 executable
100644:3aac70f file
120000:c4c364c link

"#]]
    );
    snapbox::assert_data_eq!(
        git_status(&repo)?,
        snapbox::str![[r#"
 D executable
 D file
 D link
?? executable-renamed
?? file-renamed
?? link-renamed

"#]]
    );
    Ok(())
}

#[test]
fn conflicted_commits_cannot_be_checked_out() -> anyhow::Result<()> {
    let repo = crate::commit::conflict_repo("normal-and-artificial")?;
    let conflicted = repo.rev_parse_single("conflicted")?.detach();

    let err = safe_checkout_from_head(conflicted, &repo, Default::default())
        .expect_err("safe_checkout must reject GitButler-conflicted commits");
    assert_eq!(
        err.to_string(),
        "Refusing to check out conflicted commit 84503317a1e1464381fcff65ece14bc1f4315b7c",
        "the rejection retains its descriptive message"
    );
    assert_eq!(
        err.downcast_ref::<but_error::Code>(),
        Some(&but_error::Code::ConflictedCommitCheckout),
        "callers can classify the rejection without matching its message"
    );

    safe_checkout_from_head(
        conflicted,
        &repo,
        checkout::Options {
            allow_conflicted_commit_checkout: true,
            ..Default::default()
        },
    )
    .expect("internal callers can explicitly opt into conflicted commit checkout");

    Ok(())
}

#[test]
fn pure_deletion_checkout_does_not_restore_unrelated_worktree_deletions() -> anyhow::Result<()> {
    let (repo, _tmp) = writable_scenario_slow("all-file-types-renamed-and-modified");
    snapbox::assert_data_eq!(
        git_status(&repo)?,
        snapbox::str![[r#"
 D executable
 D file
 D link
?? executable-renamed
?? file-renamed
?? link-renamed

"#]]
    );

    snapbox::assert_data_eq!(
        visualize_index(&*repo.index()?),
        snapbox::str![[r#"
100755:01e79c3 executable
100644:3aac70f file
120000:c4c364c link

"#]]
    );

    let new_commit = build_commit(
        &repo,
        |tree| {
            tree.remove("executable")?;
            Ok(())
        },
        "delete executable",
    )?;

    let out = safe_checkout_from_head(new_commit.id, &repo, Default::default())?;
    snapbox::assert_data_eq!(
        out.to_debug(),
        snapbox::str![[r#"
Outcome {
    head_update: "Update refs/heads/main to Some(Object(Sha1(5eedd314adfb480212989a303c7651717062a9b2)))",
}

"#]]
    );
    snapbox::assert_data_eq!(
        visualize_disk_tree_skip_dot_git(repo.workdir().unwrap())?.to_string(),
        snapbox::str![[r#"
.
├── .git:40755
├── executable-renamed:100755
├── fifo-should-be-ignored:10644
├── file-renamed:100644
└── link-renamed:120755

"#]]
    );

    Ok(())
}

#[test]
fn pure_deletion_checkout_keeps_non_intersecting_worktree_deletion() -> anyhow::Result<()> {
    let (repo, _tmp) = writable_scenario("unborn-empty");

    let blob_id = repo.write_blob(b"content")?;
    let mut editor = repo.empty_tree().edit()?;
    editor.upsert("a.txt", EntryKind::Blob, blob_id)?;
    editor.upsert("b.txt", EntryKind::Blob, blob_id)?;
    editor.upsert("c.txt", EntryKind::Blob, blob_id)?;
    let initial_tree_id = editor.write()?.detach();
    let initial_commit = repo.new_commit("init", initial_tree_id, None::<gix::ObjectId>)?;
    safe_checkout_from_head(initial_commit.id, &repo, Default::default())?;

    std::fs::remove_file(repo.workdir_path("b.txt").expect("non-bare repository"))?;
    snapbox::assert_data_eq!(
        git_status(&repo)?,
        snapbox::str![[r#"
 D b.txt

"#]]
    );

    let new_commit = build_commit(
        &repo,
        |tree| {
            tree.remove("a.txt")?;
            Ok(())
        },
        "delete a.txt",
    )?;
    let out = safe_checkout_from_head(new_commit.id, &repo, Default::default())?;
    assert!(out.head_update.is_some());

    assert!(!repo.workdir_path("a.txt").unwrap().exists());
    assert!(!repo.workdir_path("b.txt").unwrap().exists());
    assert!(repo.workdir_path("c.txt").unwrap().exists());
    snapbox::assert_data_eq!(
        git_status(&repo)?,
        snapbox::str![[r#"
 D b.txt

"#]]
    );

    Ok(())
}

#[test]
fn checkout_adding_and_modifying_files_keeps_one_index_entry_per_path() -> anyhow::Result<()> {
    let (repo, _tmp) = writable_scenario("unborn-empty");

    let old_blob = repo.write_blob(b"old")?;
    let mut editor = repo.empty_tree().edit()?;
    for i in 0..20 {
        editor.upsert(format!("f{i:02}.txt"), EntryKind::Blob, old_blob)?;
    }
    let initial_tree_id = editor.write()?.detach();
    let initial_commit = repo.new_commit("init", initial_tree_id, None::<gix::ObjectId>)?;
    safe_checkout_from_head(initial_commit.id, &repo, Default::default())?;

    // The added file sorts before the modified ones, so recording it shifts where they are found.
    let new_blob = repo.write_blob(b"new")?;
    let new_commit = build_commit(
        &repo,
        |tree| {
            tree.upsert("a-new.txt", EntryKind::Blob, new_blob)?;
            for i in 0..20 {
                tree.upsert(format!("f{i:02}.txt"), EntryKind::Blob, new_blob)?;
            }
            Ok(())
        },
        "add a file and modify all others",
    )?;
    safe_checkout_from_head(new_commit.id, &repo, Default::default())?;

    let index = repo.open_index()?;
    assert_eq!(index.entries().len(), 21, "each path has one entry");
    snapbox::assert_data_eq!(git_status(&repo)?, snapbox::str![""]);

    Ok(())
}

#[test]
fn pure_deletion_checkout_keeps_empty_worktree_root() -> anyhow::Result<()> {
    let root = but_testsupport::gix_testtools::tempfile::TempDir::new()?;
    let git_dir = root.path().join("git-dir");
    let worktree = root.path().join("worktree");
    std::fs::create_dir(&worktree)?;

    git_at_dir(root.path())
        .args(["init", "--bare"])
        .arg(&git_dir)
        .run();
    git_at_dir(root.path())
        .arg(format!("--git-dir={}", git_dir.display()))
        .args(["config", "core.bare", "false"])
        .run();
    git_at_dir(root.path())
        .arg(format!("--git-dir={}", git_dir.display()))
        .args(["config", "core.worktree"])
        .arg(&worktree)
        .run();
    let repo = open_repo(&git_dir)?;

    let blob_id = repo.write_blob(b"content")?;
    let mut editor = repo.empty_tree().edit()?;
    editor.upsert("nested/only.txt", EntryKind::Blob, blob_id)?;
    let initial_tree_id = editor.write()?.detach();
    let initial_commit = repo.new_commit("init", initial_tree_id, None::<gix::ObjectId>)?;
    safe_checkout_from_head(initial_commit.id, &repo, Default::default())?;

    snapbox::assert_data_eq!(
        visualize_disk_tree_skip_dot_git(&worktree)?.to_string(),
        snapbox::str![[r#"
.
└── nested:40755
    └── only.txt:100644

"#]]
    );

    let new_commit = build_commit(
        &repo,
        |tree| {
            tree.remove("nested/only.txt")?;
            Ok(())
        },
        "delete only file",
    )?;
    safe_checkout_from_head(new_commit.id, &repo, Default::default())?;
    assert!(
        worktree.is_dir(),
        "safe checkout must not delete the worktree root while cleaning up empty parents"
    );
    snapbox::assert_data_eq!(
        visualize_disk_tree_skip_dot_git(&worktree)?.to_string(),
        snapbox::str![[r#"
.

"#]]
    );

    Ok(())
}

#[test]
fn worktree_and_index_deletions_are_ignored_in_snapshots() -> anyhow::Result<()> {
    let (repo, _tmp) = writable_scenario("deletion-addition-untracked");
    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
* 226d5ea (HEAD -> main) init

"#]]
    );
    snapbox::assert_data_eq!(
        visualize_index(&*repo.index()?),
        snapbox::str![[r#"
100644:3e75765 added-to-index
100644:d95f3ad to-be-deleted

"#]]
    );
    snapbox::assert_data_eq!(
        git_status(&repo)?,
        snapbox::str![[r#"
A  added-to-index
 D to-be-deleted
D  to-be-deleted-in-index
?? untracked

"#]]
    );

    // Turn deleted files into directory - these won't conflict no matter what they were in the index.
    let new_commit = build_commit(
        &repo,
        |tree| {
            let empty_blob = repo.empty_blob();
            tree.upsert("to-be-deleted/a", EntryKind::Blob, empty_blob.id)?;
            // TODO(gix): needs `gix` impl of checkout as `git2` fails, trying to access a null object
            //            The issue is that it should checkout a file inside of a directory, which was previously
            //            a file that is deleted from the index and the worktree.
            // tree.upsert("to-be-deleted-in-index/a", EntryKind::Blob, empty_blob.id)?;
            Ok(())
        },
        "turn changed file into a directory",
    )?;

    let out = safe_checkout_from_head(new_commit.id, &repo, Default::default())?;
    snapbox::assert_data_eq!(
        out.to_debug(),
        snapbox::str![[r#"
Outcome {
    head_update: "Update refs/heads/main to Some(Object(Sha1(24f802a1250d2f84e1f49094e3b8bb1e5c0d29ad)))",
}

"#]]
    );

    // The checkout succeeded while preserving unrelated index and worktree changes.
    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
* 24f802a (HEAD -> main) turn changed file into a directory
* 226d5ea init

"#]]
    );
    snapbox::assert_data_eq!(
        visualize_index(&*repo.index()?),
        snapbox::str![[r#"
100644:3e75765 added-to-index
100644:e69de29 to-be-deleted/a

"#]]
    );
    // `to-be-deleted-in-index` was staged for deletion (`git rm`) and is no longer
    // restored by the checkout — the checkout only touches `to-be-deleted` → `to-be-deleted/a`.
    snapbox::assert_data_eq!(
        git_status(&repo)?,
        snapbox::str![[r#"
A  added-to-index
D  to-be-deleted-in-index
?? untracked

"#]]
    );

    Ok(())
}

#[test]
fn worktree_changes_do_not_cause_conflict_markers_but_fail() -> anyhow::Result<()> {
    let (repo, _tmp) = writable_scenario("mixed-hunk-modifications");
    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
* 647cc94 (HEAD -> main) init

"#]]
    );
    snapbox::assert_data_eq!(
        visualize_index(&*repo.index()?),
        snapbox::str![[r#"
100755:3d3b36f file
100755:cb89473 file-in-index
100644:3d3b36f file-renamed-in-index
100644:3d3b36f file-to-be-renamed

"#]]
    );
    snapbox::assert_data_eq!(
        git_status(&repo)?,
        snapbox::str![[r#"
 M file
M  file-in-index
RM file-to-be-renamed-in-index -> file-renamed-in-index
 D file-to-be-renamed
?? file-renamed

"#]]
    );
    let file_path = repo.workdir_path("file").unwrap();
    let actual = std::fs::read_to_string(&file_path)?;
    snapbox::assert_data_eq!(
        actual.to_debug(),
        snapbox::str![[r#"
"1\n2\n3\n4\n5\n6-7\n8\n9\nten\neleven\n12\n20\n21\n22\n15\n16\n"

"#]]
        .raw()
    );

    // In the target tree, make a surgical edit (one changed line) so the changes should still apply cleany
    let new_commit = build_commit(
        &repo,
        |tree| {
            let blob_id = repo.write_blob(
                b"5
6
7
8
9
10
11
12
13
14
15
16
this will cause a conflict
17
18
",
            )?;
            tree.upsert("file", EntryKind::Blob, blob_id)?;
            Ok(())
        },
        "edited 'file' (add single line)",
    )?;

    let err = safe_checkout_from_head(new_commit.id, &repo, Default::default()).unwrap_err();
    assert_eq!(
        err.to_string(),
        "Uncommitted files would be overwritten by checkout: \"file\"",
        "we check for conflict markers, and fail."
    );
    // Nothing else changes
    let actual = std::fs::read_to_string(&file_path)?;
    snapbox::assert_data_eq!(
        actual.to_debug(),
        snapbox::str![[r#"
"1\n2\n3\n4\n5\n6-7\n8\n9\nten\neleven\n12\n20\n21\n22\n15\n16\n"

"#]]
        .raw()
    );
    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
* 647cc94 (HEAD -> main) init

"#]]
    );
    snapbox::assert_data_eq!(
        visualize_index(&*repo.index()?),
        snapbox::str![[r#"
100755:3d3b36f file
100755:cb89473 file-in-index
100644:3d3b36f file-renamed-in-index
100644:3d3b36f file-to-be-renamed

"#]]
    );

    snapbox::assert_data_eq!(
        git_status(&repo)?,
        snapbox::str![[r#"
 M file
M  file-in-index
RM file-to-be-renamed-in-index -> file-renamed-in-index
 D file-to-be-renamed
?? file-renamed

"#]]
    );

    Ok(())
}

#[test]
fn worktree_snapshot_reapplies_with_hunk_granularity() -> anyhow::Result<()> {
    let (repo, _tmp) = writable_scenario("mixed-hunk-modifications");
    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
* 647cc94 (HEAD -> main) init

"#]]
    );
    snapbox::assert_data_eq!(
        visualize_index(&*repo.index()?),
        snapbox::str![[r#"
100755:3d3b36f file
100755:cb89473 file-in-index
100644:3d3b36f file-renamed-in-index
100644:3d3b36f file-to-be-renamed

"#]]
    );
    snapbox::assert_data_eq!(
        git_status(&repo)?,
        snapbox::str![[r#"
 M file
M  file-in-index
RM file-to-be-renamed-in-index -> file-renamed-in-index
 D file-to-be-renamed
?? file-renamed

"#]]
    );
    let file_path = repo.workdir_path("file").unwrap();
    let actual = std::fs::read_to_string(&file_path)?;
    snapbox::assert_data_eq!(
        actual,
        snapbox::str![[r#"
1
2
3
4
5
6-7
8
9
ten
eleven
12
20
21
22
15
16

"#]]
    );

    // In the target tree, make a surgical edit (one changed line) so the changes should still apply cleany
    let new_commit = build_commit(
        &repo,
        |tree| {
            let blob_id = repo.write_blob(
                b"5
6
7
8
inserted in new tree
9
10
11
12
13
14
15
16
17
18
",
            )?;
            tree.upsert("file", EntryKind::Blob, blob_id)?;
            Ok(())
        },
        "edited 'file' (add single line)",
    )?;

    let out = safe_checkout_from_head(new_commit.id, &repo, Default::default())
        .expect("no error as we keep the snapshot for later");
    // File is still changed, after all we re-applied the worktree changes.
    let actual = std::fs::read_to_string(&file_path)?;
    snapbox::assert_data_eq!(
        actual,
        snapbox::str![[r#"
1
2
3
4
5
6-7
8
inserted in new tree
9
ten
eleven
12
20
21
22
15
16

"#]]
    );

    snapbox::assert_data_eq!(
        out.to_debug(),
        snapbox::str![[r#"
Outcome {
    head_update: "Update refs/heads/main to Some(Object(Sha1(89b113aeae66a3cb1116bb23a195422edbd6af27)))",
}

"#]]
    );
    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
* 89b113a (HEAD -> main) edited 'file' (add single line)
* 647cc94 init

"#]]
    );
    // `file-to-be-renamed-in-index` is no longer restored by the checkout — the checkout
    // only touches `file`, so the index rename (`RM file-to-be-renamed-in-index -> …`) is preserved.
    snapbox::assert_data_eq!(
        visualize_index(&*repo.index()?),
        snapbox::str![[r#"
100644:832f532 file
100755:cb89473 file-in-index
100644:3d3b36f file-renamed-in-index
100644:3d3b36f file-to-be-renamed

"#]]
    );
    // Notably, 'file' is not in the index anymore, as that now always matches the worktree.
    // The rename of `file-to-be-renamed-in-index` and deletion of `file-to-be-renamed` are
    // preserved — the checkout only touched `file`.
    snapbox::assert_data_eq!(
        git_status(&repo)?,
        snapbox::str![[r#"
M  file
M  file-in-index
RM file-to-be-renamed-in-index -> file-renamed-in-index
 D file-to-be-renamed
?? file-renamed

"#]]
    );

    Ok(())
}

#[test]
fn worktree_snapshot_of_legacy_crlf_blob_merges_cleanly_with_independent_target_change()
-> anyhow::Result<()> {
    let (repo, _tmp) = writable_scenario_slow("legacy-crlf-blob-with-gitattributes");
    let file_path = repo.workdir_path("ImportOrdersJob.cs").unwrap();
    let legacy_blob = repo
        .find_object(repo.rev_parse_single("@:ImportOrdersJob.cs")?)?
        .into_blob();
    assert_eq!(
        legacy_blob.data.as_bstr(),
        "1\r\n2\r\nunchanged\r\n3\r\n",
        "the tracked blob must keep legacy CRLF content so the later edits exercise renormalization"
    );

    // This write is with line-endings that are unchanged from the ones on disk, and from what's in Git (CRLF).
    std::fs::write(&file_path, b"1\r\ntwo from worktree\r\nunchanged\r\n3\r\n")?;
    assert_eq!(
        git_status(&repo)?,
        " M ImportOrdersJob.cs\n",
        "the worktree edit must be visible before checkout"
    );

    let new_commit = build_commit(
        &repo,
        |tree| {
            // This commit also has the right line endings (CRLF)
            let blob_id = repo.write_blob(b"1\r\n2\r\nunchanged\r\nthree from target\r\n")?;
            tree.upsert("ImportOrdersJob.cs", EntryKind::Blob, blob_id)?;
            Ok(())
        },
        "edit same legacy crlf file independently",
    )?;

    // A lot happens here, but the significant part is that the overlapping worktree changes are cherry-picked
    // onto the `new_commit` to be transferred by merge. That snapshot now normalizes line endings correctly,
    // so the independent edits merge cleanly instead of being treated as a whole-file conflict.
    let out = safe_checkout_from_head(new_commit.id, &repo, Default::default())?;
    snapbox::assert_data_eq!(
        out.to_debug(),
        snapbox::str![[r#"
Outcome {
    head_update: "Update refs/heads/main to Some(Object(Sha1(85b1faf797d37682f3caccdb9fb941d9acdfe325)))",
}

"#]]
    );

    assert_eq!(
        std::fs::read(&file_path)?.as_bstr(),
        "1\r\ntwo from worktree\r\nunchanged\r\nthree from target\r\n",
        "checkout keeps the worktree edit and applies the independent target change"
    );
    assert_eq!(
        repo.head_id()?,
        new_commit.id,
        "checkout updates HEAD to the target commit"
    );

    Ok(())
}

#[test]
fn checkout_updates_an_untouched_legacy_crlf_file_like_git() -> anyhow::Result<()> {
    let (repo, _tmp) = writable_scenario_slow("legacy-crlf-blob-with-gitattributes");
    let file_path = repo.workdir_path("ImportOrdersJob.cs").unwrap();
    // Like a file committed well before `.gitattributes` asked for normalization,
    // the entry is stat-clean, so Git trusts it without reading the file.
    record_index_stat_with_mtime(&repo, "ImportOrdersJob.cs", long_ago())?;
    assert_eq!(
        git_status(&repo)?,
        "",
        "Git considers the untouched legacy CRLF file unchanged"
    );

    let new_commit = commit_files(
        &repo,
        "edit the legacy crlf file",
        &[(
            "ImportOrdersJob.cs",
            Some("1\r\n2\r\nunchanged\r\nthree from target\r\n"),
        )],
    )?;

    safe_checkout_from_head(new_commit, &repo, Default::default())?;

    assert_eq!(
        std::fs::read(&file_path)?.as_bstr(),
        "1\r\n2\r\nunchanged\r\nthree from target\r\n",
        "like `git checkout`, the untouched file takes the target content"
    );
    assert_eq!(repo.head_id()?, new_commit);
    Ok(())
}

#[test]
fn filtered_files_are_written_in_worktree_form() -> anyhow::Result<()> {
    let (repo, _tmp) = writable_scenario("required-filter-binary-git-form");
    let file_path = repo.workdir_path("a.secret").unwrap();
    assert_eq!(
        std::fs::read(&file_path)?.as_bstr(),
        "line1\nline2\nline3\n",
        "the worktree holds the smudged form, like an unlocked git-crypt repository"
    );
    assert_eq!(
        repo.find_blob(repo.rev_parse_single("@:a.secret")?)?
            .data
            .as_bstr(),
        "SECRET\0yvar1\nyvar2\nyvar3\n",
        "Git holds the binary cleaned form"
    );

    let new_commit = commit_files(
        &repo,
        "change the filtered file",
        &[("a.secret", Some("SECRET\0yvar1\npunatrq\nyvar3\n"))],
    )?;

    safe_checkout_from_head(new_commit, &repo, Default::default())?;

    assert_eq!(
        std::fs::read(&file_path)?.as_bstr(),
        "line1\nchanged\nline3\n",
        "checkout runs the smudge filter"
    );
    assert_eq!(
        git_status(&repo)?,
        "",
        "the smudged file cleans back to the checked out blob"
    );
    Ok(())
}

#[test]
fn index_matches_the_checked_out_tree() -> anyhow::Result<()> {
    let (repo, _tmp) = writable_scenario("required-filter-binary-git-form");
    git(&repo).args(["write-tree"]).run();
    assert!(
        repo.index()?.tree().is_some(),
        "the index caches its trees, which a checkout must not leave stale"
    );
    let new_commit = commit_files(
        &repo,
        "change the filtered file",
        &[("a.secret", Some("SECRET\0yvar1\npunatrq\nyvar3\n"))],
    )?;

    safe_checkout_from_head(new_commit, &repo, Default::default())?;

    let index_tree = git(&repo).args(["write-tree"]).output()?.stdout;
    assert_eq!(
        index_tree.trim().to_str()?,
        repo.find_commit(new_commit)?.tree_id()?.to_string(),
        "Git builds the next commit from the index, so it must be the checked out tree"
    );
    Ok(())
}

#[test]
#[cfg(unix)]
fn checkout_refuses_to_overwrite_an_edit_made_after_the_snapshot() -> anyhow::Result<()> {
    let (repo, _tmp) = repo_with_meddling_filter("one\n", "printf 'edit\\n' >> a")?;
    let workdir = repo.workdir().expect("non-bare");
    // Without a racy entry, only the stat comparison can notice the edit.
    record_index_stat_with_mtime(&repo, "a", long_ago())?;
    let head = repo.head_id()?.detach();
    let new_commit = commit_files(&repo, "change a", &[("a", Some("two\n"))])?;

    let err = safe_checkout_from_head(new_commit, &repo, Default::default())
        .expect_err("the edit to `a` happened after the snapshot and must not be overwritten");

    snapbox::assert_data_eq!(
        err.to_string(),
        snapbox::str!["Uncommitted files would be overwritten by checkout: \"a\""]
    );
    assert_eq!(repo.head_id()?.detach(), head, "HEAD stays");
    assert_eq!(std::fs::read_to_string(workdir.join("a"))?, "one\nedit\n");
    Ok(())
}

#[test]
#[cfg(unix)]
fn checkout_refuses_to_overwrite_an_edit_hidden_from_the_stat_of_a_racy_entry() -> anyhow::Result<()>
{
    let (repo, _tmp) = writable_scenario("worktree-deletion-the-target-also-makes");
    let workdir = repo.workdir().expect("non-bare");
    commit_in_worktree(&repo, &[("a", "one\n"), ("z.f", "z\n")])?;
    git(&repo)
        .args(["config", "core.trustctime", "false"])
        .run();
    // An entry modified no earlier than the index was written is racy: its stat can't prove
    // the content, as on filesystems with coarse timestamps.
    let racy_mtime = std::time::SystemTime::now() + std::time::Duration::from_secs(3600);
    record_index_stat_with_mtime(&repo, "a", racy_mtime)?;
    let mtime_reference = repo.git_dir().join("a-mtime");
    std::fs::write(&mtime_reference, "")?;
    std::fs::File::options()
        .write(true)
        .open(&mtime_reference)?
        .set_modified(racy_mtime)?;
    // Cleaning `z.f` rewrites `a` with content of the same size and restores its mtime,
    // so every stat field the comparison uses still matches.
    std::fs::write(
        repo.git_dir().join("info/attributes"),
        "*.f filter=meddle\n",
    )?;
    git(&repo)
        .args([
            "config",
            "filter.meddle.clean",
            r#"sh -c 'printf "uno\n" > "$GIT_DIR/../a"; touch -r "$GIT_DIR/a-mtime" "$GIT_DIR/../a"; cat'"#,
        ])
        .run();
    std::fs::write(workdir.join("z.f"), "z changed\n")?;
    let head = repo.head_id()?.detach();
    let new_commit = commit_files(&repo, "change a", &[("a", Some("two\n"))])?;

    let err = safe_checkout_from_head(new_commit, &repo, Default::default())
        .expect_err("a racy entry must be checked by content");

    snapbox::assert_data_eq!(
        err.to_string(),
        snapbox::str!["Uncommitted files would be overwritten by checkout: \"a\""]
    );
    assert_eq!(repo.head_id()?.detach(), head, "HEAD stays");
    assert_eq!(std::fs::read_to_string(workdir.join("a"))?, "uno\n");
    Ok(())
}

#[test]
#[cfg(unix)]
fn checkout_refuses_to_overwrite_a_revert_made_after_the_snapshot() -> anyhow::Result<()> {
    let indexed = "one\ntwo\nthree\nfour\nfive\n";
    // Revert `a` in place and restore its mtime, so it matches the index again.
    let (repo, _tmp) = repo_with_meddling_filter(
        indexed,
        r#"cat "$GIT_DIR/a-original" > a; touch -r "$GIT_DIR/a-original" a"#,
    )?;
    let workdir = repo.workdir().expect("non-bare");
    git(&repo)
        .args(["config", "core.trustctime", "false"])
        .run();
    // Without a racy entry, the index's stat of `a` proves the file has the indexed content.
    record_index_stat_with_mtime(&repo, "a", long_ago())?;
    let original = repo.git_dir().join("a-original");
    std::fs::write(&original, indexed)?;
    std::fs::File::options()
        .write(true)
        .open(&original)?
        .set_modified(long_ago())?;
    std::fs::write(workdir.join("a"), "one, edited\ntwo\nthree\nfour\nfive\n")?;
    let head = repo.head_id()?.detach();
    let new_commit = commit_files(
        &repo,
        "change a",
        &[("a", Some("one\ntwo\nthree\nfour\nfive, changed\n"))],
    )?;

    let err = safe_checkout_from_head(new_commit, &repo, Default::default()).expect_err(
        "the snapshot has the edit, which merges, so writing the result loses the revert",
    );

    snapbox::assert_data_eq!(
        err.to_string(),
        snapbox::str!["Uncommitted files would be overwritten by checkout: \"a\""]
    );
    assert_eq!(repo.head_id()?.detach(), head, "HEAD stays");
    assert_eq!(std::fs::read_to_string(workdir.join("a"))?, indexed);
    Ok(())
}

#[test]
#[cfg(unix)]
fn checkout_gives_files_what_their_directory_gives_new_files_like_git() -> anyhow::Result<()> {
    let Some(group) = another_group_of_the_user()? else {
        eprintln!("skipped: the user is in no other group");
        return Ok(());
    };
    let mut files = Vec::new();
    for checkout_with_git in [true, false] {
        let (repo, _tmp) = writable_scenario("worktree-deletion-the-target-also-makes");
        commit_in_worktree(&repo, &[("d/changed", "before\n")])?;
        give_new_files_in_d_a_group_and_acl(&repo, group)?;
        let new_commit = commit_files(
            &repo,
            "change d",
            &[("d/changed", Some("after\n")), ("d/new", Some("new\n"))],
        )?;

        match checkout_with_git {
            true => git(&repo)
                .args(["checkout", "-q", "--detach", &new_commit.to_string()])
                .run(),
            false => {
                safe_checkout_from_head(new_commit, &repo, Default::default())?;
            }
        }

        files.push(mode_and_group(&repo, &["d/changed", "d/new"])?);
    }
    assert_eq!(
        files[1], files[0],
        "GitButler gives the files what Git gives them"
    );
    assert!(
        files[0][1].ends_with(&format!("group {group}")),
        "{files:?}"
    );
    Ok(())
}

/// A group of the user other than its primary one, which new files get only from a directory.
#[cfg(unix)]
fn another_group_of_the_user() -> anyhow::Result<Option<u32>> {
    let id = |arg| -> anyhow::Result<String> {
        Ok(String::from_utf8(
            std::process::Command::new("id").arg(arg).output()?.stdout,
        )?)
    };
    let primary = id("-g")?;
    Ok(id("-G")?
        .split_whitespace()
        .find(|group| *group != primary.trim())
        .map(str::parse)
        .transpose()?)
}

/// Make the directory `d` give new files in it `group`, and where `setfacl` is available, no
/// permissions for others through a default ACL.
#[cfg(unix)]
fn give_new_files_in_d_a_group_and_acl(repo: &gix::Repository, group: u32) -> anyhow::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let d = repo.workdir_path("d").expect("non-bare");
    std::os::unix::fs::chown(&d, None, Some(group))?;
    let mode = std::fs::metadata(&d)?.permissions().mode();
    std::fs::set_permissions(&d, std::fs::Permissions::from_mode(mode | 0o2000))?;
    let _ = std::process::Command::new("setfacl")
        .args(["-d", "-m", "o::---"])
        .arg(&d)
        .status();
    Ok(())
}

/// The mode and group of each of `paths` in the worktree of `repo`.
#[cfg(unix)]
fn mode_and_group(repo: &gix::Repository, paths: &[&str]) -> anyhow::Result<Vec<String>> {
    use std::os::unix::fs::MetadataExt;
    paths
        .iter()
        .map(|path| {
            let md = std::fs::symlink_metadata(repo.workdir_path(path).expect("non-bare"))?;
            Ok(format!("{path}: mode {:o}, group {}", md.mode(), md.gid()))
        })
        .collect()
}

#[test]
fn checkout_after_a_commit_changes_nothing_when_a_required_smudge_filter_fails()
-> anyhow::Result<()> {
    let (repo, _tmp) = writable_scenario("required-filter-binary-git-form");
    commit_in_worktree(&repo, &[("plain", "one\n")])?;
    std::fs::write(repo.workdir_path("plain").unwrap(), "two\n")?;
    let consumed = repo
        .find_commit(commit_files(
            &repo,
            "commit plain",
            &[("plain", Some("two\n"))],
        )?)?
        .tree_id()?
        .detach();
    let new_commit = commit_files(
        &repo,
        "commit plain and change a filtered file",
        &[
            ("plain", Some("two\n")),
            ("a.secret", Some("SECRET\0yvar1\npunatrq\nyvar3\n")),
        ],
    )?;
    git(&repo)
        .args(["config", "filter.secret.smudge", "false"])
        .run();
    let before = repo_state(&repo)?;

    safe_checkout_from_head(
        new_commit,
        &repo,
        checkout::Options {
            merge_base_override: Some(consumed),
            ..Default::default()
        },
    )
    .expect_err("the required smudge filter fails");

    assert_eq!(
        repo_state(&repo)?,
        before,
        "HEAD, the index and every file stay as they were"
    );
    Ok(())
}

#[test]
fn checkout_changes_nothing_when_a_filter_never_delivers_a_delayed_file() -> anyhow::Result<()> {
    let (repo, _tmp) = writable_scenario("process-filter-that-delays");
    let new_commit = commit_files(
        &repo,
        "change the file that the filter never delivers",
        &[("a.slow", Some("v2\n")), ("never.slow", Some("v2\n"))],
    )?;
    let before = repo_state(&repo)?;

    safe_checkout_from_head(new_commit, &repo, Default::default())
        .expect_err("a file that was never written must not be recorded as checked out");

    assert_eq!(
        repo_state(&repo)?,
        before,
        "HEAD, the index and every file stay as they were"
    );
    Ok(())
}

#[test]
fn checkout_changes_nothing_when_a_required_smudge_filter_fails() -> anyhow::Result<()> {
    let (repo, _tmp) = writable_scenario("required-filter-binary-git-form");
    let workdir = repo.workdir().unwrap().to_owned();
    commit_in_worktree(&repo, &[("plain", "one\ntwo\nthree\n"), ("d", "d\n")])?;
    // An uncommitted edit the checkout merges with the target's change to the same file.
    std::fs::write(workdir.join("plain"), "ONE\ntwo\nthree\n")?;
    let new_commit = commit_files(
        &repo,
        "change a filtered file and a plain file, delete d",
        &[
            ("a.secret", Some("SECRET\0yvar1\npunatrq\nyvar3\n")),
            ("plain", Some("one\ntwo\nTHREE\n")),
            ("d", None),
        ],
    )?;
    git(&repo)
        .args(["config", "filter.secret.smudge", "false"])
        .run();
    let before = repo_state(&repo)?;

    safe_checkout_from_head(new_commit, &repo, Default::default())
        .expect_err("the required smudge filter fails");

    assert_eq!(
        repo_state(&repo)?,
        before,
        "HEAD, the index and every file stay as they were, including the uncommitted edit"
    );
    Ok(())
}

#[test]
#[cfg(unix)]
fn checkout_refuses_an_edit_made_while_filters_run() -> anyhow::Result<()> {
    let (repo, _tmp) = writable_scenario("worktree-deletion-the-target-also-makes");
    let workdir = repo.workdir().unwrap().to_owned();
    commit_in_worktree(&repo, &[("a", "one\n"), ("z.f", "z\n")])?;
    // Smudging `z.f` edits `a`, like an editor saving `a` while an LFS download runs.
    std::fs::write(
        repo.git_dir().join("info/attributes"),
        "*.f filter=meddle\n",
    )?;
    git(&repo)
        .args([
            "config",
            "filter.meddle.smudge",
            r#"sh -c 'printf "edit\n" >> "$GIT_DIR/../a"; cat'"#,
        ])
        .run();
    let new_commit = commit_files(
        &repo,
        "change a and z.f",
        &[("a", Some("two\n")), ("z.f", Some("z changed\n"))],
    )?;
    let head = repo.head_id()?.detach();
    let index = std::fs::read(repo.index_path())?;

    let err = safe_checkout_from_head(new_commit, &repo, Default::default())
        .expect_err("the edit to `a` happened while filters ran and must not be overwritten");

    snapbox::assert_data_eq!(
        err.to_string(),
        snapbox::str!["Uncommitted files would be overwritten by checkout: \"a\""]
    );
    assert_eq!(repo.head_id()?.detach(), head, "HEAD stays");
    assert_eq!(std::fs::read(repo.index_path())?, index, "the index stays");
    assert_eq!(std::fs::read_to_string(workdir.join("a"))?, "one\nedit\n");
    assert_eq!(std::fs::read_to_string(workdir.join("z.f"))?, "z\n");
    Ok(())
}

#[test]
#[cfg(unix)]
fn checkout_cleans_a_file_once_however_many_files_replace_it() -> anyhow::Result<()> {
    let (repo, _tmp) = writable_scenario("worktree-deletion-the-target-also-makes");
    commit_in_worktree(&repo, &[("p.f", "p\n")])?;
    // A racy entry's stat can't vouch for the file, so checking it cleans it.
    let racy_mtime = std::time::SystemTime::now() + std::time::Duration::from_secs(3600);
    record_index_stat_with_mtime(&repo, "p.f", racy_mtime)?;
    std::fs::write(repo.git_dir().join("info/attributes"), "*.f filter=log\n")?;
    // Log only while checkout checks the worktree, after staging the files it writes.
    git(&repo)
        .args([
            "config",
            "filter.log.clean",
            r#"sh -c 'if ls -d "$GIT_DIR"/gitbutler/.gitbutler-checkout-* >/dev/null 2>&1; then echo "$1" >> "$GIT_DIR/cleaned"; fi; cat' -- %f"#,
        ])
        .run();
    let new_commit = commit_files(
        &repo,
        "p.f becomes a directory",
        &[
            ("p.f", None),
            ("p.f/a", Some("a\n")),
            ("p.f/b", Some("b\n")),
            ("p.f/c", Some("c\n")),
        ],
    )?;

    safe_checkout_from_head(new_commit, &repo, Default::default())?;

    let cleaned = std::fs::read_to_string(repo.git_dir().join("cleaned"))?;
    assert_eq!(cleaned, "p.f\n", "checked once before it's moved aside");
    Ok(())
}

#[test]
#[cfg(unix)]
fn checkout_undoes_changes_on_another_filesystem_than_git() -> anyhow::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let Some(m) = repo_with_m_on_another_filesystem()? else {
        eprintln!("skipped: no other filesystem to put `m` on");
        return Ok(());
    };
    let repo = &m.repo;
    commit_in_worktree(
        repo,
        &[
            ("m/changed", "before\n"),
            ("m/gone/f", "gone\n"),
            ("m/ro/f", "f\n"),
        ],
    )?;
    let new_commit = commit_files(
        repo,
        "change m/changed, delete m/gone/f, add m/ro/new",
        &[
            ("m/changed", Some("after\n")),
            ("m/gone/f", None),
            ("m/ro/new", Some("new\n")),
        ],
    )?;
    let ro = repo.workdir_path("m/ro").expect("non-bare");
    std::fs::set_permissions(&ro, std::fs::Permissions::from_mode(0o555))?;
    if std::fs::write(ro.join("probe"), "").is_ok() {
        // Directory permissions don't apply to root.
        return Ok(());
    }
    let before = repo_state(repo)?;

    let out = safe_checkout_from_head(new_commit, repo, Default::default());
    let after = repo_state(repo)?;
    std::fs::set_permissions(&ro, std::fs::Permissions::from_mode(0o755))?;

    out.expect_err("`m/ro/new` can't be created");
    assert_eq!(
        after, before,
        "what was moved aside on the filesystem of `m` is put back, and nothing is left there"
    );
    Ok(())
}

#[test]
#[cfg(unix)]
fn checkout_undoes_a_file_it_could_only_write_partway() -> anyhow::Result<()> {
    let Some(m) = repo_with_a_disk_image_mounted_at_m()? else {
        eprintln!("skipped: no disk image to fill at `m`");
        return Ok(());
    };
    let repo = &m.repo;
    commit_in_worktree(repo, &[("m/a", "before\n")])?;
    let larger_than_the_disk = "a".repeat(4 << 20);
    let new_commit = commit_files(
        repo,
        "grow m/a beyond the disk at m",
        &[("m/a", Some(larger_than_the_disk.as_str()))],
    )?;
    let before = repo_state(repo)?;

    let out = safe_checkout_from_head(new_commit, repo, Default::default());
    let after = repo_state(repo)?;

    let err = out.expect_err("`m/a` doesn't fit");
    assert!(
        !format!("{err:#}").contains("kept elsewhere"),
        "nothing changed meanwhile, so everything is put back: {err:#}"
    );
    assert_eq!(
        after, before,
        "the partly written `m/a` is removed, and the original put back"
    );
    Ok(())
}

#[test]
#[cfg(unix)]
fn checkout_undoes_the_commit_when_placing_a_file_fails() -> anyhow::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;
    let (repo, _tmp) = writable_scenario("worktree-deletion-the-target-also-makes");
    let workdir = repo.workdir().unwrap().to_owned();
    std::fs::create_dir(workdir.join("ro"))?;
    commit_in_worktree(
        &repo,
        &[
            ("ro/f", "f\n"),
            ("a", "one\n"),
            ("gone/f", "f\n"),
            ("other/f", "other f\n"),
        ],
    )?;
    let new_commit = commit_files(
        &repo,
        "change a, delete gone/f, add new/x and ro/new",
        &[
            ("a", Some("two\n")),
            ("gone/f", None),
            ("other/f", None),
            ("new/x", Some("two\n")),
            ("ro/new", Some("two\n")),
        ],
    )?;
    std::fs::set_permissions(workdir.join("gone"), std::fs::Permissions::from_mode(0o700))?;
    std::fs::set_permissions(workdir.join("ro"), std::fs::Permissions::from_mode(0o555))?;
    if std::fs::write(workdir.join("ro/probe"), "").is_ok() {
        // Directory permissions don't apply to root.
        return Ok(());
    }
    let before = repo_state(&repo)?;

    let out = safe_checkout_from_head(new_commit, &repo, Default::default());
    let after = repo_state(&repo)?;
    std::fs::set_permissions(workdir.join("ro"), std::fs::Permissions::from_mode(0o755))?;

    out.expect_err("`ro/new` can't be created");
    assert_eq!(
        std::fs::metadata(workdir.join("gone"))?
            .permissions()
            .mode()
            & 0o777,
        0o700,
        "the emptied directory is created again with its mode"
    );
    assert_eq!(
        after, before,
        "the files and directories placed before the failure are removed, and `a` and the \
         emptied `gone` with its file are put back"
    );
    Ok(())
}

#[test]
#[cfg(unix)]
fn checkout_puts_back_an_empty_read_only_directory_it_replaced_when_it_fails() -> anyhow::Result<()>
{
    use std::os::unix::fs::PermissionsExt;
    let more = [("ro/new", Some("new\n"))];
    let Some((repo, _tmp, new_commit)) =
        repo_with_an_empty_directory_the_target_replaces(0o555, &more)?
    else {
        return Ok(());
    };
    let workdir = repo.workdir().expect("non-bare").to_owned();
    std::fs::create_dir(workdir.join("ro"))?;
    std::fs::set_permissions(workdir.join("ro"), std::fs::Permissions::from_mode(0o555))?;
    let p = std::fs::symlink_metadata(workdir.join("p"))?;

    let out = safe_checkout_from_head(new_commit, &repo, Default::default());
    std::fs::set_permissions(workdir.join("ro"), std::fs::Permissions::from_mode(0o755))?;

    out.expect_err("`ro/new` can't be created");
    let restored = std::fs::symlink_metadata(workdir.join("p"))?;
    assert!(restored.is_dir(), "the directory is created again");
    assert_eq!(
        restored.permissions().mode(),
        p.permissions().mode(),
        "with its mode"
    );
    std::fs::set_permissions(workdir.join("p"), std::fs::Permissions::from_mode(0o755))?;
    Ok(())
}

#[test]
#[cfg(unix)]
fn checkout_deletes_a_directory_it_cannot_list_once_empty_like_git() -> anyhow::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let (repo, _tmp) = writable_scenario("worktree-deletion-the-target-also-makes");
    let workdir = repo.workdir().expect("non-bare").to_owned();
    commit_in_worktree(&repo, &[("d/a", "a\n")])?;
    let new_commit = commit_files(&repo, "delete d/a", &[("d/a", None)])?;
    std::fs::set_permissions(workdir.join("d"), std::fs::Permissions::from_mode(0o333))?;

    let out = safe_checkout_from_head(new_commit, &repo, Default::default());
    if workdir.join("d").exists() {
        std::fs::set_permissions(workdir.join("d"), std::fs::Permissions::from_mode(0o755))?;
    }

    out?;
    assert!(
        !workdir.join("d").exists(),
        "like Git, `d` goes with its last file"
    );
    Ok(())
}

#[test]
#[cfg(unix)]
fn checkout_keeps_the_index_locked_while_it_runs() -> anyhow::Result<()> {
    // Another Git process tries to discard the staged edit to `a` while checkout snapshots the
    // worktree, like a user running `git checkout -- a` in a terminal.
    let (repo, _tmp) = repo_with_meddling_filter("one\n", "git checkout HEAD -- a")?;
    std::fs::write(repo.workdir_path("a").unwrap(), "one\nuncommitted\n")?;
    git(&repo).args(["add", "a"]).run();
    let new_commit = commit_files(&repo, "change a", &[("a", Some("zero\none\n"))])?;

    safe_checkout_from_head(new_commit, &repo, Default::default())?;

    assert_eq!(repo.head_id()?, new_commit);
    assert_eq!(
        std::fs::read_to_string(repo.workdir_path("a").unwrap())?,
        "zero\none\nuncommitted\n",
        "like Git, checkout holds the index lock throughout, so the other process can't change \
         `a` and the staged edit is merged with the target"
    );
    Ok(())
}

/// Commit `a` with `a_content` and `z.f`, and make cleaning the modified `z.f` run `meddle`
/// from the worktree root while the snapshot is taken, after it read everything else.
#[cfg(unix)]
fn repo_with_meddling_filter(
    a_content: &str,
    meddle: &str,
) -> anyhow::Result<(
    gix::Repository,
    but_testsupport::gix_testtools::tempfile::TempDir,
)> {
    let (repo, tmp) = writable_scenario("worktree-deletion-the-target-also-makes");
    let workdir = repo.workdir().expect("non-bare");
    std::fs::write(workdir.join("a"), a_content)?;
    std::fs::write(workdir.join("z.f"), "z\n")?;
    git(&repo).args(["add", "a", "z.f"]).run();
    git(&repo).args(["commit", "-qm", "a and z.f"]).run();
    std::fs::write(
        repo.git_dir().join("info/attributes"),
        "*.f filter=meddle\n",
    )?;
    // Status cleans `z.f` once before the snapshot cleans it again to write the blob.
    std::fs::write(
        repo.git_dir().join("meddle.sh"),
        format!(
            "cd \"$GIT_DIR/..\"\n\
             if test ! -e \"$GIT_DIR/meddle-status\"; then\n\
                 touch \"$GIT_DIR/meddle-status\"\n\
             elif test ! -e \"$GIT_DIR/meddle-done\"; then\n\
                 touch \"$GIT_DIR/meddle-done\"\n{meddle}\n\
             fi\ncat\n"
        ),
    )?;
    git(&repo)
        .args([
            "config",
            "filter.meddle.clean",
            r#"sh "$GIT_DIR/meddle.sh""#,
        ])
        .run();
    std::fs::write(workdir.join("z.f"), "z changed\n")?;
    Ok((repo, tmp))
}

#[test]
#[cfg(unix)]
fn checkout_replaces_a_file_whose_name_has_the_longest_length_allowed() -> anyhow::Result<()> {
    let (repo, _tmp) = writable_scenario("worktree-deletion-the-target-also-makes");
    // Most filesystems allow 255 bytes per name.
    let name = "n".repeat(240);
    commit_in_worktree(&repo, &[(&name, "one\n")])?;
    let new_commit = commit_files(&repo, "change the long name", &[(&name, Some("two\n"))])?;

    safe_checkout_from_head(new_commit, &repo, Default::default())?;

    assert_eq!(repo.head_id()?, new_commit);
    assert_eq!(
        std::fs::read_to_string(repo.workdir_path(name.as_str()).unwrap())?,
        "two\n"
    );
    assert_eq!(
        untracked(&repo)?,
        Vec::<String>::new(),
        "nothing is left behind"
    );
    Ok(())
}

#[test]
#[cfg(unix)]
fn checkout_keeps_a_file_it_adds_under_the_name_it_moves_a_replaced_file_to() -> anyhow::Result<()>
{
    // While checkout replaces a file, the old one waits under a name like this one.
    check_out_a_change_and_an_addition_named(".gitbutler-replaced-0")
}

#[test]
#[cfg(unix)]
fn checkout_keeps_a_file_it_adds_under_the_name_it_moves_a_replaced_file_to_in_another_case()
-> anyhow::Result<()> {
    check_out_a_change_and_an_addition_named(".GITBUTLER-REPLACED-0")
}

/// Check out a commit that changes `a` and adds `added`, and assert both end up in the worktree.
/// Where the filesystem ignores case, `added` may name the file `a` waits under meanwhile.
#[cfg(unix)]
fn check_out_a_change_and_an_addition_named(added: &str) -> anyhow::Result<()> {
    let (repo, _tmp) = writable_scenario("worktree-deletion-the-target-also-makes");
    let ignore_case = gix::fs::Capabilities::probe(repo.git_dir()).ignore_case;
    if added != added.to_lowercase() && !ignore_case {
        // Only a case-insensitive filesystem finds the lower-case name under this one.
        return Ok(());
    }
    commit_in_worktree(&repo, &[("a", "one\n")])?;
    let new_commit = commit_files(
        &repo,
        "change a, add a file named like a replaced one",
        &[("a", Some("two\n")), (added, Some("tracked\n"))],
    )?;

    safe_checkout_from_head(new_commit, &repo, Default::default())?;

    assert_eq!(repo.head_id()?, new_commit);
    let workdir = repo.workdir().expect("non-bare");
    assert_eq!(std::fs::read_to_string(workdir.join("a"))?, "two\n");
    assert_eq!(
        std::fs::read_to_string(workdir.join(added))?,
        "tracked\n",
        "the file the checkout adds stays"
    );
    assert_eq!(
        untracked(&repo)?,
        Vec::<String>::new(),
        "nothing is left behind"
    );
    Ok(())
}

#[test]
#[cfg(unix)]
fn checkout_refuses_to_overwrite_a_file_created_after_the_snapshot() -> anyhow::Result<()> {
    let (repo, _tmp) = repo_with_meddling_filter("one\n", "printf 'mine\\n' > n")?;
    let head = repo.head_id()?.detach();
    let new_commit = commit_files(&repo, "add n", &[("n", Some("theirs\n"))])?;

    let err = safe_checkout_from_head(new_commit, &repo, Default::default())
        .expect_err("like Git, an untracked file the target would replace is kept");

    snapbox::assert_data_eq!(
        err.to_string(),
        snapbox::str!["Uncommitted files would be overwritten by checkout: \"n\""]
    );
    assert_eq!(repo.head_id()?.detach(), head, "HEAD stays");
    assert_eq!(
        std::fs::read_to_string(repo.workdir_path("n").unwrap())?,
        "mine\n"
    );
    Ok(())
}

/// Check out a commit that adds `files` on top of [`repo_with_meddling_filter`] running `meddle`,
/// and return the outcome along with the HEAD it started from.
#[cfg(unix)]
fn checkout_adding_after_meddling(
    meddle: &str,
    files: &[&str],
) -> anyhow::Result<(
    gix::Repository,
    but_testsupport::gix_testtools::tempfile::TempDir,
    gix::ObjectId,
    anyhow::Result<checkout::Outcome>,
)> {
    let (repo, tmp) = repo_with_meddling_filter("one\n", meddle)?;
    std::fs::write(repo.git_dir().join("info/exclude"), "*.log\ncache/\n")?;
    let head = repo.head_id()?.detach();
    let added: Vec<_> = files.iter().map(|file| (*file, Some("theirs\n"))).collect();
    let new_commit = commit_files(&repo, "add files", &added)?;
    let out = safe_checkout_from_head(new_commit, &repo, Default::default());
    Ok((repo, tmp, head, out))
}

#[test]
#[cfg(unix)]
fn checkout_refuses_to_replace_a_parent_file_created_after_the_snapshot() -> anyhow::Result<()> {
    let (repo, _tmp, head, out) = checkout_adding_after_meddling("printf 'mine\\n' > d", &["d/x"])?;

    let err = out.expect_err("like Git, an untracked file in the way of a directory is kept");
    snapbox::assert_data_eq!(
        err.to_string(),
        snapbox::str!["Uncommitted files would be overwritten by checkout: \"d\""]
    );
    assert_eq!(repo.head_id()?.detach(), head, "HEAD stays");
    assert_eq!(
        std::fs::read_to_string(repo.workdir_path("d").unwrap())?,
        "mine\n"
    );
    Ok(())
}

#[test]
#[cfg(unix)]
fn checkout_refuses_to_replace_a_nested_parent_file_created_after_the_snapshot()
-> anyhow::Result<()> {
    let (repo, _tmp, head, out) =
        checkout_adding_after_meddling("mkdir -p e && printf 'mine\\n' > e/d", &["e/d/x"])?;

    let err = out.expect_err("like Git, an untracked file in the way of a directory is kept");

    snapbox::assert_data_eq!(
        err.to_string(),
        snapbox::str!["Uncommitted files would be overwritten by checkout: \"e/d\""]
    );
    assert_eq!(repo.head_id()?.detach(), head, "HEAD stays");
    Ok(())
}

#[test]
#[cfg(unix)]
fn checkout_refuses_to_replace_a_parent_symlink_created_after_the_snapshot() -> anyhow::Result<()> {
    let (repo, _tmp, head, out) = checkout_adding_after_meddling("ln -s elsewhere d", &["d/x"])?;

    let err = out.expect_err("like Git, an untracked symlink in the way of a directory is kept");
    snapbox::assert_data_eq!(
        err.to_string(),
        snapbox::str!["Uncommitted files would be overwritten by checkout: \"d\""]
    );
    assert_eq!(repo.head_id()?.detach(), head, "HEAD stays");
    assert!(repo.workdir_path("d").unwrap().is_symlink());
    Ok(())
}

#[test]
#[cfg(unix)]
fn checkout_refuses_to_replace_a_directory_with_files_created_after_the_snapshot()
-> anyhow::Result<()> {
    let (repo, _tmp, head, out) = checkout_adding_after_meddling(
        "mkdir -p n/sub && printf 'mine\\n' > n/local && printf 'mine\\n' > n/sub/local",
        &["n"],
    )?;

    let err =
        out.expect_err("like Git, untracked files in a directory the target replaces are kept");
    snapbox::assert_data_eq!(
        err.to_string(),
        snapbox::str![
            "Uncommitted files would be overwritten by checkout: \"n/local\", \"n/sub/local\""
        ]
    );
    assert_eq!(repo.head_id()?.detach(), head, "HEAD stays");
    assert_eq!(
        std::fs::read_to_string(repo.workdir_path("n/local").unwrap())?,
        "mine\n"
    );
    Ok(())
}

#[test]
#[cfg(unix)]
fn checkout_replaces_a_directory_created_after_the_snapshot_without_files_to_lose()
-> anyhow::Result<()> {
    for meddle in [
        "mkdir n",
        "mkdir -p n/empty n/cache && printf 'mine\\n' > n/build.log && printf 'x\\n' > n/cache/x",
    ] {
        let (repo, _tmp, _head, out) = checkout_adding_after_meddling(meddle, &["n"])?;

        let out = out.map_err(|err| err.context(format!("after `{meddle}`")))?;
        assert!(out.head_update.is_some());
        assert_eq!(
            std::fs::read_to_string(repo.workdir_path("n").unwrap())?,
            "theirs\n",
            "like Git, an empty directory or one with only ignored files is replaced"
        );
    }
    Ok(())
}

#[test]
#[cfg(unix)]
fn checkout_refuses_to_overwrite_a_file_turned_symlink_after_the_snapshot() -> anyhow::Result<()> {
    // The link's target text is the file's content, so both hash to the same blob.
    let (repo, _tmp) = repo_with_meddling_filter("one", "rm -f a && ln -s one a")?;
    let head = repo.head_id()?.detach();
    let new_commit = commit_files(&repo, "change a", &[("a", Some("two"))])?;

    let err = safe_checkout_from_head(new_commit, &repo, Default::default())
        .expect_err("like Git, a file replaced by a symlink is a local change");

    snapbox::assert_data_eq!(
        err.to_string(),
        snapbox::str!["Uncommitted files would be overwritten by checkout: \"a\""]
    );
    assert_eq!(repo.head_id()?.detach(), head, "HEAD stays");
    assert!(repo.workdir_path("a").unwrap().is_symlink());
    Ok(())
}

#[test]
#[cfg(unix)]
fn checkout_refuses_to_overwrite_an_executable_turned_symlink_without_filemode()
-> anyhow::Result<()> {
    let (repo, _tmp) = repo_with_meddling_filter("one", "rm -f a && ln -s one a")?;
    git(&repo).args(["config", "core.filemode", "false"]).run();
    git(&repo).args(["update-index", "--chmod=+x", "a"]).run();
    git(&repo).args(["commit", "-qm", "a is executable"]).run();
    let head = repo.head_id()?.detach();
    let new_commit = build_commit(
        &repo,
        |tree| {
            let blob_id = repo.write_blob(b"two")?;
            tree.upsert("a", EntryKind::BlobExecutable, blob_id)?;
            Ok(())
        },
        "change a",
    )?;

    let err = safe_checkout_from_head(new_commit.id, &repo, Default::default())
        .expect_err("like Git, the type change counts even when the executable bit isn't tracked");

    snapbox::assert_data_eq!(
        err.to_string(),
        snapbox::str!["Uncommitted files would be overwritten by checkout: \"a\""]
    );
    assert_eq!(repo.head_id()?.detach(), head, "HEAD stays");
    assert!(repo.workdir_path("a").unwrap().is_symlink());
    Ok(())
}

#[test]
fn checkout_renames_a_file_by_case_only_like_git() -> anyhow::Result<()> {
    let (repo, _tmp) = writable_scenario("worktree-deletion-the-target-also-makes");
    let workdir = repo.workdir().expect("non-bare");
    if !gix::fs::Capabilities::probe(repo.git_dir()).ignore_case {
        // Only a case-insensitive filesystem finds `foo` when looking for `Foo`.
        return Ok(());
    }
    commit_in_worktree(&repo, &[("foo", "content\n")])?;
    let new_commit = commit_files(
        &repo,
        "rename foo to Foo",
        &[("foo", None), ("Foo", Some("content\n"))],
    )?;

    safe_checkout_from_head(new_commit, &repo, Default::default())?;

    assert_eq!(repo.head_id()?, new_commit);
    let names: Vec<_> = std::fs::read_dir(workdir)?
        .map(|entry| entry.map(|entry| entry.file_name()))
        .collect::<Result<_, _>>()?;
    assert!(
        names.iter().any(|name| name == "Foo") && !names.iter().any(|name| name == "foo"),
        "like Git, the file is renamed: {names:?}"
    );
    assert_eq!(std::fs::read_to_string(workdir.join("Foo"))?, "content\n");
    Ok(())
}

#[test]
fn checkout_keeps_directories_differing_only_in_case_like_git() -> anyhow::Result<()> {
    let (repo, _tmp) = writable_scenario("worktree-deletion-the-target-also-makes");
    if !gix::fs::Capabilities::probe(repo.git_dir()).ignore_case {
        // Only a case-insensitive filesystem puts `Foo/a` and `foo/b` in one directory.
        return Ok(());
    }
    let workdir = repo.workdir().expect("non-bare");
    std::fs::create_dir(workdir.join("Foo"))?;
    std::fs::write(workdir.join("Foo/a"), "a\n")?;
    std::fs::write(workdir.join("Foo/b"), "b\n")?;
    // `git add` would follow the case of the directory already in the index.
    for (path, file) in [("Foo/a", "Foo/a"), ("foo/b", "Foo/b")] {
        let id = git(&repo)
            .args(["hash-object", "-w", file])
            .output()?
            .stdout;
        let id = std::str::from_utf8(&id)?.trim().to_owned();
        git(&repo)
            .args(["update-index", "--add", "--cacheinfo"])
            .arg(format!("100644,{id},{path}"))
            .run();
    }
    git(&repo)
        .args(["commit", "-qm", "add Foo/a and foo/b"])
        .run();
    let new_commit = commit_files(&repo, "change keep", &[("keep", Some("changed\n"))])?;

    safe_checkout_from_head(new_commit, &repo, Default::default())?;

    assert_eq!(
        repo.head_id()?,
        new_commit,
        "like Git, directories may differ in case"
    );
    assert_eq!(std::fs::read_to_string(workdir.join("Foo/a"))?, "a\n");
    assert_eq!(std::fs::read_to_string(workdir.join("Foo/b"))?, "b\n");
    Ok(())
}

#[test]
#[cfg(unix)]
fn checkout_refuses_a_case_folded_alias_edited_after_the_snapshot() -> anyhow::Result<()> {
    let (repo, _tmp) = repo_with_meddling_filter("one\n", "printf 'edit\\n' >> a")?;
    if !gix::fs::Capabilities::probe(repo.git_dir()).ignore_case {
        // Only a case-insensitive filesystem finds `a` when looking for `A`.
        return Ok(());
    }
    let head = repo.head_id()?.detach();
    let new_commit = commit_files(&repo, "rename a to A", &[("a", None), ("A", Some("one\n"))])?;

    let err = safe_checkout_from_head(new_commit, &repo, Default::default())
        .expect_err("the file found under `A` is `a`, edited after the snapshot");

    snapbox::assert_data_eq!(
        err.to_string(),
        snapbox::str!["Uncommitted files would be overwritten by checkout: \"a\""]
    );
    assert_eq!(repo.head_id()?.detach(), head, "HEAD stays");
    assert_eq!(
        std::fs::read_to_string(repo.workdir_path("a").unwrap())?,
        "one\nedit\n"
    );
    Ok(())
}

#[test]
#[cfg(unix)]
fn checkout_replaces_an_ignored_fifo_where_it_adds_a_file_like_git() -> anyhow::Result<()> {
    let (repo, _tmp) = writable_scenario("worktree-deletion-the-target-also-makes");
    let fifo = repo.workdir_path("f").unwrap();
    std::fs::write(repo.git_dir().join("info/exclude"), "f\n")?;
    assert!(
        std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()?
            .success()
    );
    let new_commit = commit_files(&repo, "add f", &[("f", Some("tracked\n"))])?;

    check_out_in_time(&repo, new_commit)?;

    assert_eq!(repo.head_id()?, new_commit);
    assert_eq!(
        std::fs::read_to_string(&fifo)?,
        "tracked\n",
        "like Git, the ignored FIFO makes way for the file"
    );
    assert_eq!(
        untracked(&repo)?,
        Vec::<String>::new(),
        "nothing is left behind"
    );
    Ok(())
}

#[test]
#[cfg(unix)]
fn checkout_deletes_nothing_beneath_a_directory_replaced_by_a_file_after_the_snapshot()
-> anyhow::Result<()> {
    let (repo, _tmp) = repo_with_meddling_filter("one\n", "rm -rf d && printf 'file\\n' >d")?;
    let workdir = repo.workdir().expect("non-bare").to_owned();
    std::fs::create_dir(workdir.join("d"))?;
    std::fs::write(workdir.join("d/x"), "x\n")?;
    // Commit `d/x` without the meddling filter, which would replace `d` right away.
    let unfiltered = ["-c", "filter.meddle.clean=cat"];
    git(&repo).args(unfiltered).args(["add", "d/x"]).run();
    git(&repo)
        .args(unfiltered)
        .args(["commit", "-qm", "add d/x"])
        .run();
    let new_commit = commit_files(&repo, "delete d/x", &[("d/x", None)])?;

    safe_checkout_from_head(new_commit, &repo, Default::default())?;

    assert_eq!(repo.head_id()?, new_commit);
    assert_eq!(
        std::fs::read_to_string(workdir.join("d"))?,
        "file\n",
        "like a missing or symlinked parent, the file in the way of `d/x` stays"
    );
    Ok(())
}

#[test]
#[cfg(unix)]
fn checkout_replaces_a_read_only_file_like_git() -> anyhow::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;
    let (repo, _tmp) = writable_scenario("worktree-deletion-the-target-also-makes");
    let path = repo.workdir_path("keep").unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o444))?;
    let new_commit = commit_files(&repo, "change keep", &[("keep", Some("changed\n"))])?;

    safe_checkout_from_head(new_commit, &repo, Default::default())?;

    assert_eq!(repo.head_id()?, new_commit);
    assert_eq!(
        std::fs::read_to_string(&path)?,
        "changed\n",
        "like Git, a new file replaces the read-only one, as its directory allows it"
    );
    assert_eq!(
        untracked(&repo)?,
        Vec::<String>::new(),
        "nothing is left behind"
    );
    Ok(())
}

#[test]
#[cfg(unix)]
fn checkout_refuses_to_delete_a_file_made_executable_after_the_snapshot() -> anyhow::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;
    let (repo, _tmp) = repo_with_meddling_filter("one\n", "chmod +x a")?;
    let head = repo.head_id()?.detach();
    let new_commit = commit_files(&repo, "delete a", &[("a", None)])?;

    let err = safe_checkout_from_head(new_commit, &repo, Default::default())
        .expect_err("like Git, a mode change is a local change");

    snapbox::assert_data_eq!(
        err.to_string(),
        snapbox::str!["Uncommitted files would be overwritten by checkout: \"a\""]
    );
    assert_eq!(repo.head_id()?.detach(), head, "HEAD stays");
    let mode = std::fs::metadata(repo.workdir_path("a").unwrap())?
        .permissions()
        .mode();
    assert_ne!(mode & 0o111, 0, "the file stays executable");
    Ok(())
}

#[test]
fn checkout_keeps_a_staged_file_replaced_by_an_untracked_directory_like_git() -> anyhow::Result<()>
{
    let (repo, _tmp) = writable_scenario("worktree-deletion-the-target-also-makes");
    let workdir = repo.workdir().expect("non-bare");
    commit_in_worktree(&repo, &[("z", "z\n")])?;
    std::fs::write(workdir.join("d"), "saved\n")?;
    git(&repo).args(["add", "d"]).run();
    std::fs::remove_file(workdir.join("d"))?;
    std::fs::create_dir(workdir.join("d"))?;
    std::fs::write(workdir.join("d/x"), "x\n")?;
    let staged = repo.index()?.entry_by_path("d".into()).expect("staged").id;
    let new_commit = commit_files(&repo, "change z", &[("z", Some("z changed\n"))])?;

    safe_checkout_from_head(new_commit, &repo, Default::default())?;

    assert_eq!(repo.head_id()?, new_commit);
    assert_eq!(
        repo.open_index()?.entry_by_path("d".into()).map(|e| e.id),
        Some(staged),
        "like Git, the staged `d` stays as the checkout doesn't touch it"
    );
    assert_eq!(std::fs::read_to_string(workdir.join("d/x"))?, "x\n");
    assert_eq!(std::fs::read_to_string(workdir.join("z"))?, "z changed\n");
    Ok(())
}

/// Give `rela_path` the modification time `mtime` and record its stat in the index, like `git add`.
/// An `mtime` before the index is written makes the entry trustworthy by stat alone; a later one makes it racy.
fn record_index_stat_with_mtime(
    repo: &gix::Repository,
    rela_path: &str,
    mtime: std::time::SystemTime,
) -> anyhow::Result<()> {
    let path = repo.workdir_path(rela_path).expect("non-bare");
    std::fs::File::options()
        .write(true)
        .open(&path)?
        .set_modified(mtime)?;
    let mut index = repo.open_index()?;
    let position = index
        .entry_index_by_path(rela_path.into())
        .expect("tracked");
    index.entries_mut()[position].stat =
        gix::index::entry::Stat::from_fs(&gix::index::fs::Metadata::from_path_no_follow(&path)?)?;
    index.write(
        Default::default(),
        repo.refs.shared_repository_permissions,
        repo.fsync_settings()
            .method_for(gix::config::fsync::Components::INDEX),
    )?;
    Ok(())
}

fn long_ago() -> std::time::SystemTime {
    std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000)
}

#[test]
#[cfg(unix)]
fn checkout_writes_a_file_deleted_after_the_snapshot() -> anyhow::Result<()> {
    let (repo, _tmp) = writable_scenario("worktree-deletion-the-target-also-makes");
    let workdir = repo.workdir().expect("non-bare");
    commit_in_worktree(&repo, &[("a", "one\n"), ("z.f", "z\n")])?;
    // Cleaning `z.f` deletes `a` after the snapshot read it.
    std::fs::write(
        repo.git_dir().join("info/attributes"),
        "*.f filter=meddle\n",
    )?;
    git(&repo)
        .args([
            "config",
            "filter.meddle.clean",
            r#"sh -c 'rm -f "$GIT_DIR/../a"; cat'"#,
        ])
        .run();
    std::fs::write(workdir.join("z.f"), "z changed\n")?;
    let new_commit = commit_files(&repo, "change a", &[("a", Some("two\n"))])?;

    safe_checkout_from_head(new_commit, &repo, Default::default())?;

    // A missing file holds nothing to lose, so the new version is written.
    assert_eq!(std::fs::read_to_string(workdir.join("a"))?, "two\n");
    Ok(())
}

#[test]
fn checkout_updates_a_submodule_entry() -> anyhow::Result<()> {
    let (repo, _tmp) = writable_scenario("worktree-deletion-the-target-also-makes");
    let workdir = repo.workdir().expect("non-bare");
    let first = repo.head_id()?.detach();
    git(&repo)
        .args(["update-index", "--add", "--cacheinfo"])
        .arg(format!("160000,{first},sm"))
        .run();
    git(&repo).args(["commit", "-qm", "add sm"]).run();
    // An uninitialized submodule is an empty directory.
    std::fs::create_dir(workdir.join("sm"))?;
    let new_commit = build_commit(
        &repo,
        |tree| {
            tree.upsert("sm", EntryKind::Commit, repo.head_id()?.detach())?;
            Ok(())
        },
        "move sm",
    )?;

    safe_checkout_from_head(new_commit.id, &repo, Default::default())?;

    assert!(
        workdir.join("sm").is_dir(),
        "the submodule stays a directory"
    );
    Ok(())
}

#[test]
#[cfg(unix)]
fn checkout_replaces_a_hard_linked_file_without_changing_its_other_links() -> anyhow::Result<()> {
    let (repo, _tmp) = writable_scenario("worktree-deletion-the-target-also-makes");
    let workdir = repo.workdir().expect("non-bare");
    commit_in_worktree(&repo, &[("a", "same\n"), ("b", "same\n")])?;
    std::fs::remove_file(workdir.join("b"))?;
    std::fs::hard_link(workdir.join("a"), workdir.join("b"))?;
    let new_commit = commit_files(&repo, "change only a", &[("a", Some("changed\n"))])?;

    safe_checkout_from_head(new_commit, &repo, Default::default())?;

    // Like Git, `a` gets a new file, and `b`, a hard link to the old one, keeps its content.
    assert_eq!(std::fs::read_to_string(workdir.join("a"))?, "changed\n");
    assert_eq!(std::fs::read_to_string(workdir.join("b"))?, "same\n");
    assert_eq!(
        untracked(&repo)?,
        Vec::<String>::new(),
        "nothing is left behind"
    );
    Ok(())
}

#[test]
fn checkout_keeps_index_flags_of_files_it_does_not_change() -> anyhow::Result<()> {
    let (repo, _tmp) = writable_scenario("worktree-deletion-the-target-also-makes");
    git(&repo)
        .args(["update-index", "--assume-unchanged", "keep"])
        .run();
    let new_commit = commit_files(&repo, "add z", &[("z", Some("new\n"))])?;

    safe_checkout_from_head(new_commit, &repo, Default::default())?;

    snapbox::assert_data_eq!(
        git(&repo).args(["ls-files", "-v", "keep"]).output()?.stdout,
        snapbox::str![[r#"
h keep

"#]]
    );
    Ok(())
}

#[test]
fn a_file_the_worktree_already_changed_like_the_target_is_recorded() -> anyhow::Result<()> {
    let (repo, _tmp) = writable_scenario("worktree-deletion-the-target-also-makes");
    let x = repo.workdir().expect("non-bare").join("x");
    std::fs::write(&x, "two\n")?;
    let new_commit = commit_files(&repo, "change x like the worktree", &[("x", Some("two\n"))])?;

    safe_checkout_from_head(new_commit, &repo, Default::default())?;

    // The worktree already had the new commit's `x`, so nothing is left uncommitted.
    snapbox::assert_data_eq!(git_status(&repo)?, snapbox::str![""]);
    Ok(())
}

#[test]
fn staged_content_stays_where_the_worktree_already_has_the_target() -> anyhow::Result<()> {
    let (repo, _tmp) = writable_scenario("worktree-deletion-the-target-also-makes");
    let x = repo.workdir().expect("non-bare").join("x");
    std::fs::write(&x, "saved\n")?;
    git(&repo).args(["add", "x"]).run();
    std::fs::write(&x, "two\n")?;
    let staged = git(&repo)
        .args(["ls-files", "--stage", "x"])
        .output()?
        .stdout;
    let new_commit = commit_files(&repo, "change x like the worktree", &[("x", Some("two\n"))])?;

    safe_checkout_from_head(new_commit, &repo, Default::default())?;

    assert_eq!(
        git(&repo)
            .args(["ls-files", "--stage", "x"])
            .output()?
            .stdout
            .as_bstr(),
        staged.as_bstr(),
        "the staged version is the only copy of `saved`, so the index keeps it"
    );
    Ok(())
}

#[test]
fn an_untracked_file_the_target_adds_identically_is_recorded() -> anyhow::Result<()> {
    let (repo, _tmp) = writable_scenario("worktree-deletion-the-target-also-makes");
    std::fs::write(repo.workdir().expect("non-bare").join("y"), "added\n")?;
    let new_commit = commit_files(&repo, "add y like the worktree", &[("y", Some("added\n"))])?;

    safe_checkout_from_head(new_commit, &repo, Default::default())?;

    snapbox::assert_data_eq!(
        git_status(&repo)?,
        snapbox::str![[r#"
 D x

"#]]
    );
    Ok(())
}

#[test]
fn checkout_writes_what_the_index_already_has() -> anyhow::Result<()> {
    let (repo, _tmp) = writable_scenario("worktree-deletion-the-target-also-makes");
    let x = repo.workdir().expect("non-bare").join("x");
    std::fs::write(&x, "two\n")?;
    git(&repo).args(["add", "x"]).run();
    std::fs::write(&x, "one\n")?;
    let new_commit = commit_files(&repo, "change x to what is staged", &[("x", Some("two\n"))])?;

    safe_checkout_from_head(new_commit, &repo, Default::default())?;

    // Like `git checkout`: the index already has the target's version, so nothing is lost.
    assert_eq!(std::fs::read_to_string(&x)?, "two\n");
    snapbox::assert_data_eq!(git_status(&repo)?, snapbox::str![""]);
    Ok(())
}

/// A repository whose `sm` is a submodule with its files checked out, and a commit that changes
/// or removes it with `edit`.
fn repo_with_populated_submodule(
    edit: impl FnOnce(&gix::Repository, &mut gix::object::tree::Editor) -> anyhow::Result<()>,
) -> anyhow::Result<(
    gix::Repository,
    but_testsupport::gix_testtools::tempfile::TempDir,
    gix::ObjectId,
)> {
    let (repo, tmp) = writable_scenario("worktree-deletion-the-target-also-makes");
    let workdir = repo.workdir().expect("non-bare");
    let first = repo.head_id()?.detach();
    git(&repo)
        .args(["update-index", "--add", "--cacheinfo"])
        .arg(format!("160000,{first},sm"))
        .run();
    git(&repo).args(["commit", "-qm", "add sm"]).run();
    std::fs::create_dir(workdir.join("sm"))?;
    std::fs::write(workdir.join("sm/f"), "mine\n")?;
    let mut edit = Some(edit);
    let new_commit = build_commit(
        &repo,
        |tree| (edit.take().expect("called once"))(&repo, tree),
        "change sm",
    )?
    .id;
    Ok((repo, tmp, new_commit))
}

#[cfg(unix)]
#[test]
fn checkout_locks_the_target_of_a_symlinked_index() -> anyhow::Result<()> {
    let (repo, _tmp) = writable_scenario("worktree-deletion-the-target-also-makes");
    commit_in_worktree(&repo, &[("a", "one\n")])?;
    let new_commit = commit_files(&repo, "change a", &[("a", Some("two\n"))])?;
    let index = repo.index_path();
    let target = index.with_file_name("linked-index");
    std::fs::rename(&index, &target)?;
    std::os::unix::fs::symlink("linked-index", &index)?;
    let lock = target.with_extension("lock");
    std::fs::write(&lock, "")?;
    let before = repo_state(&repo)?;

    safe_checkout_from_head(new_commit, &repo, Default::default()).unwrap_err();
    assert_eq!(repo_state(&repo)?, before);
    std::fs::remove_file(lock)?;
    safe_checkout_from_head(new_commit, &repo, Default::default())?;
    assert!(index.is_symlink());
    assert_eq!(std::fs::read(repo.workdir().unwrap().join("a"))?, b"two\n");
    Ok(())
}

#[test]
fn checkout_changes_nothing_while_another_process_holds_the_index_lock() -> anyhow::Result<()> {
    let (repo, _tmp) = writable_scenario("worktree-deletion-the-target-also-makes");
    commit_in_worktree(&repo, &[("a", "one\n")])?;
    let new_commit = commit_files(&repo, "change a", &[("a", Some("two\n"))])?;
    std::fs::write(repo.git_dir().join("index.lock"), "")?;
    let before = repo_state(&repo)?;

    safe_checkout_from_head(new_commit, &repo, Default::default())
        .expect_err("like Git, checkout can't record anything while the index is locked");

    assert_eq!(
        repo_state(&repo)?,
        before,
        "like Git, it refuses before touching the worktree"
    );
    Ok(())
}

#[test]
fn checkout_replaces_a_file_with_the_directory_of_a_submodule_like_git() -> anyhow::Result<()> {
    let (repo, _tmp) = writable_scenario("worktree-deletion-the-target-also-makes");
    commit_in_worktree(&repo, &[("sm", "file\n")])?;
    let new_commit = build_commit(
        &repo,
        |tree| {
            tree.remove("sm")?;
            tree.upsert("sm", EntryKind::Commit, repo.head_id()?.detach())?;
            Ok(())
        },
        "turn sm into a submodule",
    )?;

    safe_checkout_from_head(new_commit.id, &repo, Default::default())?;

    assert_eq!(repo.head_id()?, new_commit.id);
    assert!(
        repo.workdir_path("sm").unwrap().is_dir(),
        "like Git, the file makes way for the submodule's directory"
    );
    Ok(())
}

#[test]
fn checkout_replaces_a_file_where_a_submodule_needs_a_directory_like_git() -> anyhow::Result<()> {
    let (repo, _tmp) = writable_scenario("worktree-deletion-the-target-also-makes");
    commit_in_worktree(&repo, &[("a", "file\n")])?;
    let new_commit = build_commit(
        &repo,
        |tree| {
            tree.remove("a")?;
            tree.upsert("a/sm", EntryKind::Commit, repo.head_id()?.detach())?;
            Ok(())
        },
        "add a submodule at a/sm",
    )?;

    safe_checkout_from_head(new_commit.id, &repo, Default::default())?;

    assert_eq!(repo.head_id()?, new_commit.id);
    assert!(
        repo.workdir_path("a/sm").unwrap().is_dir(),
        "like Git, the file `a` makes way for the directory holding the submodule"
    );
    Ok(())
}

#[test]
fn checkout_after_a_commit_changes_nothing_when_it_refuses() -> anyhow::Result<()> {
    let (repo, _tmp) = writable_scenario("worktree-deletion-the-target-also-makes");
    commit_in_worktree(&repo, &[("a", "one\n"), ("b", "one\n")])?;
    let workdir = repo.workdir().expect("non-bare");
    std::fs::write(workdir.join("a"), "mine\n")?;
    std::fs::write(workdir.join("b"), "two\n")?;
    // `b` was committed, as the override says, while the target changes `a` like the worktree
    // doesn't, so the merge conflicts.
    let consumed = repo
        .find_commit(commit_files(&repo, "commit b", &[("b", Some("two\n"))])?)?
        .tree_id()?
        .detach();
    let new_commit = commit_files(
        &repo,
        "commit b and change a",
        &[("a", Some("theirs\n")), ("b", Some("two\n"))],
    )?;
    let before = repo_state(&repo)?;

    safe_checkout_from_head(
        new_commit,
        &repo,
        checkout::Options {
            merge_base_override: Some(consumed),
            ..Default::default()
        },
    )
    .expect_err("the edit to `a` conflicts with the target");

    assert_eq!(
        repo_state(&repo)?,
        before,
        "HEAD, the index and every file stay as they were"
    );
    Ok(())
}

#[test]
fn checkout_keeps_the_directory_of_a_submodule_that_replaces_a_directory_like_git()
-> anyhow::Result<()> {
    let (repo, _tmp) = writable_scenario("worktree-deletion-the-target-also-makes");
    commit_in_worktree(&repo, &[("sm/f", "f\n")])?;
    let new_commit = build_commit(
        &repo,
        |tree| {
            tree.remove("sm")?;
            tree.upsert("sm", EntryKind::Commit, repo.head_id()?.detach())?;
            Ok(())
        },
        "turn the directory sm into a submodule",
    )?;

    safe_checkout_from_head(new_commit.id, &repo, Default::default())?;

    assert_eq!(repo.head_id()?, new_commit.id);
    assert!(
        repo.workdir_path("sm").unwrap().is_dir(),
        "like Git, the submodule's directory stays"
    );
    assert!(
        !repo.workdir_path("sm/f").unwrap().exists(),
        "the file the target removed is gone"
    );
    Ok(())
}

#[test]
fn checkout_removes_the_empty_directory_of_a_submodule_the_target_deletes() -> anyhow::Result<()> {
    let (repo, _tmp) = writable_scenario("worktree-deletion-the-target-also-makes");
    let workdir = repo.workdir().expect("non-bare");
    let first = repo.head_id()?.detach();
    git(&repo)
        .args(["update-index", "--add", "--cacheinfo"])
        .arg(format!("160000,{first},sm"))
        .run();
    git(&repo).args(["commit", "-qm", "add sm"]).run();
    // An uninitialized submodule is an empty directory.
    std::fs::create_dir(workdir.join("sm"))?;
    let new_commit = commit_files(&repo, "remove sm", &[("sm", None)])?;

    safe_checkout_from_head(new_commit, &repo, Default::default())?;

    assert_eq!(repo.head_id()?, new_commit);
    assert!(
        !workdir.join("sm").exists(),
        "like Git, the empty directory of the removed submodule goes"
    );
    Ok(())
}

#[test]
fn checkout_keeps_the_files_of_a_submodule_whose_entry_changes() -> anyhow::Result<()> {
    let (repo, _tmp, new_commit) = repo_with_populated_submodule(|repo, tree| {
        tree.upsert("sm", EntryKind::Commit, repo.head_id()?.detach())?;
        Ok(())
    })?;

    safe_checkout_from_head(new_commit, &repo, Default::default())?;

    assert_eq!(repo.head_id()?, new_commit);
    assert_eq!(
        std::fs::read_to_string(repo.workdir_path("sm/f").unwrap())?,
        "mine\n",
        "like Git, checkout doesn't touch the files of a submodule"
    );
    Ok(())
}

#[test]
fn checkout_keeps_the_files_of_a_submodule_the_target_deletes() -> anyhow::Result<()> {
    let (repo, _tmp, new_commit) = repo_with_populated_submodule(|_, tree| {
        tree.remove("sm")?;
        Ok(())
    })?;

    safe_checkout_from_head(new_commit, &repo, Default::default())?;

    assert_eq!(repo.head_id()?, new_commit);
    assert_eq!(
        std::fs::read_to_string(repo.workdir_path("sm/f").unwrap())?,
        "mine\n",
        "like Git, a submodule directory with files isn't removed"
    );
    Ok(())
}

#[test]
fn staged_changes_the_worktree_also_has_are_merged_with_the_target() -> anyhow::Result<()> {
    let (repo, _tmp) = writable_scenario("worktree-deletion-the-target-also-makes");
    let x = repo.workdir().expect("non-bare").join("x");
    std::fs::write(&x, "1\n2\n3\n4\n5\n6\n")?;
    git(&repo).args(["commit", "-qam", "lines"]).run();
    let new_commit = commit_files(
        &repo,
        "change the last line",
        &[("x", Some("1\n2\n3\n4\n5\nsix\n"))],
    )?;
    std::fs::write(&x, "one\n2\n3\n4\n5\n6\n")?;
    git(&repo).args(["add", "x"]).run();

    safe_checkout_from_head(new_commit, &repo, Default::default())?;

    // The worktree has the staged change, so checkout merges it like any uncommitted change.
    assert_eq!(std::fs::read_to_string(&x)?, "one\n2\n3\n4\n5\nsix\n");
    Ok(())
}

#[test]
fn checkout_refuses_while_the_index_has_an_unresolved_conflict() -> anyhow::Result<()> {
    let (repo, _tmp) = writable_scenario("required-filter-binary-git-form");
    let blob = repo.rev_parse_single("@:a.secret")?;
    let null = repo.object_hash().null();
    but_testsupport::invoke_bash(
        &format!(
            "printf '0 {null}\\ta.secret\\n100644 {blob} 1\\ta.secret\\n100644 {blob} 2\\ta.secret\\n100644 {blob} 3\\ta.secret\\n' | git update-index --index-info"
        ),
        &repo,
    );
    assert_eq!(
        git_status(&repo)?,
        "UU a.secret\n",
        "a conflict that was never marked as resolved"
    );
    let new_commit = commit_files(
        &repo,
        "change the conflicted file",
        &[("a.secret", Some("SECRET\0yvar1\npunatrq\nyvar3\n"))],
    )?;

    let head = repo.head_id()?.detach();
    let stages = git(&repo)
        .args(["ls-files", "--stage", "a.secret"])
        .output()?
        .stdout;

    let err = safe_checkout_from_head(new_commit, &repo, Default::default())
        .expect_err("like `git checkout`, checkout refuses until the conflict is resolved");

    snapbox::assert_data_eq!(
        err.to_string(),
        snapbox::str![
            "Unresolved conflicts in the index must be resolved before checkout: \"a.secret\""
        ]
    );
    assert_eq!(repo.head_id()?.detach(), head, "HEAD stays");
    assert_eq!(
        git(&repo)
            .args(["ls-files", "--stage", "a.secret"])
            .output()?
            .stdout
            .as_bstr(),
        stages.as_bstr(),
        "the conflict stays"
    );
    Ok(())
}

#[test]
fn conflicting_untracked_binary_file_is_recorded_as_conflict() -> anyhow::Result<()> {
    let (repo, _tmp) = writable_scenario("required-filter-binary-git-form");
    let workdir = repo.workdir().unwrap().to_owned();
    std::fs::write(workdir.join("blob.bin"), b"ours\0")?;
    let new_commit = commit_files(
        &repo,
        "add a binary file that the worktree also has, untracked",
        &[("blob.bin", Some("theirs\0"))],
    )?;

    let out = safe_checkout_from_head(
        new_commit,
        &repo,
        checkout::Options {
            allow_uncommitted_changes_to_conflict_with_new_head: true,
            ..Default::default()
        },
    )?;

    assert!(out.conflict_occurred, "both sides added different content");
    assert_eq!(
        git_status(&repo)?,
        "AA blob.bin\n",
        "the conflict is recorded in the index, so it can be resolved"
    );
    Ok(())
}

#[test]
#[cfg(unix)]
fn type_conflict_stages_follow_split_paths_and_preserve_unrelated_staging() -> anyhow::Result<()> {
    use gix::index::entry::{Mode, Stage};

    let (repo, _tmp) = writable_scenario("single-unsigned");
    let workdir = repo.workdir().expect("the fixture has a worktree");
    std::fs::write(workdir.join("base"), "staged\n")?;
    git(&repo).args(["add", "base"]).run();
    std::fs::write(workdir.join("base"), "base\n")?;
    let before = repo.open_index()?;
    let staged = before.entry_by_path("base".into()).expect("base is staged");
    std::os::unix::fs::symlink("destination", workdir.join("a"))?;
    let target = commit_files(&repo, "add a regular file", &[("a", Some("theirs\n"))])?;

    let out = safe_checkout_from_head(
        target,
        &repo,
        checkout::Options {
            allow_uncommitted_changes_to_conflict_with_new_head: true,
            ..Default::default()
        },
    )?;

    assert!(out.conflict_occurred, "both types need to be resolved");
    let index = repo.open_index()?;
    let entries: Vec<_> = index
        .entries()
        .iter()
        .map(|entry| (entry.path(&index), entry.stage(), entry.mode, entry.id))
        .collect();
    assert_eq!(
        entries,
        vec![
            (
                "a".into(),
                Stage::Ours,
                Mode::SYMLINK,
                repo.write_blob("destination")?.detach(),
            ),
            (
                "a~theirs".into(),
                Stage::Theirs,
                Mode::FILE,
                repo.write_blob("theirs\n")?.detach(),
            ),
            ("base".into(), Stage::Unconflicted, Mode::FILE, staged.id),
        ],
        "the index records the actual split paths without replacing unrelated staged content"
    );
    assert_eq!(
        index
            .entry_by_path("base".into())
            .expect("base remains staged")
            .stat,
        staged.stat,
        "the unchanged index entry keeps its cached stat"
    );
    assert_eq!(
        std::fs::read_link(workdir.join("a"))?,
        std::path::Path::new("destination"),
        "the worktree keeps its symlink"
    );
    assert_eq!(
        std::fs::read_to_string(workdir.join("a~theirs"))?,
        "theirs\n",
        "the other file is available at its conflict path"
    );
    Ok(())
}

#[test]
fn checkout_refuses_to_replace_a_modified_file_with_a_directory() -> anyhow::Result<()> {
    let (repo, _tmp) = writable_scenario("worktree-modification-the-target-deletes");
    let target = commit_files(
        &repo,
        "replace the locally modified file with a directory",
        &[("x", None), ("x/child", Some("target\n"))],
    )?;
    // Unlike a content conflict, this can't be left for the user to resolve in place:
    // writing `x/child` would require removing or moving the locally modified file `x`.
    assert_file_directory_conflict_leaves_repo_intact(&repo, target)
}

#[test]
fn checkout_refuses_to_replace_an_untracked_directory_with_a_file() -> anyhow::Result<()> {
    let (repo, _tmp) = writable_scenario("single-unsigned");
    let workdir = repo.workdir().expect("the fixture has a worktree");
    std::fs::create_dir(workdir.join("a"))?;
    std::fs::write(workdir.join("a/child"), "worktree\n")?;
    let target = commit_files(
        &repo,
        "replace the worktree directory",
        &[("a", Some("theirs\n"))],
    )?;
    assert_file_directory_conflict_leaves_repo_intact(&repo, target)
}

#[test]
fn checkout_refuses_to_replace_a_directory_of_ignored_files_with_a_file() -> anyhow::Result<()> {
    let (repo, _tmp) = writable_scenario("worktree-modification-the-target-deletes");
    let target = commit_files(&repo, "modify `x`", &[("x", Some("theirs\n"))])?;
    let x = repo
        .workdir()
        .expect("the fixture has a worktree")
        .join("x");
    std::fs::remove_file(&x)?;
    std::fs::create_dir(&x)?;
    std::fs::write(x.join("ignored"), "worktree\n")?;
    std::fs::write(repo.git_dir().join("info/exclude"), "ignored\n")?;

    assert_file_directory_conflict_leaves_repo_intact(&repo, target)
}

fn assert_file_directory_conflict_leaves_repo_intact(
    repo: &gix::Repository,
    target: gix::ObjectId,
) -> anyhow::Result<()> {
    let before = repo_state(repo)?;
    let error = safe_checkout_from_head(
        target,
        repo,
        checkout::Options {
            allow_uncommitted_changes_to_conflict_with_new_head: true,
            ..Default::default()
        },
    )
    .expect_err("allowing content conflicts does not permit a file/directory conflict");

    assert!(
        error.to_string().contains("file-directory conflict"),
        "the structural refusal remains explicit: {error:#}"
    );
    assert_eq!(
        repo_state(repo)?,
        before,
        "refusal leaves HEAD, the index and the worktree unchanged"
    );
    Ok(())
}

#[test]
fn filtered_files_are_added_and_deleted_while_worktree_edits_survive() -> anyhow::Result<()> {
    let (repo, _tmp) = writable_scenario("required-filter-binary-git-form");
    let workdir = repo.workdir().unwrap().to_owned();
    std::fs::write(workdir.join("b.secret"), "b edited in worktree\n")?;

    let new_commit = commit_files(
        &repo,
        "delete and add filtered files",
        &[
            ("a.secret", None),
            ("dir/new.secret", Some("SECRET\0arj\n")),
        ],
    )?;

    safe_checkout_from_head(new_commit, &repo, Default::default())?;

    assert!(
        !workdir.join("a.secret").exists(),
        "filtered files deleted in the target are removed"
    );
    assert_eq!(
        std::fs::read(workdir.join("dir/new.secret"))?.as_bstr(),
        "new\n",
        "filtered files added in the target are smudged"
    );
    assert_eq!(
        std::fs::read(workdir.join("b.secret"))?.as_bstr(),
        "b edited in worktree\n",
        "the user's edit to a filtered file survives"
    );
    assert_eq!(
        git_status(&repo)?,
        " M b.secret\n",
        "only the user's edit remains as a change"
    );
    Ok(())
}

#[test]
fn status_does_not_clean_filtered_files_written_by_checkout() -> anyhow::Result<()> {
    let (repo, _tmp) = writable_scenario("required-filter-binary-git-form");
    let new_commit = commit_files(
        &repo,
        "change the filtered file",
        &[("a.secret", Some("SECRET\0yvar1\npunatrq\nyvar3\n"))],
    )?;
    safe_checkout_from_head(new_commit, &repo, Default::default())?;

    // Files written in the same second as the index are racily clean and always re-hashed, as in Git.
    // Age them relative to the index so status relies on the recorded stat, as it does a moment later.
    std::fs::File::options()
        .write(true)
        .open(repo.index_path())?
        .set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(2))?;
    let clean_calls = repo.git_dir().join("clean-calls");
    std::fs::write(&clean_calls, "")?;
    let changes = but_core::diff::worktree_changes(&repo)?.changes;

    assert!(changes.is_empty(), "the checkout leaves no changes behind");
    assert!(
        !std::fs::read_to_string(&clean_calls)?.contains("a.secret"),
        "the index records the written file's stat, so status needs no clean filter run to compare it"
    );
    Ok(())
}

/// Everything the worktree of `repo` holds, as the changes a caller has committed or saved.
fn worktree_tree(repo: &gix::Repository) -> anyhow::Result<gix::ObjectId> {
    let mut repo = repo.clone();
    repo.config_snapshot_mut()
        .set_value(&gix::config::tree::Status::SHOW_UNTRACKED_FILES, "all")?;
    #[expect(deprecated)]
    repo.create_wd_tree(0)
}

fn swap_uncommitted_changes(
    repo: &gix::Repository,
    new_head: gix::ObjectId,
    swap: checkout::SwapUncommittedChanges,
) -> anyhow::Result<checkout::Outcome> {
    safe_checkout_from_head(
        new_head,
        repo,
        checkout::Options {
            allow_uncommitted_changes_to_conflict_with_new_head: true,
            swap_uncommitted_changes: Some(swap),
            ..Default::default()
        },
    )
}

#[test]
fn swapped_changes_take_the_place_of_the_worktrees_own() -> anyhow::Result<()> {
    let (repo, _tmp) = writable_scenario("single-unsigned");
    let workdir = repo.workdir().expect("non-bare");
    commit_in_worktree(
        &repo,
        &[
            ("a", "base\n"),
            ("b", "base\n"),
            ("c", "base\n"),
            ("d", "base\n"),
        ],
    )?;
    let base = repo.head_tree_id()?.detach();
    let changed = commit_files(
        &repo,
        "saved",
        &[
            ("b", Some("saved\n")),
            ("d", None),
            ("saved", Some("saved\n")),
        ],
    )?;
    let changed = repo.find_commit(changed)?.tree_id()?.detach();
    let new_head = commit_files(&repo, "move on", &[("c", Some("new\n"))])?;
    git(&repo)
        .args(["config", "status.showUntrackedFiles", "no"])
        .run();
    let repo = open_repo(workdir)?;
    std::fs::write(workdir.join("a"), "own\n")?;
    std::fs::write(workdir.join("staged"), "own\n")?;
    git(&repo).args(["add", "staged"]).run();
    std::fs::write(workdir.join("own"), "own\n")?;
    let worktree = worktree_tree(&repo)?;

    let outcome = swap_uncommitted_changes(
        &repo,
        new_head,
        checkout::SwapUncommittedChanges {
            worktree: Some(worktree),
            base,
            changed,
        },
    )?;

    assert!(!outcome.conflict_occurred);
    git(&repo)
        .args(["config", "status.showUntrackedFiles", "all"])
        .run();
    assert_eq!(
        git_status(&repo)?,
        " M b\n D d\n?? saved\n",
        "the saved changes are there, unstaged, and the worktree's own are gone"
    );
    assert_eq!(std::fs::read_to_string(workdir.join("b"))?, "saved\n");
    assert_eq!(std::fs::read_to_string(workdir.join("c"))?, "new\n");
    Ok(())
}

#[test]
fn swapping_refuses_a_worktree_with_changes_the_caller_does_not_know() -> anyhow::Result<()> {
    let (repo, _tmp) = writable_scenario("single-unsigned");
    let workdir = repo.workdir().expect("non-bare");
    commit_in_worktree(&repo, &[("a", "base\n")])?;
    let base = repo.head_tree_id()?.detach();
    let new_head = commit_files(&repo, "move on", &[("a", Some("new\n"))])?;
    let worktree = worktree_tree(&repo)?;
    std::fs::write(
        workdir.join("late"),
        "written after the worktree was saved\n",
    )?;
    let before = (
        disk(&repo)?,
        std::fs::read(repo.index_path())?,
        repo.head_id()?.detach(),
    );

    let err = swap_uncommitted_changes(
        &repo,
        new_head,
        checkout::SwapUncommittedChanges {
            worktree: Some(worktree),
            base,
            changed: base,
        },
    )
    .expect_err("the late file would be lost");

    snapbox::assert_data_eq!(
        err.to_string(),
        snapbox::str!["The worktree changed while its changes were being committed or saved"]
    );
    let after = (
        disk(&repo)?,
        std::fs::read(repo.index_path())?,
        repo.head_id()?.detach(),
    );
    assert_eq!(after, before);
    Ok(())
}

#[test]
fn swapping_discards_a_worktree_that_cannot_be_read() -> anyhow::Result<()> {
    let (repo, _tmp) = writable_scenario("single-unsigned");
    let workdir = repo.workdir().expect("non-bare");
    commit_in_worktree(
        &repo,
        &[
            (".gitattributes", "*.utf16 working-tree-encoding=UTF-16LE\n"),
            (".gitmodules", "[submodule \"sm\"]\n\tpath = sm\n"),
            ("deleted", "base\n"),
            ("dir/file", "base\n"),
            ("file", "base\n"),
            ("same", "base\n"),
        ],
    )?;
    let base = repo.head_tree_id()?.detach();
    let saved = [
        ("ignored/saved", Some("saved\n")),
        ("saved", Some("saved\n")),
    ];
    let changed = commit_files(&repo, "saved", &saved)?;
    let changed = repo.find_commit(changed)?.tree_id()?.detach();
    std::fs::write(workdir.join(".gitmodules"), "<<<<<<< ours\n")?;
    std::fs::remove_file(workdir.join("deleted"))?;
    std::fs::remove_dir_all(workdir.join("dir"))?;
    std::fs::write(workdir.join("dir"), "own\n")?;
    std::fs::remove_file(workdir.join("file"))?;
    std::fs::create_dir(workdir.join("file"))?;
    std::fs::write(workdir.join("file/own"), "own\n")?;
    std::fs::write(workdir.join("staged"), "own\n")?;
    git(&repo).args(["add", "staged"]).run();
    std::fs::write(workdir.join("odd.utf16"), "odd")?;
    worktree_tree(&repo).expect_err("an odd number of bytes isn't UTF-16");
    #[cfg(unix)]
    let _socket = {
        use std::os::unix::fs::PermissionsExt as _;
        let ignore = workdir.join("ignored/.gitignore");
        std::fs::create_dir(workdir.join("ignored"))?;
        std::fs::write(workdir.join("ignored/saved"), "own\n")?;
        std::fs::write(&ignore, "own\n")?;
        std::fs::set_permissions(&ignore, std::fs::Permissions::from_mode(0o000))?;
        std::os::unix::net::UnixListener::bind(workdir.join("socket"))?
    };

    swap_uncommitted_changes(
        &repo,
        repo.head_id()?.detach(),
        checkout::SwapUncommittedChanges {
            worktree: None,
            base,
            changed,
        },
    )?;

    #[cfg(unix)]
    {
        assert!(
            workdir.join("socket").symlink_metadata().is_ok(),
            "it was never saved, as Git can't track it"
        );
        std::fs::remove_file(workdir.join("ignored/.gitignore"))?;
        std::fs::remove_file(workdir.join("socket"))?;
    }
    assert_eq!(git_status(&repo)?, "?? ignored/\n?? saved\n");
    assert_eq!(
        std::fs::read_to_string(workdir.join("ignored/saved"))?,
        "saved\n"
    );
    assert_eq!(std::fs::read_to_string(workdir.join("dir/file"))?, "base\n");
    Ok(())
}

#[test]
fn swapped_changes_merge_with_the_attributes_of_the_new_head() -> anyhow::Result<()> {
    let (repo, _tmp) = writable_scenario("single-unsigned");
    commit_in_worktree(&repo, &[("text", "base\n"), ("union", "base\n")])?;
    let base = repo.head_tree_id()?.detach();
    let changed = commit_files(
        &repo,
        "saved",
        &[("text", Some("saved\n")), ("union", Some("saved\n"))],
    )?;
    let new_head = commit_files(
        &repo,
        "move on",
        &[
            (".gitattributes", Some("union merge=union\n")),
            ("text", Some("new\n")),
            ("union", Some("new\n")),
        ],
    )?;

    let outcome = swap_uncommitted_changes(
        &repo,
        new_head,
        checkout::SwapUncommittedChanges {
            worktree: Some(worktree_tree(&repo)?),
            base,
            changed: repo.find_commit(changed)?.tree_id()?.detach(),
        },
    )?;

    assert!(outcome.conflict_occurred);
    let workdir = repo.workdir().expect("non-bare");
    assert_eq!(
        std::fs::read_to_string(workdir.join("union"))?,
        "saved\nnew\n"
    );
    assert_eq!(git_status(&repo)?, "UU text\n M union\n");
    let no_temporary_index = std::fs::read_dir(repo.git_dir())?
        .filter_map(Result::ok)
        .all(|entry| !entry.file_name().to_string_lossy().starts_with(".tmp"));
    assert!(no_temporary_index);
    Ok(())
}

#[test]
fn swapped_changes_to_a_filtered_text_file_are_merged_once() -> anyhow::Result<()> {
    let (repo, _tmp) = writable_scenario("single-unsigned");
    for command in ["clean", "smudge"] {
        git(&repo)
            .args(["config", &format!("filter.pass.{command}"), "cat"])
            .run();
    }
    let workdir = repo.workdir().expect("non-bare");
    let repo = open_repo(workdir)?;
    let text = "1\n2\n3\n4\n5\n6\n7\n";
    commit_in_worktree(
        &repo,
        &[(".gitattributes", "text filter=pass\n"), ("text", text)],
    )?;
    let base = repo.head_tree_id()?.detach();
    let changed = commit_files(
        &repo,
        "saved",
        &[("text", Some(&text.replace('1', "saved")))],
    )?;
    let new_head = commit_files(
        &repo,
        "move on",
        &[("text", Some(&text.replace('7', "new")))],
    )?;

    swap_uncommitted_changes(
        &repo,
        new_head,
        checkout::SwapUncommittedChanges {
            worktree: Some(worktree_tree(&repo)?),
            base,
            changed: repo.find_commit(changed)?.tree_id()?.detach(),
        },
    )?;

    assert_eq!(
        std::fs::read_to_string(workdir.join("text"))?,
        "saved\n2\n3\n4\n5\n6\nnew\n"
    );
    Ok(())
}

#[test]
fn swapped_changes_show_even_if_the_index_hid_changes_to_the_file() -> anyhow::Result<()> {
    for (flag, saved, status) in [
        ("--assume-unchanged", Some("saved\n"), " M a\n"),
        ("--skip-worktree", Some("saved\n"), " M a\n"),
        ("--assume-unchanged", None, " D a\n"),
        ("--skip-worktree", None, " D a\n"),
    ] {
        let (repo, _tmp) = writable_scenario("single-unsigned");
        commit_in_worktree(&repo, &[("a", "base\n")])?;
        let base = repo.head_tree_id()?.detach();
        let changed = commit_files(&repo, "saved", &[("a", saved)])?;
        git(&repo).args(["update-index", flag, "a"]).run();

        swap_uncommitted_changes(
            &repo,
            repo.head_id()?.detach(),
            checkout::SwapUncommittedChanges {
                worktree: Some(worktree_tree(&repo)?),
                base,
                changed: repo.find_commit(changed)?.tree_id()?.detach(),
            },
        )?;

        assert_eq!(git_status(&repo)?, status, "{flag}");
    }
    Ok(())
}

#[test]
fn swapped_changes_follow_a_rename() -> anyhow::Result<()> {
    let (repo, _tmp) = writable_scenario("single-unsigned");
    let text = "1\n2\n3\n4\n5\n6\n7\n";
    let saved = text.replace('1', "saved");
    commit_in_worktree(&repo, &[("old", text)])?;
    let base = repo.head_tree_id()?.detach();
    let changed = commit_files(&repo, "saved", &[("old", Some(&saved))])?;
    let new_head = commit_files(&repo, "rename", &[("old", None), ("new", Some(text))])?;

    let outcome = swap_uncommitted_changes(
        &repo,
        new_head,
        checkout::SwapUncommittedChanges {
            worktree: Some(worktree_tree(&repo)?),
            base,
            changed: repo.find_commit(changed)?.tree_id()?.detach(),
        },
    )?;

    assert!(!outcome.conflict_occurred);
    assert_eq!(git_status(&repo)?, " M new\n");
    let workdir = repo.workdir().expect("non-bare");
    assert_eq!(std::fs::read_to_string(workdir.join("new"))?, saved);
    Ok(())
}

#[test]
fn swapped_changes_can_conflict_where_the_worktree_has_a_directory() -> anyhow::Result<()> {
    for discard in [false, true] {
        let (repo, _tmp) = writable_scenario("single-unsigned");
        let workdir = repo.workdir().expect("non-bare");
        commit_in_worktree(&repo, &[("a", "base\n")])?;
        let base = repo.head_tree_id()?.detach();
        let changed = commit_files(&repo, "saved", &[("a", Some("saved\n"))])?;
        let new_head = commit_files(&repo, "move on", &[("a", Some("new\n"))])?;
        std::fs::remove_file(workdir.join("a"))?;
        std::fs::create_dir(workdir.join("a"))?;
        std::fs::write(workdir.join("a/own"), "own\n")?;
        let worktree = match discard {
            true => None,
            false => Some(worktree_tree(&repo)?),
        };

        let outcome = swap_uncommitted_changes(
            &repo,
            new_head,
            checkout::SwapUncommittedChanges {
                worktree,
                base,
                changed: repo.find_commit(changed)?.tree_id()?.detach(),
            },
        )?;

        assert!(outcome.conflict_occurred);
        assert_eq!(git_status(&repo)?, "UU a\n", "discard: {discard}");
        assert_eq!(
            std::fs::read_to_string(workdir.join("a"))?,
            "<<<<<<< ours\nsaved\n=======\nnew\n>>>>>>> theirs\n"
        );
    }
    Ok(())
}

#[test]
fn a_swapped_file_in_the_way_of_a_directory_is_moved_aside() -> anyhow::Result<()> {
    let (repo, _tmp) = writable_scenario("single-unsigned");
    let base = repo.head_tree_id()?.detach();
    let changed = commit_files(&repo, "saved", &[("d", Some("saved\n"))])?;
    let new_head = commit_files(&repo, "move on", &[("d/f", Some("new\n"))])?;

    swap_uncommitted_changes(
        &repo,
        new_head,
        checkout::SwapUncommittedChanges {
            worktree: Some(worktree_tree(&repo)?),
            base,
            changed: repo.find_commit(changed)?.tree_id()?.detach(),
        },
    )?;

    let workdir = repo.workdir().expect("non-bare");
    assert_eq!(std::fs::read_to_string(workdir.join("d/f"))?, "new\n");
    assert_eq!(std::fs::read_to_string(workdir.join("d~ours"))?, "saved\n");
    assert_eq!(git_status(&repo)?, "AU d~ours\n");
    Ok(())
}

#[test]
#[cfg(unix)]
fn checkout_puts_the_files_back_if_it_cannot_write_the_index() -> anyhow::Result<()> {
    let (repo, _tmp) = writable_scenario("single-unsigned");
    commit_in_worktree(&repo, &[("a.f", "one\n"), ("gone", "one\n")])?;
    let new_head = commit_files(&repo, "change", &[("a.f", Some("two\n")), ("gone", None)])?;
    std::fs::write(
        repo.git_dir().join("info/attributes"),
        "*.f filter=unlock\n",
    )?;
    // Something else takes the lock away while filters run, so the index can't be moved into place.
    git(&repo)
        .args([
            "config",
            "filter.unlock.smudge",
            r#"sh -c 'rm -f "$GIT_DIR/index.lock"; cat'"#,
        ])
        .run();
    let before = repo_state(&repo)?;

    safe_checkout_from_head(new_head, &repo, Default::default())
        .expect_err("the index lock is gone");

    assert_eq!(repo_state(&repo)?, before);
    Ok(())
}

#[test]
fn the_index_stays_locked_until_what_goes_with_a_checkout_is_done() -> anyhow::Result<()> {
    let (repo, _tmp) = writable_scenario("single-unsigned");
    commit_in_worktree(&repo, &[("a", "one\n"), ("b", "one\n")])?;
    let workdir = repo.workdir().expect("non-bare");
    std::fs::write(workdir.join("b"), "staged\n")?;
    git(&repo).args(["add", "b"]).run();
    let new_head = commit_files(&repo, "change a", &[("a", Some("two\n"))])?;

    but_core::worktree::safe_checkout_from_head_and(new_head, &repo, Default::default(), || {
        std::fs::write(workdir.join("other"), "other\n")?;
        let out = git(&repo).args(["add", "other"]).output()?;
        assert!(
            !out.status.success(),
            "putting the index back would drop what was staged meanwhile"
        );
        anyhow::bail!("can't finish")
    })
    .expect_err("finishing fails");

    assert_eq!(std::fs::read_to_string(workdir.join("a"))?, "one\n");
    assert_eq!(git_status(&repo)?, "M  b\n?? other\n");
    git(&repo).args(["add", "other"]).run();
    assert_eq!(git_status(&repo)?, "M  b\nA  other\n", "the lock is gone");
    Ok(())
}

/// Write `files` as `(path, content)` into the worktree of `repo` and commit them with Git.
fn commit_in_worktree(repo: &gix::Repository, files: &[(&str, &str)]) -> anyhow::Result<()> {
    let workdir = repo.workdir().expect("non-bare");
    for (path, content) in files {
        let path = workdir.join(path);
        std::fs::create_dir_all(path.parent().expect("in the worktree"))?;
        std::fs::write(path, content)?;
    }
    let paths: Vec<_> = files.iter().map(|(path, _)| *path).collect();
    git(repo).arg("add").args(&paths).run();
    git(repo)
        .args(["commit", "-qm", &format!("add {}", paths.join(", "))])
        .run();
    Ok(())
}

/// Everything a checkout may change: HEAD, the raw index file, and the worktree's [`disk()`].
#[derive(Debug, PartialEq)]
struct RepoState {
    head: gix::ObjectId,
    index: Vec<u8>,
    disk: Vec<String>,
}

fn repo_state(repo: &gix::Repository) -> anyhow::Result<RepoState> {
    Ok(RepoState {
        head: repo.head_id()?.detach(),
        index: std::fs::read(repo.index_path())?,
        disk: disk(repo)?,
    })
}

/// Check out `commit` in `repo` on another thread, failing if it doesn't finish in time.
fn check_out_in_time(repo: &gix::Repository, commit: gix::ObjectId) -> anyhow::Result<()> {
    let (tx, rx) = std::sync::mpsc::channel();
    let repo = repo.clone();
    std::thread::spawn(move || {
        let outcome = safe_checkout_from_head(commit, &repo, Default::default());
        tx.send(outcome.map(drop).map_err(|err| err.to_string()))
    });
    rx.recv_timeout(std::time::Duration::from_secs(20))
        .map_err(|_| anyhow::anyhow!("checkout didn't finish"))?
        .map_err(anyhow::Error::msg)
}

/// The untracked files in the worktree of `repo`, as `git status` lists them.
fn untracked(repo: &gix::Repository) -> anyhow::Result<Vec<String>> {
    let status = git(repo)
        .args(["status", "--porcelain", "--untracked-files=all"])
        .output()?
        .stdout;
    Ok(String::from_utf8(status)?
        .lines()
        .filter_map(|line| line.strip_prefix("?? ").map(ToOwned::to_owned))
        .collect())
}

/// What macOS writes onto a volume some time after mounting it, as the disk image at `m/`.
const VOLUME_EVENTS: &str = ".fseventsd";

/// Every path below the worktree root except `.git`, without following symlinks: directories end
/// in `/`, symlinks show their target, and files their content and whether they're executable.
fn disk(repo: &gix::Repository) -> anyhow::Result<Vec<String>> {
    fn walk(
        dir: &std::path::Path,
        root: &std::path::Path,
        out: &mut Vec<String>,
    ) -> anyhow::Result<()> {
        for entry in std::fs::read_dir(dir)? {
            let path = entry?.path();
            let rela = path.strip_prefix(root)?.display().to_string();
            if rela == ".git" || path.file_name().is_some_and(|name| name == VOLUME_EVENTS) {
                continue;
            }
            let md = path.symlink_metadata()?;
            if md.is_symlink() {
                out.push(format!(
                    "{rela} -> {}",
                    std::fs::read_link(&path)?.display()
                ));
            } else if md.is_dir() {
                out.push(format!("{rela}/"));
                walk(&path, root, out)?;
            } else {
                let content = std::fs::read(&path)?;
                let executable = if gix::fs::is_executable(&md) {
                    " (executable)"
                } else {
                    ""
                };
                out.push(format!("{rela} = {:?}{executable}", content.as_bstr()));
            }
        }
        Ok(())
    }
    let root = repo.workdir().expect("non-bare");
    let mut out = Vec::new();
    walk(root, root, &mut out)?;
    out.sort();
    Ok(out)
}

#[test]
#[cfg(unix)]
fn checkout_keeps_the_permissions_of_a_directory_whose_only_file_it_replaces_like_git()
-> anyhow::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;
    let (repo, _tmp) = writable_scenario("worktree-deletion-the-target-also-makes");
    commit_in_worktree(&repo, &[("private/secret", "one\n")])?;
    let new_commit = commit_files(
        &repo,
        "change the secret",
        &[("private/secret", Some("two\n"))],
    )?;
    let private = repo.workdir_path("private").unwrap();
    std::fs::set_permissions(&private, std::fs::Permissions::from_mode(0o700))?;

    safe_checkout_from_head(new_commit, &repo, Default::default())?;

    assert_eq!(std::fs::read_to_string(private.join("secret"))?, "two\n");
    assert_eq!(
        std::fs::metadata(&private)?.permissions().mode() & 0o777,
        0o700,
        "like Git, the directory stays as it was, so the new file is as private as the old one"
    );
    Ok(())
}

#[test]
#[cfg(unix)]
fn checkout_changes_and_deletes_files_on_another_filesystem_than_git() -> anyhow::Result<()> {
    let Some(m) = repo_with_m_on_another_filesystem()? else {
        eprintln!("skipped: no other filesystem to put `m` on");
        return Ok(());
    };
    let repo = &m.repo;
    commit_in_worktree(repo, &[("m/changed", "before\n"), ("m/gone/f", "gone\n")])?;
    let new_commit = commit_files(
        repo,
        "change m/changed, delete m/gone/f",
        &[("m/changed", Some("after\n")), ("m/gone/f", None)],
    )?;

    safe_checkout_from_head(new_commit, repo, Default::default())?;

    assert_eq!(repo.head_id()?, new_commit);
    let m_dir = repo.workdir_path("m").expect("non-bare");
    let in_m: Vec<_> = std::fs::read_dir(&m_dir)?
        .map(|entry| Ok(entry?.file_name().to_string_lossy().into_owned()))
        .filter(|name: &anyhow::Result<String>| {
            name.as_ref().map_or(true, |name| name != VOLUME_EVENTS)
        })
        .collect::<anyhow::Result<_>>()?;
    assert_eq!(in_m, ["changed"], "nothing is left of what was moved aside");
    assert_eq!(std::fs::read_to_string(m_dir.join("changed"))?, "after\n");
    Ok(())
}

#[test]
#[cfg(unix)]
fn checkout_moves_files_aside_below_a_read_only_top_of_their_filesystem() -> anyhow::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let Some(m) = repo_with_m_on_another_filesystem()? else {
        eprintln!("skipped: no other filesystem to put `m` on");
        return Ok(());
    };
    let repo = &m.repo;
    commit_in_worktree(
        repo,
        &[("m/src/changed", "before\n"), ("m/src/gone", "gone\n")],
    )?;
    let new_commit = commit_files(
        repo,
        "change m/src/changed, delete m/src/gone",
        &[("m/src/changed", Some("after\n")), ("m/src/gone", None)],
    )?;
    // The top of the filesystem of `m` is either `m` or the worktree.
    let read_only = [
        repo.workdir().expect("non-bare").to_owned(),
        repo.workdir_path("m").expect("non-bare"),
    ];
    let set_mode = |mode| -> std::io::Result<()> {
        read_only.iter().try_for_each(|dir| {
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(mode))
        })
    };
    set_mode(0o555)?;
    if std::fs::write(read_only[1].join("probe"), "").is_ok() {
        // Directory permissions don't apply to root.
        set_mode(0o755)?;
        return Ok(());
    }

    let out = safe_checkout_from_head(new_commit, repo, Default::default());
    set_mode(0o755)?;

    out?;
    let src = repo.workdir_path("m/src").expect("non-bare");
    let in_src: Vec<_> = std::fs::read_dir(&src)?
        .map(|entry| Ok(entry?.file_name().to_string_lossy().into_owned()))
        .collect::<anyhow::Result<_>>()?;
    assert_eq!(
        in_src,
        ["changed"],
        "nothing is left of what was moved aside"
    );
    assert_eq!(std::fs::read_to_string(src.join("changed"))?, "after\n");
    Ok(())
}

/// A repository whose `m/` is on another filesystem than its Git directory.
#[cfg(unix)]
struct WithMOnAnotherFilesystem {
    repo: gix::Repository,
    /// What's mounted at `m/`, if anything, to unmount when dropped.
    mountpoint: Option<std::path::PathBuf>,
    _dirs: Vec<Box<dyn std::any::Any>>,
}

#[cfg(unix)]
impl Drop for WithMOnAnotherFilesystem {
    fn drop(&mut self) {
        if let Some(mountpoint) = &self.mountpoint {
            std::process::Command::new("hdiutil")
                .args(["detach", "-quiet", "-force"])
                .arg(mountpoint)
                .status()
                .ok();
        }
    }
}

/// A repository with `m/` on another filesystem than its Git directory, if this system can make
/// one without privileges: a disk image mounted at `m/` on macOS, or on Linux, the whole worktree
/// in `/dev/shm` with the Git directory elsewhere.
#[cfg(unix)]
fn repo_with_m_on_another_filesystem() -> anyhow::Result<Option<WithMOnAnotherFilesystem>> {
    match repo_with_a_disk_image_mounted_at_m()? {
        Some(repo) => Ok(Some(repo)),
        None => repo_in_dev_shm_with_git_elsewhere(),
    }
}

#[cfg(unix)]
fn repo_with_a_disk_image_mounted_at_m() -> anyhow::Result<Option<WithMOnAnotherFilesystem>> {
    let (repo, tmp) = writable_scenario("worktree-deletion-the-target-also-makes");
    let images = but_testsupport::gix_testtools::tempfile::tempdir()?;
    let image = images.path().join("m.dmg");
    let mountpoint = repo.workdir_path("m").expect("non-bare");
    std::fs::create_dir(&mountpoint)?;
    let hdiutil = |args: &[&str], paths: &[&std::path::Path]| {
        std::process::Command::new("hdiutil")
            .args(args)
            .args(paths)
            .status()
            .is_ok_and(|status| status.success())
    };
    let create = [
        "create", "-quiet", "-size", "2m", "-fs", "HFS+", "-volname", "m",
    ];
    if !hdiutil(&create, &[&image]) {
        return Ok(None);
    }
    let attach = ["attach", "-quiet", "-nobrowse", "-mountpoint"];
    if !hdiutil(&attach, &[&mountpoint, &image]) {
        return Ok(None);
    }
    Ok(Some(WithMOnAnotherFilesystem {
        repo,
        mountpoint: Some(mountpoint),
        _dirs: vec![Box::new(tmp), Box::new(images)],
    }))
}

#[cfg(unix)]
fn repo_in_dev_shm_with_git_elsewhere() -> anyhow::Result<Option<WithMOnAnotherFilesystem>> {
    use std::os::unix::fs::MetadataExt;
    let shm = std::path::Path::new("/dev/shm");
    let git_dirs = but_testsupport::gix_testtools::tempfile::tempdir()?;
    if !shm.is_dir() || shm.metadata()?.dev() == git_dirs.path().metadata()?.dev() {
        return Ok(None);
    }
    let worktree = but_testsupport::gix_testtools::tempfile::tempdir_in(shm)?;
    git_at_dir(worktree.path())
        .args(["init", "-q", "--separate-git-dir"])
        .arg(git_dirs.path().join("repo.git"))
        .arg(".")
        .run();
    // Without it, the Git directory doesn't know where its worktree is.
    git_at_dir(worktree.path())
        .args(["config", "core.worktree"])
        .arg(worktree.path())
        .run();
    std::fs::create_dir(worktree.path().join("m"))?;
    Ok(Some(WithMOnAnotherFilesystem {
        repo: open_repo(worktree.path())?,
        mountpoint: None,
        _dirs: vec![Box::new(worktree), Box::new(git_dirs)],
    }))
}

#[test]
#[cfg(unix)]
fn checkout_leaves_an_emptied_directory_it_cannot_remove_like_git() -> anyhow::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let (repo, _tmp) = writable_scenario("worktree-deletion-the-target-also-makes");
    let workdir = repo.workdir().expect("non-bare").to_owned();
    commit_in_worktree(&repo, &[("d/a", "a\n")])?;
    let new_commit = commit_files(&repo, "delete d/a", &[("d/a", None)])?;
    std::fs::set_permissions(&workdir, std::fs::Permissions::from_mode(0o555))?;
    if std::fs::write(workdir.join("probe"), "").is_ok() {
        // Directory permissions don't apply to root.
        std::fs::set_permissions(&workdir, std::fs::Permissions::from_mode(0o755))?;
        return Ok(());
    }

    let out = safe_checkout_from_head(new_commit, &repo, Default::default());
    std::fs::set_permissions(&workdir, std::fs::Permissions::from_mode(0o755))?;

    out?;
    assert_eq!(repo.head_id()?, new_commit);
    assert!(!workdir.join("d/a").exists());
    assert_eq!(
        std::fs::read_dir(workdir.join("d"))?.count(),
        0,
        "like Git, `d` stays when its parent doesn't allow removing it"
    );
    Ok(())
}

/// A repository where the target replaces the directory `p` with a file, and `p` is now an empty
/// directory with `mode`, or `None` if directory permissions don't apply, as for root.
#[cfg(unix)]
fn repo_with_an_empty_directory_the_target_replaces(
    mode: u32,
    more_target_files: &[(&str, Option<&str>)],
) -> anyhow::Result<
    Option<(
        gix::Repository,
        but_testsupport::gix_testtools::tempfile::TempDir,
        gix::ObjectId,
    )>,
> {
    use std::os::unix::fs::PermissionsExt;
    let (repo, tmp) = writable_scenario("worktree-deletion-the-target-also-makes");
    let workdir = repo.workdir().expect("non-bare").to_owned();
    commit_in_worktree(&repo, &[("p/x", "x\n")])?;
    let mut files = vec![("p/x", None), ("p", Some("file\n"))];
    files.extend_from_slice(more_target_files);
    let new_commit = commit_files(&repo, "replace p with a file", &files)?;
    std::fs::remove_file(workdir.join("p/x"))?;
    std::fs::set_permissions(workdir.join("p"), std::fs::Permissions::from_mode(mode))?;
    if std::fs::metadata(workdir.join("p"))?
        .permissions()
        .readonly()
        && std::fs::write(workdir.join("p/probe"), "").is_ok()
    {
        // Directory permissions don't apply to root.
        return Ok(None);
    }
    Ok(Some((repo, tmp, new_commit)))
}

#[test]
#[cfg(unix)]
fn checkout_replaces_an_empty_read_only_directory_like_git() -> anyhow::Result<()> {
    let Some((repo, _tmp, new_commit)) =
        repo_with_an_empty_directory_the_target_replaces(0o555, &[])?
    else {
        return Ok(());
    };
    let workdir = repo.workdir().expect("non-bare");

    safe_checkout_from_head(new_commit, &repo, Default::default())?;

    assert_eq!(std::fs::read_to_string(workdir.join("p"))?, "file\n");
    let names: Vec<_> = std::fs::read_dir(workdir)?
        .map(|entry| Ok(entry?.file_name().to_string_lossy().into_owned()))
        .collect::<anyhow::Result<_>>()?;
    assert!(
        !names
            .iter()
            .any(|name| name.starts_with(".gitbutler-checkout-")),
        "nothing is left of the directory: {names:?}"
    );
    Ok(())
}

#[test]
#[cfg(unix)]
fn checkout_refuses_to_replace_a_read_only_directory_with_files_in_it_like_git()
-> anyhow::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let (repo, _tmp) = writable_scenario("worktree-deletion-the-target-also-makes");
    let workdir = repo.workdir().expect("non-bare").to_owned();
    commit_in_worktree(&repo, &[("p/x", "x\n")])?;
    let new_commit = commit_files(
        &repo,
        "replace p with a file",
        &[("p/x", None), ("p", Some("file\n"))],
    )?;
    std::fs::write(repo.git_dir().join("info/exclude"), "/p/cache\n")?;
    std::fs::remove_file(workdir.join("p/x"))?;
    std::fs::write(workdir.join("p/cache"), "ignored\n")?;
    std::fs::set_permissions(workdir.join("p"), std::fs::Permissions::from_mode(0o555))?;
    if std::fs::write(workdir.join("p/probe"), "").is_ok() {
        // Directory permissions don't apply to root.
        return Ok(());
    }
    let head = repo.head_id()?.detach();

    let out = safe_checkout_from_head(new_commit, &repo, Default::default());
    std::fs::set_permissions(workdir.join("p"), std::fs::Permissions::from_mode(0o755))?;

    out.expect_err("like Git, which can't remove `p/cache` from the read-only `p`");
    assert_eq!(repo.head_id()?.detach(), head, "HEAD stays");
    assert_eq!(
        std::fs::read_to_string(workdir.join("p/cache"))?,
        "ignored\n"
    );
    Ok(())
}

#[test]
fn checkout_handles_directory_and_file_replacements() -> anyhow::Result<()> {
    if but_testsupport::gix_testtools::is_ci::cached() {
        // TODO(gix): remove this once `gitoxide` unconditional reset/checkout is available.
        // Fails on checkout on CI Linux as it can't deal with `file`.
        // Probably the `git2` OS error code handling isn't working cross-platform?
        eprintln!("SKIPPING TEST KNOWN TO FAIL ON CI ONLY");
        return Ok(());
    }
    let (repo, _tmp) = writable_scenario("merge-with-two-branches-line-offset");
    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
*   2a6d103 (HEAD -> merge) Merge branch 'A' into merge
|\  
| * 7f389ed (A) add 10 to the beginning
* | 91ef6f6 (B) add 10 to the end
|/  
* ff045ef (main) init

"#]]
        .raw()
    );
    snapbox::assert_data_eq!(
        visualize_index(&*repo.index()?),
        snapbox::str![[r#"
100644:e8823e1 file

"#]]
    );
    snapbox::assert_data_eq!(git_status(&repo)?, snapbox::str![""]);

    // Turn file into directory
    let new_commit = build_commit(
        &repo,
        |tree| {
            let empty_blob = repo.empty_blob();
            tree.upsert("file/sub/a", EntryKind::Blob, empty_blob.id)?;
            tree.upsert("file/sub2/b", EntryKind::Blob, empty_blob.id)?;
            tree.upsert("file/c", EntryKind::Blob, empty_blob.id)?;
            Ok(())
        },
        "turn file into a directory",
    )?;
    let out = safe_checkout_from_head(new_commit.id, &repo, Default::default())?;
    snapbox::assert_data_eq!(
        out.to_debug(),
        snapbox::str![[r#"
Outcome {
    head_update: "Update refs/heads/merge to Some(Object(Sha1(df178e3012ac0862407185ae7dd8d634a6cde677)))",
}

"#]]
    );

    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
* df178e3 (HEAD -> merge) turn file into a directory
*   2a6d103 Merge branch 'A' into merge
|\  
| * 7f389ed (A) add 10 to the beginning
* | 91ef6f6 (B) add 10 to the end
|/  
* ff045ef (main) init

"#]]
        .raw()
    );
    snapbox::assert_data_eq!(
        visualize_index(&*repo.index()?),
        snapbox::str![[r#"
100644:e69de29 file/c
100644:e69de29 file/sub/a
100644:e69de29 file/sub2/b

"#]]
    );
    snapbox::assert_data_eq!(git_status(&repo)?, snapbox::str![""]);

    let new_commit = build_commit(
        &repo,
        |tree| {
            let empty_blob = repo.empty_blob();
            tree.upsert("file", EntryKind::Blob, empty_blob.id)?;
            Ok(())
        },
        "turn a directory back into a file",
    )?;
    let out = safe_checkout_from_head(new_commit.id, &repo, Default::default())?;
    snapbox::assert_data_eq!(
        out.to_debug(),
        snapbox::str![[r#"
Outcome {
    head_update: "Update refs/heads/merge to Some(Object(Sha1(94cc54fa25411ad51e319a9895d031d8da97b7ab)))",
}

"#]]
    );

    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
* 94cc54f (HEAD -> merge) turn a directory back into a file
* df178e3 turn file into a directory
*   2a6d103 Merge branch 'A' into merge
|\  
| * 7f389ed (A) add 10 to the beginning
* | 91ef6f6 (B) add 10 to the end
|/  
* ff045ef (main) init

"#]]
        .raw()
    );
    snapbox::assert_data_eq!(
        visualize_index(&*repo.index()?),
        snapbox::str![[r#"
100644:e69de29 file

"#]]
    );
    snapbox::assert_data_eq!(git_status(&repo)?, snapbox::str![""]);

    Ok(())
}

#[test]
fn unrelated_additions_do_not_affect_worktree_changes() -> anyhow::Result<()> {
    let (repo, _tmp) = writable_scenario_slow("all-file-types-renamed-and-modified");
    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
* 4e26689 (HEAD -> main) init

"#]]
    );
    snapbox::assert_data_eq!(
        visualize_index(&*repo.index()?),
        snapbox::str![[r#"
100755:01e79c3 executable
100644:3aac70f file
120000:c4c364c link

"#]]
    );
    snapbox::assert_data_eq!(
        git_status(&repo)?,
        snapbox::str![[r#"
 D executable
 D file
 D link
?? executable-renamed
?? file-renamed
?? link-renamed

"#]]
    );

    let new_commit = build_commit(
        &repo,
        |tree| {
            tree.upsert("unrelated", EntryKind::Blob, repo.empty_blob().id)?;
            Ok(())
        },
        "add unrelated file",
    )?;
    let out = safe_checkout_from_head(new_commit.id, &repo, Default::default())?;
    snapbox::assert_data_eq!(
        out.to_debug(),
        snapbox::str![[r#"
Outcome {
    head_update: "Update refs/heads/main to Some(Object(Sha1(7add6cadcf636e5b3a6c15c75e82abbec97d6eef)))",
}

"#]]
    );

    snapbox::assert_data_eq!(
        visualize_commit_graph_all(&repo)?,
        snapbox::str![[r#"
* 7add6ca (HEAD -> main) add unrelated file
* 4e26689 init

"#]]
    );
    // Only the unrelated file was added, only visible in the index.
    snapbox::assert_data_eq!(
        visualize_index(&*repo.index()?),
        snapbox::str![[r#"
100755:01e79c3 executable
100644:3aac70f file
120000:c4c364c link
100644:e69de29 unrelated

"#]]
    );

    // Deleted files stay deleted — the checkout only adds `unrelated`, which
    // doesn't intersect with the worktree deletions.
    snapbox::assert_data_eq!(
        git_status(&repo)?,
        snapbox::str![[r#"
 D executable
 D file
 D link
?? executable-renamed
?? file-renamed
?? link-renamed

"#]]
    );
    Ok(())
}

#[test]
fn partial_commit_with_adjacent_lines_conflicts_on_checkout() -> anyhow::Result<()> {
    let (repo, _tmp) = writable_scenario("adjacent-line-additions");
    // Worktree has two added lines (added-a, added-b) between line1 and line2.
    let file_path = repo.workdir_path("file").unwrap();
    let worktree_content = std::fs::read_to_string(&file_path)?;
    assert_eq!(worktree_content, "line1\nadded-a\nadded-b\nline2\nline3\n");

    // Simulate a partial commit: the new tree has only one of the two added lines.
    let new_commit = build_commit(
        &repo,
        |tree| {
            let blob_id = repo.write_blob(b"line1\nadded-a\nline2\nline3\n")?;
            tree.upsert("file", EntryKind::Blob, blob_id)?;
            Ok(())
        },
        "commit only one added line",
    )?;

    // The remaining worktree change (added-b) conflicts with the committed change
    // (added-a) because both add at the same position. Without a merge-base
    // override that includes the consumed changes, the 3-way merge treats this
    // as a conflict.
    let err = safe_checkout_from_head(new_commit.id, &repo, Default::default()).unwrap_err();
    assert!(
        err.to_string()
            .contains("Uncommitted files would be overwritten"),
        "checkout must abort on partial-commit conflict: {err}"
    );

    Ok(())
}

#[test]
fn partial_commit_with_deletion_plus_insertion_conflicts_on_checkout() -> anyhow::Result<()> {
    let (repo, _tmp) = writable_scenario("adjacent-line-additions");
    // Worktree replaced old-line with new-line.
    let file_path = repo.workdir_path("file2").unwrap();
    assert_eq!(
        std::fs::read_to_string(&file_path)?,
        "line1\nnew-line\nline3\n"
    );

    // Commit only the deletion of old-line, not the insertion of new-line.
    let new_commit = build_commit(
        &repo,
        |tree| {
            let blob_id = repo.write_blob(b"line1\nline3\n")?;
            tree.upsert("file2", EntryKind::Blob, blob_id)?;
            Ok(())
        },
        "commit only the deletion",
    )?;

    // The three-way merge sees ours deleting old-line and theirs replacing it
    // with new-line — both modify the same region. Same class of bug as the
    // adjacent-line case: commit_create avoids this by skipping checkout entirely.
    let err = safe_checkout_from_head(new_commit.id, &repo, Default::default()).unwrap_err();
    assert!(
        err.to_string()
            .contains("Uncommitted files would be overwritten"),
        "checkout must abort on partial-commit conflict: {err}"
    );

    Ok(())
}

#[test]
fn consumed_changes_cancel_even_when_the_tree_does_not_change() -> anyhow::Result<()> {
    let (repo, _tmp) = writable_scenario("adjacent-line-additions");
    let file_path = repo.workdir_path("separated").unwrap();
    let file2_path = repo.workdir_path("file2").unwrap();
    assert_eq!(
        std::fs::read_to_string(&file_path)?,
        "line1\nadded-a\nunchanged\nadded-b\nline2\nline3\n"
    );

    // Amending `added-a` into a commit outside this checkout's history leaves its
    // `HEAD` where it is, so the checkout has no tree change of its own to ride on.
    let head = repo.head_commit()?.id;
    let consumed = build_commit(
        &repo,
        |tree| {
            let blob_id = repo.write_blob(b"line1\nadded-a\nunchanged\nline2\nline3\n")?;
            tree.upsert("separated", EntryKind::Blob, blob_id)?;
            Ok(())
        },
        "HEAD^{tree} plus the consumed change",
    )?
    .tree_id()?
    .detach();

    safe_checkout_from_head(
        head,
        &repo,
        checkout::Options {
            merge_base_override: Some(consumed),
            ..Default::default()
        },
    )?;

    assert_eq!(
        std::fs::read_to_string(&file_path)?,
        "line1\nunchanged\nadded-b\nline2\nline3\n",
        "the consumed line is gone - it lives in the commit now - and the one that \
         wasn't consumed stays behind"
    );
    assert_eq!(
        std::fs::read_to_string(&file2_path)?,
        "line1\nnew-line\nline3\n",
        "dirt in files the override doesn't mention is untouched"
    );
    Ok(())
}

#[test]
fn cancelling_a_consumed_addition_removes_it_and_leaves_other_dirt_alone() -> anyhow::Result<()> {
    let (repo, _tmp) = writable_scenario("adjacent-line-additions");
    let added_path = repo.workdir_path("added.txt").unwrap();
    std::fs::write(&added_path, "added\n")?;

    let head = repo.head_commit()?.id;
    let consumed = build_commit(
        &repo,
        |tree| {
            let blob_id = repo.write_blob(b"added\n")?;
            tree.upsert("added.txt", EntryKind::Blob, blob_id)?;
            Ok(())
        },
        "HEAD^{tree} plus the consumed addition",
    )?
    .tree_id()?
    .detach();

    safe_checkout_from_head(
        head,
        &repo,
        checkout::Options {
            merge_base_override: Some(consumed),
            ..Default::default()
        },
    )?;

    assert!(
        !added_path.exists(),
        "the file lives in a commit now, so it must not linger here as an untracked duplicate"
    );
    assert_eq!(
        std::fs::read_to_string(repo.workdir_path("file").unwrap())?,
        "line1\nadded-a\nadded-b\nline2\nline3\n",
        "removing the consumed addition must not let the checkout loose on unrelated dirt"
    );
    assert_eq!(
        std::fs::read_to_string(repo.workdir_path("file2").unwrap())?,
        "line1\nnew-line\nline3\n"
    );
    Ok(())
}

#[test]
fn cancelling_consumed_changes_keeps_a_concurrent_edit() -> anyhow::Result<()> {
    let (repo, _tmp) = writable_scenario("adjacent-line-additions");
    let file_path = repo.workdir_path("separated").unwrap();
    let head = repo.head_commit()?.id;
    let consumed = build_commit(
        &repo,
        |tree| {
            let blob_id = repo.write_blob(b"line1\nadded-a\nunchanged\nline2\nline3\n")?;
            tree.upsert("separated", EntryKind::Blob, blob_id)?;
            Ok(())
        },
        "HEAD^{tree} plus the consumed change",
    )?
    .tree_id()?
    .detach();

    // Someone writes to the file between computing the override and checking out.
    std::fs::write(
        &file_path,
        "line1\nadded-a\nunchanged\nadded-b\nline2\nline3\nappended\n",
    )?;

    safe_checkout_from_head(
        head,
        &repo,
        checkout::Options {
            merge_base_override: Some(consumed),
            ..Default::default()
        },
    )?;

    assert_eq!(
        std::fs::read_to_string(&file_path)?,
        "line1\nunchanged\nadded-b\nline2\nline3\nappended\n",
        "the snapshot is taken live, so the concurrent edit survives the cancellation"
    );
    Ok(())
}

/// Checkout must treat symlinks like Git: never write or delete through one, and refuse
/// where Git refuses. Each scenario is checked out by `git checkout` in one copy of the
/// fixture and by `safe_checkout_from_head` in another, and both must agree.
#[cfg(unix)]
mod symlinks {
    use but_core::worktree::safe_checkout_from_head;
    use but_testsupport::{git, git_status, invoke_bash_at_dir, open_repo};

    use super::disk;

    #[test]
    fn ignored_symlinked_dir_where_target_adds_a_file() -> anyhow::Result<()> {
        checkout_matches_git("ignored-symlinked-dir-where-target-adds-a-file")
    }

    #[test]
    fn ignored_symlink_where_target_adds_a_file() -> anyhow::Result<()> {
        checkout_matches_git("ignored-symlink-where-target-adds-a-file")
    }

    #[test]
    fn untracked_symlinked_dir_where_target_adds_a_file() -> anyhow::Result<()> {
        checkout_matches_git("untracked-symlinked-dir-where-target-adds-a-file")
    }

    #[test]
    fn tracked_dir_turned_symlink_where_target_modifies_a_file() -> anyhow::Result<()> {
        checkout_matches_git("tracked-dir-turned-symlink-where-target-modifies-a-file")
    }

    /// Git refuses as `d/x` has a local change, the deletion. GitButler carries local changes into
    /// the target instead of refusing, and here both sides deleted `d/x`, so it checks out `b`.
    /// The worktree ends up as Git leaves it, and nothing behind the symlink changes.
    #[test]
    fn tracked_dir_turned_symlink_where_target_deletes_a_file() -> anyhow::Result<()> {
        let scenario = "tracked-dir-turned-symlink-where-target-deletes-a-file";
        let (repo, _tmp) = fixture(scenario)?;
        let (git_repo, _git_tmp) = fixture(scenario)?;

        let git_succeeded = git(&git_repo)
            .args(["checkout", "-q", "b"])
            .output()?
            .status
            .success();
        assert!(!git_succeeded, "Git refuses the checkout");

        let target = repo.rev_parse_single("b")?.detach();
        safe_checkout_from_head(target, &repo, Default::default())?;
        assert_eq!(disk(&repo)?, disk(&git_repo)?, "worktrees are the same");
        assert_eq!(
            disk(&repo)?,
            [
                "d -> elsewhere",
                "elsewhere/",
                "elsewhere/x = \"elsewhere\\n\"",
                "keep = \"keep\\n\""
            ],
            "the symlink stays and nothing behind it changes"
        );
        Ok(())
    }

    #[test]
    fn tracked_file_turned_symlink_where_target_modifies_it() -> anyhow::Result<()> {
        checkout_matches_git("tracked-file-turned-symlink-where-target-modifies-it")
    }

    #[test]
    fn target_turns_a_dir_into_a_symlink() -> anyhow::Result<()> {
        checkout_matches_git("target-turns-a-dir-into-a-symlink")
    }

    #[test]
    fn target_turns_a_symlink_into_a_dir() -> anyhow::Result<()> {
        checkout_matches_git("target-turns-a-symlink-into-a-dir")
    }

    #[test]
    fn target_keeps_a_symlink_and_modifies_a_file() -> anyhow::Result<()> {
        checkout_matches_git("target-keeps-a-symlink-and-modifies-a-file")
    }

    fn checkout_matches_git(scenario: &str) -> anyhow::Result<()> {
        let (repo, _tmp) = fixture(scenario)?;
        let (git_repo, _git_tmp) = fixture(scenario)?;
        let before = disk(&repo)?;

        let git_succeeded = git(&git_repo)
            .args(["checkout", "-q", "b"])
            .output()?
            .status
            .success();
        let target = repo.rev_parse_single("b")?.detach();
        let ours = safe_checkout_from_head(target, &repo, Default::default());

        assert_eq!(
            ours.is_ok(),
            git_succeeded,
            "{scenario}: Git succeeded: {git_succeeded}, GitButler: {:?}",
            ours.map(|_| ())
        );
        assert_eq!(
            disk(&repo)?,
            disk(&git_repo)?,
            "{scenario}: worktrees differ"
        );
        if !git_succeeded {
            assert_eq!(
                disk(&repo)?,
                before,
                "{scenario}: a refused checkout changes nothing"
            );
        }
        assert_eq!(
            git_status(&repo)?,
            git_status(&git_repo)?,
            "{scenario}: statuses differ"
        );
        Ok(())
    }

    /// Run the fixture script in a new directory. Fixture copies would replace symlinks with what they point to.
    fn fixture(
        scenario: &str,
    ) -> anyhow::Result<(
        gix::Repository,
        but_testsupport::gix_testtools::tempfile::TempDir,
    )> {
        let tmp = but_testsupport::gix_testtools::tempfile::TempDir::new()?;
        let script = include_str!("../../fixtures/scenario/symlinks-in-the-way.sh");
        invoke_bash_at_dir(&format!("set -- {scenario}\n{script}"), tmp.path());
        Ok((open_repo(tmp.path())?, tmp))
    }
}

mod utils {}

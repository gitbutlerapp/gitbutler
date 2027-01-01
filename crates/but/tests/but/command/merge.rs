use snapbox::str;

use super::util::enter_edit_mode_with_conflicted_commit;
use crate::utils::{CommandExt, Sandbox};

/// Edit mode can't be landed from, so it's refused before the warning and confirmation rather than
/// after the user agreed.
#[test]
fn merge_in_edit_mode_is_refused_before_confirmation() {
    let env = enter_edit_mode_with_conflicted_commit();

    env.but("merge A")
        .assert()
        .failure()
        .stdout_eq(str![])
        .stderr_eq(str![[r#"
Error: `but merge` requires the GitButler workspace or a checked-out branch.

"#]]);
}

/// The reconcile after a land rewrites whatever HEAD points at, so in single-branch mode a detached
/// HEAD is refused before the warning and confirmation, and nothing is published.
#[test]
fn merge_in_single_branch_mode_refuses_detached_head() {
    let (env, _remote) = sandbox_from_with_bare_origin("single-branch-mode");
    env.file("A.txt", "A\n");
    env.but("commit -b A -m 'add A'").assert().success();
    env.invoke_git("checkout --detach A");
    let target = env.invoke_git("rev-parse origin/main");

    env.but("merge A")
        .assert()
        .failure()
        .stdout_eq(str![])
        .stderr_eq(str![[r#"
Error: `but merge` requires the GitButler workspace or a checked-out branch.

"#]]);

    assert_eq!(
        env.invoke_git("rev-parse origin/main"),
        target,
        "a refused land must not move the target"
    );
}

/// In single-branch mode, landing the checked-out branch leaves nothing to work on, so the
/// reconcile checks out the fast-forwarded local target, the same as `but pull` after the branch
/// was merged upstream.
#[test]
fn merge_checked_out_branch_in_single_branch_mode_checks_out_target() {
    let (env, _remote) = sandbox_from_with_bare_origin("single-branch-mode");
    env.file("A.txt", "A\n");
    env.but("commit -b A -m 'add A'").assert().success();
    let a_tip = env.invoke_git("rev-parse A");

    env.but("merge A --yes")
        .assert()
        .success()
        .stdout_eq(str![[r#"
This lands A directly onto origin/main without a pull request — skipping any code review, CI checks, or branch protections your team may rely on.

Landed A onto origin/main
Pushed to origin/main; `but undo` cannot un-push it. To revert the remote: git push --force-with-lease origin b1540e5a91f63d3be3cb887e0db29bcc6cd008b3:refs/heads/main — or, if the branch is protected against force-pushes, revert with a new commit or via your forge instead.
Checked out main.

"#]]);

    assert_eq!(
        env.invoke_git("rev-parse origin/main"),
        a_tip,
        "the remote target fast-forwards to the landed branch"
    );
    // A is gone and HEAD moved to the fast-forwarded local main.
    snapbox::assert_data_eq!(
        env.git_log(),
        str![[r#"
* 39ac5be (HEAD -> main, origin/main, origin/HEAD) add A
* b1540e5 (gitbutler/target) M
* e31e6ca add init

"#]]
    );
    // Nothing is left to work on, the same state `but pull` leaves after a merge upstream.
    env.but("status")
        .env("NO_BG_TASKS", "1")
        .assert()
        .success()
        .stderr_eq(str![])
        .stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┴ 39ac5be (common base, main, origin/main, HEAD) 2000-01-02 add A

Hint: run `but branch new` to create a new branch to work on

"#]]);
}

/// Landing the bottom of the checked-out stack keeps the checkout on the branch above it, and the
/// checked-out top segment can't be landed on its own.
#[test]
fn merge_bottom_segment_in_single_branch_mode_keeps_checkout() {
    let (env, _remote) = sandbox_from_with_bare_origin("single-branch-mode");
    env.file("A.txt", "A\n");
    env.but("commit -b A -m 'add A'").assert().success();
    env.but("branch new B --above A").assert().success();
    env.file("B.txt", "B\n");
    env.but("commit -b B -m 'add B'").assert().success();
    let a_tip = env.invoke_git("rev-parse A");
    let target = env.invoke_git("rev-parse origin/main");

    env.but("merge B --yes")
        .assert()
        .failure()
        .stderr_eq(str![[r#"
Error: Refusing to land `B`: it is stacked on top of 1 other segment(s) (A) whose commits would also be published to origin/main. Land the bottom segment `A`, or pass --whole-stack to land `B` together with everything below it.

"#]]);
    assert_eq!(
        env.invoke_git("rev-parse origin/main"),
        target,
        "landing the top segment alone would also publish A"
    );

    env.but("merge A --yes").assert().success();

    assert_eq!(
        env.invoke_git("rev-parse origin/main"),
        a_tip,
        "only the bottom segment is published"
    );
    // A is gone, HEAD stays on B, which now sits directly on the moved target.
    snapbox::assert_data_eq!(
        env.git_log(),
        str![[r#"
* 1ceb1d7 (HEAD -> B) add B
* 39ac5be (origin/main, origin/HEAD, main) add A
* b1540e5 (gitbutler/target) M
* e31e6ca add init

"#]]
    );
    // B is the only branch left, based on the landed commit.
    env.but("status")
        .env("NO_BG_TASKS", "1")
        .assert()
        .success()
        .stderr_eq(str![])
        .stdout_eq(str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┊╭┄ g0 [B] [HEAD]
┊●   wrp add B
├╯
┊
┴ 39ac5be (common base, main, origin/main) 2000-01-02 add A

Hint: run `but help` for all commands

"#]]);
}

/// Headline real-remote path: landing a branch that is ahead of `origin/main` fast-forwards the
/// remote target (no merge commit), leaves the local `main` untouched, and rebases the sibling
/// branch onto the moved target.
#[test]
fn merge_first_branch_into_origin() {
    let env = Sandbox::open_with_default_settings("repo-with-remote-and-head");

    let remote = env.projects_root().with_extension("origin.git");
    env.invoke_git(&format!("init --bare {}", git_path(&remote)));
    env.invoke_git(&format!(
        "--git-dir={} symbolic-ref HEAD refs/heads/main",
        git_path(&remote)
    ));
    env.invoke_git(&format!("remote set-url origin {}", git_path(&remote)));
    env.invoke_git("push origin main:main");
    env.invoke_git("fetch origin");
    env.but("config target main").assert().success();
    env.but("switch --workspace").assert().success();

    assert_eq!(
        env.invoke_git("rev-parse --abbrev-ref HEAD"),
        "gitbutler/workspace"
    );

    env.but("branch new first-branch").assert().success();
    env.file("file1.txt", "content1");
    env.but("commit -b first-branch -m 'first commit on branch A'")
        .assert()
        .success();
    let first_branch_tip = env.invoke_git("rev-parse first-branch");

    env.but("branch new second-branch").assert().success();
    env.file("file2.txt", "content2");
    env.but("commit -b second-branch -m 'second commit on branch B'")
        .assert()
        .success();

    let output = env
        .but("merge first-branch --yes")
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let stdout = String::from_utf8_lossy(&output);
    assert!(
        stdout.contains("Landed first-branch onto origin/main"),
        "land should report it landed the branch onto the target; got:\n{stdout}"
    );
    assert!(
        !stdout.contains("Run `but undo`"),
        "land must not promise a clean `but undo` on the real-remote push path; got:\n{stdout}"
    );

    // Reconciliation safely fast-forwards local main to the published target.
    assert_eq!(
        first_branch_tip,
        env.invoke_git("rev-parse main"),
        "reconciliation advances the local target when it has no divergent history"
    );
    assert_eq!(
        env.invoke_git("rev-parse origin/main"),
        first_branch_tip,
        "origin/main should fast-forward to the branch tip"
    );
    let parents = env.invoke_git("rev-list --parents -n 1 origin/main");
    let parent_count = parents.split_whitespace().count() - 1;
    assert_eq!(
        parent_count, 1,
        "fast-forward must not create a merge commit"
    );

    // The remaining sibling rebased onto the new target and the landed branch was removed.
    let status = status_json(&env);
    assert_eq!(
        status["stacks"].as_array().unwrap().len(),
        1,
        "only second-branch should remain after landing first-branch"
    );
    assert_eq!(
        env.invoke_git("merge-base origin/main second-branch"),
        env.invoke_git("rev-parse origin/main"),
        "second-branch should be rebased on top of the moved target"
    );

    // The reconcile is recorded as the merge it is part of, not as a `but pull`.
    env.but("undo").assert().success().stdout_eq(str![[r#"
Undid [..] ([..]): Merged branch

"#]]);
}

/// A merge records its snapshot before it updates the workspace, so undo must not take the files
/// that update brings in for newer ones to keep.
#[test]
fn undoing_a_merge_takes_out_what_others_landed_before_it() {
    let (env, remote) = sandbox_from_with_bare_origin("single-branch-mode");
    env.file("first.txt", "first\n");
    env.but("commit -b my-branch -m 'first commit'")
        .assert()
        .success();
    env.invoke_bash(format!(
        r#"blob=$(echo theirs | git hash-object -w --stdin)
        tree=$( (git ls-tree origin/main; printf '100644 blob %s\ttheirs.txt\n' "$blob") | git mktree)
        git push -q {} "$(git commit-tree "$tree" -p origin/main -m theirs)":refs/heads/main"#,
        remote.display()
    ));

    env.but("merge my-branch --yes").assert().success();
    let theirs = env.projects_root().join("theirs.txt");
    assert!(theirs.exists());
    env.but("undo").assert().success();
    assert!(!theirs.exists());
    assert_eq!(env.invoke_git("status --short"), "");
}

/// Landing the bottom branch in single-branch mode must free its metadata so the surviving
/// branch can be renamed to the landed branch's name.
#[test]
fn merge_allows_reusing_branch_name() {
    let (env, _remote) = sandbox_from_with_bare_origin("single-branch-mode");

    env.but("branch new my-branch").assert().success();
    env.file("first.txt", "first\n");
    env.but("commit -b my-branch -m 'first commit'")
        .assert()
        .success();
    let landed_tip = env.invoke_git("rev-parse my-branch");
    env.but("branch new next-branch --above my-branch")
        .assert()
        .success();

    env.but("merge my-branch --yes").assert().success();
    assert_eq!(
        env.invoke_git("rev-parse origin/main"),
        landed_tip,
        "the original branch must land before its name is reused"
    );
    // A rename must not be blocked by metadata for a ref that no longer exists.
    snapbox::assert_data_eq!(
        env.invoke_git("for-each-ref --format='%(refname)' refs/heads/my-branch"),
        str![]
    );

    env.but("reword next-branch -m my-branch")
        .assert()
        .success()
        .stderr_eq(str![])
        .stdout_eq(str![[r#"
Renamed branch 'next-branch' to 'my-branch'

"#]]);
    env.file("second.txt", "second\n");
    env.but("commit -b my-branch -m 'second commit'")
        .assert()
        .success()
        .stderr_eq(str![]);

    // Only the new commit belongs to the renamed branch; the first one is on the target.
    snapbox::assert_data_eq!(
        env.invoke_git("log --format=%s origin/main..my-branch"),
        str![[r#"second commit"#]]
    );
}

/// Self-remote (`gb-local`) path: landing a branch that is ahead of the local target fast-forwards
/// both `refs/heads/main` and the `gb-local/main` tracking ref, advances `behind` to 0, and removes
/// the integrated branch.
#[test]
fn merge_fast_forwards_self_remote() {
    let env = Sandbox::open_with_default_settings("merge-gb-local-two-branches");

    env.but("config target main").assert().success();
    env.but("switch --workspace").assert().success();
    env.but("branch new first-branch").assert().success();
    env.file("file1.txt", "content1");
    env.but("commit -b first-branch -m 'first commit on branch A'")
        .assert()
        .success();
    let first_branch_tip = env.invoke_git("rev-parse first-branch");

    let main_before = env.invoke_git("rev-parse main");
    assert_eq!(main_before, env.invoke_git("rev-parse gb-local/main"));

    let output = env
        .but("merge first-branch --yes")
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let stdout = String::from_utf8_lossy(&output);
    // The self-remote move touches BOTH refs, so the recovery hint must name both — and must not
    // fall back to the misleading bare "Run `but undo`" (which can't reset the local target).
    assert!(
        stdout.contains("git update-ref refs/heads/main"),
        "self-remote recovery hint must restore refs/heads/main; got:\n{stdout}"
    );
    assert!(
        stdout.contains("git update-ref refs/remotes/gb-local/main"),
        "self-remote recovery hint must also restore the gb-local tracking ref; got:\n{stdout}"
    );
    assert!(
        !stdout.contains("Run `but undo`"),
        "land must not promise a clean `but undo` for the target move; got:\n{stdout}"
    );

    let main_after = env.invoke_git("rev-parse main");
    assert_eq!(
        main_after, first_branch_tip,
        "local main should fast-forward to the branch tip"
    );
    assert_eq!(
        main_after,
        env.invoke_git("rev-parse gb-local/main"),
        "gb-local/main should advance in lockstep with the local target"
    );
    let parents = env.invoke_git("rev-list --parents -n 1 main");
    assert_eq!(
        parents.split_whitespace().count() - 1,
        1,
        "fast-forward must not create a merge commit"
    );

    let status = status_json(&env);
    assert_eq!(
        status["stacks"].as_array().unwrap().len(),
        0,
        "the landed branch should be removed from the workspace"
    );
    assert_eq!(
        status["upstreamState"]["behind"].as_u64(),
        Some(0),
        "the stored base should be advanced to the updated target"
    );
}

/// On a self-remote the target is the local `main` itself, so landing has to move it. When `main`
/// is checked out in a worktree, moving the ref would leave that worktree's index and files behind,
/// so the land is refused before anything moves.
#[test]
fn merge_refuses_self_remote_target_checked_out_in_worktree() {
    let env = Sandbox::open_with_default_settings("merge-gb-local-two-branches");
    env.but("config target main").assert().success();
    env.but("switch --workspace").assert().success();
    env.but("branch new first-branch").assert().success();
    env.file("file1.txt", "content1");
    env.but("commit -b first-branch -m 'first'")
        .assert()
        .success();
    let worktree = env.app_data_dir().join("main-worktree");
    env.invoke_git(&format!("worktree add -q {} main", git_path(&worktree)));
    let main_before = env.invoke_git("rev-parse main");

    env.but("merge first-branch --yes")
        .assert()
        .failure()
        .stderr_eq(str![[r#"
Error: Cannot land onto `main`: it is checked out in [..]main-worktree. Check out another branch there first.

"#]]);

    assert_eq!(
        env.invoke_git("rev-parse main"),
        main_before,
        "the checked-out target must not move"
    );
    assert_eq!(
        env.invoke_git("rev-parse gb-local/main"),
        main_before,
        "the target and its tracking ref move together or not at all"
    );
}

/// `--no-ff` forces a merge commit even when a fast-forward is possible, and with signing enabled
/// the merge commit is signed and carries a GitButler change-id header. This is the regression
/// guard for the silent-unsigned-commit and missing-change-id bugs.
#[test]
fn merge_no_ff_creates_signed_merge_commit() {
    let env = Sandbox::open_with_default_settings("merge-gb-local-two-branches");

    env.but("config target main").assert().success();
    env.but("switch --workspace").assert().success();

    // Configure SSH commit signing, keeping the key outside the worktree so it can't pollute status.
    let key_path = env
        .projects_root()
        .parent()
        .expect("sandbox root")
        .join("land-signing.key");
    // ssh-keygen refuses to overwrite a key non-interactively, so clear any stale key from a
    // previous run of this test in a reused scenario directory.
    let _ = std::fs::remove_file(&key_path);
    let _ = std::fs::remove_file(key_path.with_file_name("land-signing.key.pub"));
    let keygen = std::process::Command::new("ssh-keygen")
        .args(["-t", "ed25519", "-N", "", "-C", "land-test", "-f"])
        .arg(&key_path)
        .status();
    match keygen {
        Ok(status) => assert!(status.success(), "ssh-keygen should produce a signing key"),
        // Skip rather than fail where OpenSSH isn't installed (e.g. minimal CI containers).
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            eprintln!("skipping: ssh-keygen not available");
            return;
        }
        Err(err) => panic!("failed to run ssh-keygen: {err}"),
    }
    env.invoke_git("config gpg.format ssh");
    env.invoke_git(&format!("config user.signingKey {}", git_path(&key_path)));
    env.invoke_git("config gitbutler.signCommits true");

    env.but("branch new first-branch").assert().success();
    env.file("file1.txt", "content1");
    env.but("commit -b first-branch -m 'first commit on branch A'")
        .assert()
        .success();

    let target_before = env.invoke_git("rev-parse main");
    let feature_tip = env.invoke_git("rev-parse first-branch");

    env.but("merge first-branch --no-ff --yes")
        .assert()
        .success();

    // A 2-parent merge commit landed on the target (not a fast-forward), with parent order
    // [target, feature] so `git log --first-parent` stays on the target's history.
    let parents = env.invoke_git("rev-list --parents -n 1 main");
    let parent_oids: Vec<&str> = parents.split_whitespace().collect();
    assert_eq!(
        parent_oids.len() - 1,
        2,
        "--no-ff should create a 2-parent merge commit"
    );
    assert_eq!(
        parent_oids[1], target_before,
        "first parent must be the target"
    );
    assert_eq!(
        parent_oids[2], feature_tip,
        "second parent must be the landed branch"
    );

    let raw_commit = env.invoke_git("cat-file commit main");
    assert!(
        raw_commit.contains("Merge branch 'first-branch'"),
        "merge commit should carry the land message; got:\n{raw_commit}"
    );
    assert!(
        raw_commit.contains("BEGIN SSH SIGNATURE"),
        "the landed merge commit must be signed; got:\n{raw_commit}"
    );
    assert!(
        raw_commit.contains("change-id"),
        "the landed merge commit must carry a change-id header; got:\n{raw_commit}"
    );
}

/// An unreachable remote that is not the target's must not block landing: `but merge` fetches only
/// the target's fetch remote, so a dead unrelated remote (old fork, deleted mirror) is ignored.
#[test]
fn merge_ignores_unreachable_unrelated_remote() {
    let env = Sandbox::open_with_default_settings("merge-gb-local-two-branches");
    env.but("config target main").assert().success();
    env.but("switch --workspace").assert().success();
    env.invoke_git("remote add broken /nonexistent/path/broken.git");

    env.but("branch new first-branch").assert().success();
    env.file("file1.txt", "content1");
    env.but("commit -b first-branch -m 'first commit on branch A'")
        .assert()
        .success();
    let branch_tip = env.invoke_git("rev-parse first-branch");

    env.but("merge first-branch --yes").assert().success();

    assert_eq!(
        env.invoke_git("rev-parse gb-local/main"),
        branch_tip,
        "the land must succeed and advance the target despite the unreachable unrelated remote"
    );
}

/// Landing a non-bottom segment of a stack would silently publish the lower segments' commits, so
/// it must be refused before anything is mutated, naming the lower segment.
#[test]
fn merge_refuses_non_bottom_stack_segment() {
    let env = Sandbox::open_with_default_settings("merge-gb-local-two-branches");
    env.but("config target main").assert().success();
    env.but("switch --workspace").assert().success();

    // Build a 2-segment stack: bottom-seg, then top-seg stacked on top of it.
    env.but("branch new bottom-seg").assert().success();
    env.file("bottom.txt", "bottom");
    env.but("commit -b bottom-seg -m 'bottom commit'")
        .assert()
        .success();
    env.but("branch new top-seg --above bottom-seg")
        .assert()
        .success();
    env.file("top.txt", "top");
    env.but("commit -b top-seg -m 'top commit'")
        .assert()
        .success();

    let target_before = env.invoke_git("rev-parse gb-local/main");

    env.but("merge top-seg --yes")
        .assert()
        .failure()
        .stderr_eq(str![[r#"
Error: Refusing to land `top-seg`: it is stacked on top of 1 other segment(s) (bottom-seg) whose commits would also be published to gb-local/main. Land the bottom segment `bottom-seg`, or pass --whole-stack to land `top-seg` together with everything below it.

"#]]);
    assert_eq!(
        target_before,
        env.invoke_git("rev-parse gb-local/main"),
        "a refused land must not move the target"
    );
}

#[test]
fn merge_empty_top_still_requires_consent_for_the_bottom_at_the_same_tip() {
    let env = Sandbox::open_with_default_settings("merge-gb-local-two-branches");
    env.but("config target main").assert().success();
    env.but("switch --workspace").assert().success();
    env.but("branch new bottom-seg").assert().success();
    env.file("bottom.txt", "bottom");
    env.but("commit -b bottom-seg -m bottom").assert().success();
    env.but("branch new top-seg --above bottom-seg")
        .assert()
        .success();
    let tip = env.invoke_git("rev-parse bottom-seg");
    assert_eq!(tip, env.invoke_git("rev-parse top-seg"));
    let before = env.invoke_git("rev-parse gb-local/main");
    let refused = env.but("merge top-seg --yes").assert().failure();
    let stderr = String::from_utf8_lossy(&refused.get_output().stderr);
    assert!(stderr.contains("bottom-seg"), "{stderr}");
    assert_eq!(before, env.invoke_git("rev-parse gb-local/main"));
    let landed = env
        .but("merge top-seg --whole-stack --yes")
        .assert()
        .success();
    let stdout = String::from_utf8_lossy(&landed.get_output().stdout);
    assert!(stdout.contains("bottom-seg"), "{stdout}");
    assert_eq!(tip, env.invoke_git("rev-parse gb-local/main"));
}

#[test]
fn merge_refuses_unnamed_ancestors_in_a_detached_worktree() {
    let env = Sandbox::open_with_default_settings("merge-gb-local-two-branches");
    env.but("config target main").assert().success();
    env.but("switch --workspace").assert().success();
    // Discover the worktrees after initialization so they are not archived.
    let wt = env.app_data_dir().join("worktrees");
    let top = git_path(&wt.join("wt-top"));
    let detached = git_path(&wt.join("wt-mid"));
    env.invoke_git(&format!("worktree add -q -b top '{top}' main"));
    env.invoke_git(&format!("-C '{top}' commit --allow-empty -m MID1"));
    env.invoke_git(&format!("-C '{top}' commit --allow-empty -m MID2"));
    env.invoke_git("branch mid top");
    env.invoke_git(&format!("-C '{top}' commit --allow-empty -m TOP1"));
    env.invoke_git(&format!("worktree add -q --detach '{detached}' mid~1"));
    let output = env.but("merge top mid --yes").assert().failure();
    let stderr = String::from_utf8_lossy(&output.get_output().stderr);
    assert!(
        stderr.contains("1 commit(s) on unnamed segment(s)"),
        "{stderr}"
    );
}

/// `--whole-stack` is the explicit opt-in: naming the top segment lands the entire stack, and the
/// pre-flight warning names the lower segments being published so `--yes` runs stay honest.
#[test]
fn merge_whole_stack_lands_top_segment() {
    let env = Sandbox::open_with_default_settings("merge-gb-local-two-branches");
    env.but("config target main").assert().success();
    env.but("switch --workspace").assert().success();

    env.but("branch new bottom-seg").assert().success();
    env.file("bottom.txt", "bottom");
    env.but("commit -b bottom-seg -m 'bottom commit'")
        .assert()
        .success();
    env.but("branch new top-seg --above bottom-seg")
        .assert()
        .success();
    env.file("top.txt", "top");
    env.but("commit -b top-seg -m 'top commit'")
        .assert()
        .success();
    let top_tip = env.invoke_git("rev-parse top-seg");

    // The confirmation must recover the tracking ref before scanning ancestry.
    env.invoke_git("update-ref -d refs/remotes/gb-local/main");

    let output = env
        .but("merge top-seg --whole-stack --yes")
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let stdout = String::from_utf8_lossy(&output);
    assert!(
        stdout.contains("bottom-seg"),
        "the warning must name the lower segment being published along; got:\n{stdout}"
    );
    assert!(
        stdout.contains("Landed top-seg onto gb-local/main"),
        "the land should report success; got:\n{stdout}"
    );

    assert_eq!(
        env.invoke_git("rev-parse gb-local/main"),
        top_tip,
        "the target should advance to the top segment's tip, publishing the whole stack"
    );
    assert_eq!(
        env.invoke_git("rev-parse main"),
        top_tip,
        "the self-remote land should move the local target too"
    );
    assert_eq!(
        status_json(&env)["stacks"].as_array().unwrap().len(),
        0,
        "both landed segments should be removed from the workspace"
    );
}

/// Naming every segment of a stack lands it without `--whole-stack`, in either order: the lower
/// segments are requested by name, so nothing lands that wasn't asked for. Named top first, the
/// bottom segment arrives with the top and is reported as landed, not as already on the target.
#[test]
fn merge_lands_stack_segments_named_together() {
    for (order, expected_headline) in [
        (
            "bottom-seg top-seg",
            "Landed bottom-seg, top-seg onto gb-local/main",
        ),
        (
            "top-seg bottom-seg",
            "Landed top-seg, bottom-seg onto gb-local/main",
        ),
    ] {
        let env = Sandbox::open_with_default_settings("merge-gb-local-two-branches");
        env.but("config target main").assert().success();
        env.but("switch --workspace").assert().success();

        env.but("branch new bottom-seg").assert().success();
        env.file("bottom.txt", "bottom");
        env.but("commit -b bottom-seg -m 'bottom commit'")
            .assert()
            .success();
        env.but("branch new top-seg --above bottom-seg")
            .assert()
            .success();
        env.file("top.txt", "top");
        env.but("commit -b top-seg -m 'top commit'")
            .assert()
            .success();
        let top_tip = env.invoke_git("rev-parse top-seg");

        let output = env
            .but(format!("merge {order} --yes"))
            .assert()
            .success()
            .get_output()
            .stdout
            .clone();
        let stdout = String::from_utf8_lossy(&output);
        assert!(
            stdout.contains(expected_headline),
            "`but merge {order}` should report both segments as landed; got:\n{stdout}"
        );
        assert!(
            !stdout.contains("already on"),
            "a segment landed by this command isn't already on the target; got:\n{stdout}"
        );
        assert_eq!(
            env.invoke_git("rev-parse gb-local/main"),
            top_tip,
            "`but merge {order}` should fast-forward the target to the top of the stack"
        );
    }
}

/// `--whole-stack` with every segment named still lands the stack: a lower segment counts as the
/// top when everything above it is requested too.
#[test]
fn merge_whole_stack_accepts_segments_named_together() {
    let env = Sandbox::open_with_default_settings("merge-gb-local-two-branches");
    env.but("config target main").assert().success();
    env.but("switch --workspace").assert().success();

    env.but("branch new bottom-seg").assert().success();
    env.file("bottom.txt", "bottom");
    env.but("commit -b bottom-seg -m 'bottom commit'")
        .assert()
        .success();
    env.but("branch new top-seg --above bottom-seg")
        .assert()
        .success();
    env.file("top.txt", "top");
    env.but("commit -b top-seg -m 'top commit'")
        .assert()
        .success();
    let top_tip = env.invoke_git("rev-parse top-seg");

    env.but("merge bottom-seg top-seg --whole-stack --yes")
        .assert()
        .success();
    assert_eq!(env.invoke_git("rev-parse gb-local/main"), top_tip);
}

/// Add a linked worktree with a new branch `agent` started from `start`, and commit `fix` there.
fn worktree_with_fix(env: &Sandbox, start: &str) -> String {
    let agent = env.app_data_dir().join("agent").display().to_string();
    env.invoke_git(&format!("worktree add -q -b agent {agent} {start}"));
    env.invoke_git(&format!("-C {agent} commit -q --allow-empty -m fix"));
    agent
}

/// A linked worktree started from a branch is a lane of its own, but landing its branch publishes
/// the commits it started from too, as in a stack.
#[test]
fn merge_from_worktree_covers_the_branch_it_was_started_from() {
    let (env, remote) = sandbox_with_bare_origin();
    let remote_log = format!("--git-dir={} log --format=%s main", remote.display());
    let remote_before = env.invoke_git(&remote_log);
    env.file("login.txt", "half done");
    env.but("commit -b login -m unfinished").assert().success();
    worktree_with_fix(&env, "login");

    env.but("merge agent --yes")
        .assert()
        .failure()
        .stderr_eq(str![[r#"
Error: Refusing to land `agent`: it is stacked on top of 1 other segment(s) (login) whose commits would also be published to origin/main. Land the bottom segment `login`, or pass --whole-stack to land `agent` together with everything below it.

"#]]);

    // Landing `login` would now publish more than `agent` has.
    env.file("login.txt", "more");
    env.but("commit -b login -m newer").assert().success();
    env.but("merge agent --yes")
        .assert()
        .failure()
        .stderr_eq(str![[r#"
Error: Refusing to land `agent`: 1 commit(s) it shares with login would also be published to origin/main. Pass --whole-stack to land `agent` together with everything below it.

"#]]);
    assert_eq!(env.invoke_git(&remote_log), remote_before);

    env.but("merge agent --whole-stack --yes")
        .assert()
        .success()
        .stdout_eq(str![[r#"
This lands agent — together with 1 commit(s) it shares with login — directly onto origin/main [..]
...
Landed agent onto origin/main
...
"#]]);
    assert_eq!(
        env.invoke_git(&remote_log),
        format!("fix\nunfinished\n{remote_before}")
    );
}

/// The commits a worktree's branch shares with the branch it was started from land without
/// `--whole-stack` when that branch is requested too, even once it has newer commits.
#[test]
fn merge_from_worktree_with_the_branch_it_was_started_from_requested() {
    let (env, remote) = sandbox_with_bare_origin();
    let remote_log = format!("--git-dir={} log --format=%s main", git_path(&remote));
    let remote_before = env.invoke_git(&remote_log);
    env.file("login.txt", "half done");
    env.but("commit -b login -m unfinished").assert().success();
    let agent = git_path(&env.app_data_dir().join("agent"));
    env.invoke_git(&format!("worktree add -q -b agent {agent} login"));
    env.invoke_git(&format!("-C {agent} commit -q --allow-empty -m fix"));
    env.file("login.txt", "more");
    env.but("commit -b login -m newer").assert().success();

    env.but("merge agent login --yes").assert().success();
    let landed = env.invoke_git(&remote_log);
    for subject in ["fix", "newer", "unfinished"] {
        assert!(
            landed.lines().any(|line| line == subject),
            "`{subject}` should have landed; got:\n{landed}"
        );
    }
    assert!(landed.ends_with(&remote_before));
}

/// An empty worktree branch started at the tip of another lane's unfinished branch publishes that
/// branch's commits, though the two point at the same commit.
#[test]
fn merge_from_empty_worktree_covers_the_branch_at_its_tip() {
    let (env, remote) = sandbox_with_bare_origin();
    let remote_log = format!("--git-dir={} log --format=%s main", git_path(&remote));
    let remote_before = env.invoke_git(&remote_log);
    env.file("login.txt", "half done");
    env.but("commit -b login -m unfinished").assert().success();
    let agent = git_path(&env.app_data_dir().join("agent"));
    env.invoke_git(&format!("worktree add -q -b agent {agent} login"));

    env.but("merge agent --yes")
        .assert()
        .failure()
        .stderr_eq(str![[r#"
Error: Refusing to land `agent`: it is stacked on top of 1 other segment(s) (login) whose commits would also be published to origin/main. Land the bottom segmen[..]
...
"#]]);
    assert_eq!(env.invoke_git(&remote_log), remote_before);
}

/// Commits that the target has already aren't part of the land, so they need no `--whole-stack`.
#[test]
fn merge_from_worktree_ignores_a_lower_branch_that_landed_upstream() {
    let (env, _remote) = sandbox_with_bare_origin();
    env.file("login.txt", "done");
    env.but("commit -b login -m login").assert().success();
    worktree_with_fix(&env, "login");
    env.invoke_git("push -q origin login:main");

    env.but("merge agent --yes").assert().success();
}

/// A branch started from a worktree's branch takes over its commits in the lanes, but they are
/// still what landing the worktree's branch is about.
#[test]
fn merge_from_worktree_ignores_a_branch_started_from_it() {
    let (env, remote) = sandbox_with_bare_origin();
    let remote_log = format!("--git-dir={} log --format=%s main", remote.display());
    let remote_before = env.invoke_git(&remote_log);
    worktree_with_fix(&env, "origin/main");
    env.invoke_git("switch -q -c next agent");
    env.file("next.txt", "half done");
    env.but("commit -m unfinished").assert().success();

    env.but("merge agent --yes").assert().success();
    assert_eq!(env.invoke_git(&remote_log), format!("fix\n{remote_before}"));
}

/// `git worktree add` starts at the workspace commit, which merges every applied branch. Landing
/// such a branch is refused whatever the flags, and the command in the refusal makes it landable.
#[test]
fn merge_refuses_worktree_on_the_workspace_commit() {
    let (env, remote) = sandbox_with_bare_origin();
    let remote_log = format!("--git-dir={} log --format=%s main", remote.display());
    let remote_before = env.invoke_git(&remote_log);
    for branch in ["login", "export"] {
        env.file(format!("{branch}.txt"), "half done");
        env.but(format!("commit -b {branch} -m unfinished"))
            .assert()
            .success();
    }
    let agent = worktree_with_fix(&env, "HEAD");

    for flags in ["--yes", "--whole-stack --yes"] {
        env.but(format!("merge agent {flags}"))
            .assert()
            .failure()
            .stderr_eq(str![[r#"
Error: Refusing to land `agent`: it is built on GitButler's workspace commit, which would also be published to origin/main with every branch applied in it. To land only the commits on top of it, first run `git rebase --onto origin/main [..]` where `agent` is checked out.

"#]]);
        assert_eq!(env.invoke_git(&remote_log), remote_before);
    }

    env.invoke_git(&format!(
        "-C {agent} rebase -q --onto origin/main gitbutler/workspace"
    ));
    env.but("merge agent --yes").assert().success();
    assert_eq!(env.invoke_git(&remote_log), format!("fix\n{remote_before}"));
}

/// The branches the workspace commit merges are no stack below a branch switched to on top of it,
/// so landing them first is no way out.
#[test]
fn merge_refuses_branch_switched_to_on_the_workspace_commit() {
    let (env, _remote) = sandbox_with_bare_origin();
    for branch in ["login", "export"] {
        env.file(format!("{branch}.txt"), "half done");
        env.but(format!("commit -b {branch} -m unfinished"))
            .assert()
            .success();
    }
    env.invoke_git("switch -q -c agent");
    env.file("fix.txt", "fixed");
    env.but("commit -m fix").assert().success();

    env.but("merge agent --yes")
        .assert()
        .failure()
        .stderr_eq(str![[r#"
Error: Refusing to land `agent`: it is built on GitButler's workspace commit, which would also be published to origin/main with every branch applied in it. To land only the commits on top of it, first run `git rebase --onto origin/main [..]` where `agent` is checked out.

"#]]);
}

/// The conflicted-commit guard must cover every segment a whole-stack land would publish: a
/// conflicted commit in a LOWER segment refuses `--whole-stack` on a clean top segment.
#[test]
fn merge_whole_stack_refuses_conflicted_lower_segment() {
    let env = super::util::sandbox_with_conflicted_commit();

    // Stack a clean segment on top of branch A, which carries the conflicted commit.
    env.but("branch new top-seg --above A").assert().success();
    env.file("top.txt", "top");
    env.but("commit -b top-seg -m 'clean top commit'")
        .assert()
        .success();

    env.but("merge top-seg --whole-stack --yes")
        .assert()
        .failure()
        .stderr_eq(str![[r#"
Error: Cannot land `top-seg`: it would publish 1 conflicted commit ([..]). Resolve them first with `but resolve <commit>`.

"#]]);
}

/// `--whole-stack` always means "the entire stack lands": naming anything but the top segment is
/// refused, pointing at the actual top, so a partial land can't strand the segments above.
#[test]
fn merge_whole_stack_refuses_non_top_segment() {
    let env = Sandbox::open_with_default_settings("merge-gb-local-two-branches");
    env.but("config target main").assert().success();
    env.but("switch --workspace").assert().success();

    env.but("branch new bottom-seg").assert().success();
    env.file("bottom.txt", "bottom");
    env.but("commit -b bottom-seg -m 'bottom commit'")
        .assert()
        .success();
    env.but("branch new top-seg --above bottom-seg")
        .assert()
        .success();
    env.file("top.txt", "top");
    env.but("commit -b top-seg -m 'top commit'")
        .assert()
        .success();

    let target_before = env.invoke_git("rev-parse gb-local/main");

    env.but("merge bottom-seg --whole-stack --yes")
        .assert()
        .failure()
        .stderr_eq(str![[r#"
Error: Refusing to land `bottom-seg` with --whole-stack: it is not the top of its stack. --whole-stack lands the entire stack; name its top segment `top-seg` instead.

"#]]);
    assert_eq!(
        target_before,
        env.invoke_git("rev-parse gb-local/main"),
        "a refused land must not move the target"
    );
}

/// Rename tracking must be ON so a rename on the branch and a conflicting rename on the target
/// produce a conflict bail, NOT a silent mismerge that publishes a subtly-wrong tree. Uses a
/// rename/rename scenario: conflicts with rename tracking on (the shipped fix), but would merge
/// cleanly — silently — with it off, so this test fails if the fix is ever reverted.
#[test]
fn merge_rename_no_silent_mismerge() {
    let env = Sandbox::open_with_default_settings("merge-gb-local-two-branches");
    env.but("config target main").assert().success();
    env.but("switch --workspace").assert().success();

    // Seed a shared base file on the target via a clean fast-forward land.
    let base = "l1\nl2\nl3\nl4\nl5\nl6\nl7\nl8\n";
    env.but("branch new seed").assert().success();
    env.file("foo.txt", base);
    env.but("commit -b seed -m 'add foo'").assert().success();
    env.but("merge seed --yes").assert().success();

    // Branch renames foo.txt -> bar.txt (keeping it similar so the rename is detectable) and edits line 5.
    env.but("branch new rename-branch").assert().success();
    std::fs::remove_file(env.projects_root().join("foo.txt")).unwrap();
    env.file("bar.txt", "l1\nl2\nl3\nl4\nBRANCH\nl6\nl7\nl8\n");
    env.but("commit -b rename-branch -m 'rename foo to bar'")
        .assert()
        .success();

    // Out-of-band: advance the gb-local target to a commit that renames foo.txt -> baz.txt and edits
    // line 5 differently — a conflicting rename — WITHOUT going through the workspace reconcile.
    let target_tip = env.invoke_git("rev-parse gb-local/main");
    let wt = env
        .projects_root()
        .parent()
        .expect("sandbox root")
        .join("land-divergence-wt");
    let _ = std::fs::remove_dir_all(&wt);
    env.invoke_git(&format!(
        "worktree add --detach {} {}",
        git_path(&wt),
        target_tip
    ));
    std::fs::remove_file(wt.join("foo.txt")).unwrap();
    std::fs::write(wt.join("baz.txt"), "l1\nl2\nl3\nl4\nTARGET\nl6\nl7\nl8\n").unwrap();
    env.invoke_git(&format!("-C {} add -A", git_path(&wt)));
    env.invoke_git(&format!(
        "-C {} commit -m 'target renames foo to baz'",
        git_path(&wt)
    ));
    let diverged = env.invoke_git(&format!("-C {} rev-parse HEAD", git_path(&wt)));
    env.invoke_git(&format!("worktree remove --force {}", git_path(&wt)));
    env.invoke_git(&format!("update-ref refs/heads/main {diverged}"));
    env.invoke_git(&format!("update-ref refs/remotes/gb-local/main {diverged}"));

    // The conflicting rename must be detected and the land must bail before mutating the target.
    env.but("merge rename-branch --yes")
        .assert()
        .failure()
        .stderr_eq(str![[r#"
Error: Cannot merge rename-branch: merging into gb-local/main resulted in conflicts.[..] Rebase rename-branch onto the target and resolve, then re-run `but merge rename-branch`.

"#]]);
    assert_eq!(
        diverged,
        env.invoke_git("rev-parse gb-local/main"),
        "a conflicting land must not move the target"
    );
}

/// `--ff-only` fast-forwards like the default when it can, but refuses a branch that has diverged
/// from the target instead of creating a merge commit, leaving the target untouched.
#[test]
fn merge_ff_only_refuses_diverged_branch() {
    let env = Sandbox::open_with_default_settings("merge-gb-local-two-branches");
    env.but("switch --workspace").assert().success();

    env.but("branch new seed").assert().success();
    env.file("seed.txt", "seed\n");
    env.but("commit -b seed -m 'add seed'").assert().success();
    let seed_tip = env.invoke_git("rev-parse seed");
    env.but("merge seed --ff-only --yes").assert().success();
    assert_eq!(
        env.invoke_git("rev-parse main"),
        seed_tip,
        "a fast-forwardable branch still lands with --ff-only"
    );

    env.but("branch new feature").assert().success();
    env.file("feature.txt", "feature\n");
    env.but("commit -b feature -m 'add feature'")
        .assert()
        .success();

    // Out-of-band: advance the gb-local target with an unrelated commit so `feature` diverges.
    let target_tip = env.invoke_git("rev-parse gb-local/main");
    let wt = env
        .projects_root()
        .parent()
        .expect("sandbox root")
        .join("land-ff-only-wt");
    let _ = std::fs::remove_dir_all(&wt);
    env.invoke_git(&format!(
        "worktree add --detach {} {}",
        git_path(&wt),
        target_tip
    ));
    std::fs::write(wt.join("other.txt"), "other\n").unwrap();
    env.invoke_git(&format!("-C {} add -A", git_path(&wt)));
    env.invoke_git(&format!("-C {} commit -m 'target moves on'", git_path(&wt)));
    let diverged = env.invoke_git(&format!("-C {} rev-parse HEAD", git_path(&wt)));
    env.invoke_git(&format!("worktree remove --force {}", git_path(&wt)));
    env.invoke_git(&format!("update-ref refs/heads/main {diverged}"));
    env.invoke_git(&format!("update-ref refs/remotes/gb-local/main {diverged}"));

    env.but("merge feature --ff-only --yes")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: Cannot fast-forward gb-local/main to feature: the branch has diverged from the target. Rebase feature onto the target (`but pull`), or re-run without `--ff-only` to create a merge commit.

"#]]);
    assert_eq!(
        env.invoke_git("rev-parse gb-local/main"),
        diverged,
        "a refused --ff-only land must not move the target"
    );
    assert_eq!(
        env.invoke_git("rev-parse main"),
        diverged,
        "a refused --ff-only land must not move the local target"
    );
}

/// `--ff-only` and `--no-ff` contradict each other and are rejected at parse time.
#[test]
fn merge_ff_only_conflicts_with_no_ff() {
    let env = Sandbox::open_with_default_settings("merge-gb-local-two-branches");
    env.but("merge main --ff-only --no-ff --yes")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
error: the argument '--ff-only' cannot be used with '--no-ff'
...
"#]]);
}

/// The load-bearing safety gate: without `--yes`, a non-interactive `but merge` (a script or agent)
/// must refuse before mutating anything, rather than silently publishing to the target.
#[test]
fn merge_without_yes_refuses_non_interactively() {
    let env = Sandbox::open_with_default_settings("merge-gb-local-two-branches");
    env.but("config target main").assert().success();
    env.but("switch --workspace").assert().success();
    env.but("branch new first-branch").assert().success();
    env.file("file1.txt", "content1");
    env.but("commit -b first-branch -m 'first commit on branch A'")
        .assert()
        .success();

    let target_before = env.invoke_git("rev-parse gb-local/main");

    env.but("merge first-branch")
        .assert()
        .failure()
        .stderr_eq(str![[r#"
Error: Refusing to directly update gb-local/main without confirmation.

Hint: `but merge first-branch --yes` skips the confirmation and publishes to gb-local/main. Run it only if a person approved landing without a pull request.

"#]]);
    // The hinted command repeats the flags, so it lands what was asked for.
    env.but("merge first-branch --no-ff --whole-stack")
        .assert()
        .failure()
        .stderr_eq(str![[r#"
Error: Refusing to directly update gb-local/main without confirmation.

Hint: `but merge first-branch --no-ff --whole-stack --yes` skips the confirmation and publishes to gb-local/main. Run it only if a person approved landing without a pull request.

"#]]);
    assert_eq!(
        target_before,
        env.invoke_git("rev-parse gb-local/main"),
        "a refused land must not move the target"
    );
    assert_eq!(
        status_json(&env)["stacks"].as_array().unwrap().len(),
        1,
        "the branch must remain applied after a refused land"
    );
}

/// A branch name can hold shell syntax, and pasting the hinted command must land that branch.
#[test]
fn merge_without_yes_hint_quotes_the_branch_name() {
    let env = Sandbox::open_with_default_settings("merge-gb-local-two-branches");
    env.but("config target main").assert().success();
    env.but("switch --workspace").assert().success();
    env.but("branch new 'feature/$USER'").assert().success();
    env.file("file1.txt", "content1");
    env.but("commit -b 'feature/$USER' -m 'first'")
        .assert()
        .success();

    env.but("merge 'feature/$USER'")
        .assert()
        .failure()
        .stderr_eq(str![[r#"
Error: Refusing to directly update gb-local/main without confirmation.

Hint: `but merge 'feature/$USER' --yes` skips the confirmation and publishes to gb-local/main. Run it only if a person approved landing without a pull request.

"#]]);
}

#[test]
fn merge_unknown_branch_points_at_status() {
    let (env, _remote) = sandbox_with_bare_origin();

    env.but("merge nosuch")
        .assert()
        .failure()
        .stdout_eq(str![])
        .stderr_eq(str![[r#"
Error: Could not find branch: 'nosuch'

Hint: Run `but status` for applicable targets.

"#]]);
}

/// Landing a previously pushed branch deletes its copy on the remote and the local tracking ref —
/// the direct-push counterpart of the forge's "delete branch after merge". Leaving it behind makes
/// a later branch with the same name show up as merged upstream and refuse commits.
#[test]
fn merge_deletes_remote_copy_of_landed_branch() {
    let (env, remote) = sandbox_with_bare_origin();

    env.file("file1.txt", "content1");
    env.but("commit -b first-branch -m 'first commit'")
        .assert()
        .success();
    env.but("push first-branch").assert().success();
    assert_eq!(
        env.invoke_git("rev-parse origin/first-branch"),
        env.invoke_git("rev-parse first-branch"),
        "the branch must be on the remote before landing for this test to mean anything"
    );

    let output = env
        .but("merge first-branch --yes")
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let stdout = String::from_utf8_lossy(&output);
    assert!(
        stdout.contains("Deleted origin/first-branch"),
        "land should report the remote copy cleanup; got:\n{stdout}"
    );

    let remote_refs = env.invoke_git(&format!("--git-dir={} show-ref", git_path(&remote)));
    assert!(
        !remote_refs.contains("refs/heads/first-branch"),
        "the landed branch's copy on the remote must be deleted; got:\n{remote_refs}"
    );
    let local_refs = env.invoke_git("show-ref");
    assert!(
        !local_refs.contains("refs/remotes/origin/first-branch"),
        "the stale remote-tracking ref must be deleted too; got:\n{local_refs}"
    );
}

/// A remote copy holding commits that did not land must be left alone: the containment guard only
/// deletes remote branches whose tip is reachable from the landed target.
#[test]
fn merge_keeps_remote_branch_with_unlanded_commits() {
    let (env, remote) = sandbox_with_bare_origin();

    env.file("file1.txt", "content1");
    env.but("commit -b first-branch -m 'first commit'")
        .assert()
        .success();
    env.file("file2.txt", "content2");
    env.but("commit -b second-branch -m 'second commit'")
        .assert()
        .success();

    // Point the remote's first-branch at a commit that will NOT land (second-branch's tip).
    let unlanded = env.invoke_git("rev-parse second-branch");
    env.invoke_git(&format!("push origin {unlanded}:refs/heads/first-branch"));
    env.invoke_git("fetch origin");

    let output = env
        .but("merge first-branch --yes")
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let stdout = String::from_utf8_lossy(&output);
    assert!(
        stdout.contains("Landed first-branch onto origin/main"),
        "the land itself must succeed and report, or the negative check below proves nothing; got:\n{stdout}"
    );
    assert!(
        !stdout.contains("Deleted origin/first-branch"),
        "a remote copy with unlanded commits must not be reported deleted; got:\n{stdout}"
    );

    let remote_refs = env.invoke_git(&format!("--git-dir={} show-ref", git_path(&remote)));
    assert!(
        remote_refs.contains("refs/heads/first-branch"),
        "a remote copy with unlanded commits must survive the land; got:\n{remote_refs}"
    );
}

/// A branch whose configured upstream is the target itself — the `git checkout -b topic
/// origin/main` shape — must never have that upstream deleted as its "remote copy": the upstream
/// is a fork point, not a copy, and deleting it would delete the target branch on the remote.
#[test]
fn merge_never_deletes_a_differently_named_upstream() {
    let (env, remote) = sandbox_with_bare_origin();

    env.file("file1.txt", "content1");
    env.but("commit -b topic -m 'topic commit'")
        .assert()
        .success();
    env.invoke_git("branch --set-upstream-to=origin/main topic");

    let output = env
        .but("merge topic --yes")
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let stdout = String::from_utf8_lossy(&output);
    assert!(
        stdout.contains("Landed topic onto origin/main"),
        "the land itself must succeed; got:\n{stdout}"
    );
    assert!(
        !stdout.contains("Deleted origin/main"),
        "the target must never be reported as a deleted branch copy; got:\n{stdout}"
    );

    let remote_refs = env.invoke_git(&format!("--git-dir={} show-ref", git_path(&remote)));
    assert!(
        remote_refs.contains("refs/heads/main"),
        "the target branch must survive on the remote; got:\n{remote_refs}"
    );
}

/// Without an upstream the target is a local branch: landing moves it instead of pushing, asks for
/// no confirmation since nothing is published, and is a single `but undo`/`but redo` step.
#[test]
fn merge_without_remote_lands_locally_and_is_undoable() {
    let env = sandbox_without_remote();
    env.file("feat.txt", "feat\n");
    env.but("commit -b feat -m 'add feat'").assert().success();
    env.file("other.txt", "other\n");
    env.but("commit -b other -m 'add other'").assert().success();
    let feat_tip = env.invoke_git("rev-parse feat");
    let log_before = env.git_log();
    let status_before = status_text(&env);

    // No `--yes`, and no TTY: there is nothing to confirm when nothing leaves the machine.
    env.but("merge feat")
        .assert()
        .success()
        .stderr_eq(str![])
        .stdout_eq(str![[r#"
Landed feat onto main
Checked out other.

"#]]);

    assert_eq!(
        env.invoke_git("rev-parse main"),
        feat_tip,
        "the local target fast-forwards to the landed branch"
    );
    let log_after = env.git_log();
    // feat is gone and other was rebased onto the moved target.
    snapbox::assert_data_eq!(
        log_after.clone(),
        str![[r#"
* [..] (HEAD -> other) add other
* [..] (main) add feat
* [..] (gitbutler/target) Initial commit

"#]]
    );
    let status_after = status_text(&env);

    env.but("undo").assert().success().stdout_eq(str![[r#"
Undid [..] ([..]): Merged branch

"#]]);
    assert_eq!(
        env.git_log(),
        log_before,
        "undo moves the target back and restores the landed branch"
    );
    assert_eq!(
        status_text(&env),
        status_before,
        "undo restores the workspace"
    );

    env.but("redo").assert().success().stdout_eq(str![[r#"
Redid [..] ([..]): Merged branch

"#]]);
    assert_eq!(env.git_log(), log_after, "redo lands the branch again");
    assert_eq!(
        status_text(&env),
        status_after,
        "redo restores the reconciled workspace"
    );
}

/// Landing a whole stack locally removes every landed segment, and redo removes them again after
/// undo brought them back.
#[test]
fn merge_whole_stack_without_remote_is_undoable() {
    let env = sandbox_without_remote();
    env.file("A.txt", "A\n");
    env.but("commit -b A -m 'add A'").assert().success();
    env.but("branch new B --above A").assert().success();
    env.file("B.txt", "B\n");
    env.but("commit -b B -m 'add B'").assert().success();
    let log_before = env.git_log();

    env.but("merge B --whole-stack").assert().success();
    let log_after = env.git_log();
    // Both segments are gone, and with no branches left, HEAD moves to main at the top of the
    // landed stack.
    snapbox::assert_data_eq!(
        log_after.clone(),
        str![[r#"
* [..] (HEAD -> main) add B
* [..] add A
* [..] (gitbutler/target) Initial commit

"#]]
    );

    env.but("undo").assert().success();
    assert_eq!(env.git_log(), log_before, "undo restores both segments");
    env.but("redo").assert().success();
    assert_eq!(env.git_log(), log_after, "redo removes both segments again");
}

/// If another branch has the same changes as the merged branch, merging removes both branches.
/// Redo after an undo must remove both again.
#[test]
fn merge_without_remote_redo_removes_branches_with_the_same_changes() {
    let env = sandbox_without_remote();
    env.file("shared.txt", "shared\n");
    env.but("commit -b A -m 'add shared'").assert().success();
    // B has its own commit with exactly the same change as A's.
    let other = env.invoke_git("commit-tree A^{tree} -p A^ -m 'add shared too'");
    env.invoke_git(&format!("update-ref refs/heads/B {other}"));
    env.but("apply B").assert().success();
    let log_before = env.git_log();

    env.but("merge A").assert().success();
    let log_after = env.git_log();
    // Merging A also removes B, because B's change is now on main. With no branches left, HEAD
    // moves to main.
    snapbox::assert_data_eq!(
        log_after.clone(),
        str![[r#"
* [..] (HEAD -> main) add shared
* [..] (gitbutler/target) Initial commit

"#]]
    );

    env.but("undo").assert().success();
    assert_eq!(env.git_log(), log_before, "undo restores both branches");
    env.but("redo").assert().success();
    assert_eq!(env.git_log(), log_after, "redo removes both branches again");
}

/// In single-branch mode without an upstream, landing the checked-out branch checks out the moved
/// local target, as it does on the remote path.
#[test]
fn merge_checked_out_branch_without_remote_checks_out_target() {
    let env = Sandbox::empty();
    env.but("init --commit").assert().success();
    env.file("A.txt", "A\n");
    env.but("commit -b A -m 'add A'").assert().success();
    let a_tip = env.invoke_git("rev-parse A");

    env.but("merge A")
        .assert()
        .success()
        .stderr_eq(str![])
        .stdout_eq(str![[r#"
Landed A onto main
Checked out main.

"#]]);

    assert_eq!(
        env.invoke_git("rev-parse main"),
        a_tip,
        "the local target fast-forwards to the landed branch"
    );
    snapbox::assert_data_eq!(env.invoke_git("symbolic-ref HEAD"), str!["refs/heads/main"]);
}

/// A target without an upstream is landed locally even when the repository has remotes: nothing
/// is pushed, and no confirmation is needed.
#[test]
fn merge_target_without_upstream_lands_locally() {
    let (env, remote) = sandbox_with_bare_origin();
    env.but("branch new topic").assert().success();
    env.file("topic.txt", "topic");
    env.but("commit -b topic -m topic").assert().success();
    env.invoke_git("config --remove-section branch.main");
    let topic_tip = env.invoke_git("rev-parse topic");
    let remote_refs = format!("--git-dir={} show-ref", git_path(&remote));
    let remote_before = env.invoke_git(&remote_refs);
    let origin_main_before = env.invoke_git("rev-parse origin/main");

    env.but("merge topic")
        .assert()
        .success()
        .stderr_eq(str![])
        .stdout_eq(str![[r#"
Landed topic onto main
Checked out main.

"#]]);

    assert_eq!(
        env.invoke_git("rev-parse main"),
        topic_tip,
        "the local target fast-forwards to the landed branch"
    );
    assert_eq!(
        env.invoke_git(&remote_refs),
        remote_before,
        "nothing was published"
    );
    assert_eq!(
        env.invoke_git("rev-parse origin/main"),
        origin_main_before,
        "the remote-tracking ref is left alone"
    );
}

#[test]
fn merge_refuses_differently_named_target_before_confirmation() {
    let (env, remote) = sandbox_with_bare_origin();
    env.but("branch new topic").assert().success();
    env.file("topic.txt", "topic");
    env.but("commit -b topic -m topic").assert().success();
    env.invoke_git("branch -m main integration");
    env.but("config target integration").assert().success();
    assert_target_rejection_preserves_repository(
        &env,
        &remote,
        str![[r#"
Error: `but merge` requires matching local and upstream branch names (local `integration`, upstream `main`). Merge via a pull request instead.

"#]],
    );
}

#[test]
fn merge_refuses_triangular_remotes_before_confirmation() {
    let (env, remote) = sandbox_with_bare_origin();
    env.but("branch new topic").assert().success();
    env.file("topic.txt", "topic");
    env.but("commit -b topic -m topic").assert().success();
    env.invoke_git("remote add fork ../fork");
    env.invoke_git("config gitbutler.project.pushRemote fork");
    assert_target_rejection_preserves_repository(
        &env,
        &remote,
        str![[r#"
Error: `but merge` does not yet support triangular remotes (fetch `origin`, push `fork`). Merge via a pull request instead, or configure a single remote for the target branch.

"#]],
    );
}

fn assert_target_rejection_preserves_repository(
    env: &Sandbox,
    remote: &std::path::Path,
    expected_error: impl snapbox::IntoData,
) {
    env.file("topic.txt", "dirty topic");
    let refs_before = env.invoke_git("show-ref");
    let head_before = env.invoke_git("symbolic-ref HEAD");
    let config_before = env.invoke_git("config --local --list");
    let diff_before = env.invoke_git("diff HEAD");
    let remote_refs = format!("--git-dir={} show-ref", git_path(remote));
    let remote_before = env.invoke_git(&remote_refs);
    env.but("merge topic")
        .assert()
        .failure()
        .stderr_eq(expected_error);
    assert_eq!(env.invoke_git("show-ref"), refs_before, "no refs move");
    assert_eq!(
        env.invoke_git("symbolic-ref HEAD"),
        head_before,
        "HEAD stays put"
    );
    assert_eq!(
        env.invoke_git("config --local --list"),
        config_before,
        "target metadata is unchanged"
    );
    assert_eq!(
        env.invoke_git("diff HEAD"),
        diff_before,
        "dirty work is preserved"
    );
    assert_eq!(
        env.invoke_git(&remote_refs),
        remote_before,
        "nothing was published"
    );
}

/// Several branches land with a single update of the remote target: the first fast-forwards, the
/// second is merged on top of it locally, and only the combined result is pushed.
#[test]
fn merge_multiple_branches_pushes_once() {
    let (env, remote) = sandbox_with_bare_origin();
    // Record every update of the remote's refs, so the number of pushes to `main` is observable.
    env.invoke_git(&format!(
        "--git-dir={} config core.logAllRefUpdates always",
        git_path(&remote)
    ));

    env.file("file1.txt", "content1");
    env.but("commit -b first-branch -m 'first commit'")
        .assert()
        .success();
    let first_tip = env.invoke_git("rev-parse first-branch");
    env.file("file2.txt", "content2");
    env.but("commit -b second-branch -m 'second commit'")
        .assert()
        .success();
    let second_tip = env.invoke_git("rev-parse second-branch");

    let output = env
        .but("merge first-branch second-branch --yes")
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let stdout = String::from_utf8_lossy(&output);
    assert!(
        stdout.contains("This lands 2 branches — first-branch, second-branch —"),
        "the warning must name every branch being landed; got:\n{stdout}"
    );
    assert!(
        stdout.contains("Landed first-branch, second-branch onto origin/main"),
        "land should report both branches; got:\n{stdout}"
    );

    let parents = env.invoke_git("rev-list --parents -n 1 origin/main");
    let parent_oids: Vec<&str> = parents.split_whitespace().skip(1).collect();
    assert_eq!(
        parent_oids,
        [first_tip.as_str(), second_tip.as_str()],
        "the first branch fast-forwards and the second is merged on top of it"
    );
    let remote_updates = env.invoke_git(&format!(
        "--git-dir={} reflog show --format=%H refs/heads/main",
        git_path(&remote)
    ));
    assert_eq!(
        remote_updates.lines().count(),
        1,
        "both branches must reach the remote in a single push; got:\n{remote_updates}"
    );
    let status = status_json(&env);
    let remaining: Vec<&str> = status["stacks"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|stack| stack["branches"].as_array().unwrap())
        .map(|branch| branch["name"].as_str().unwrap())
        .collect();
    assert!(
        remaining.is_empty(),
        "both landed branches should be removed, and with every stack integrated the local          target is checked out; got: {remaining:?}"
    );
}

/// A conflict in any branch fails the whole land before anything is published, even when the
/// branches before it would have landed cleanly.
#[test]
fn merge_multiple_branches_conflict_publishes_nothing() {
    let env = Sandbox::open_with_default_settings("merge-gb-local-two-branches");
    env.but("setup").assert().success();

    env.but("branch new first-branch").assert().success();
    env.file("file1.txt", "content1");
    env.but("commit -b first-branch -m 'first commit'")
        .assert()
        .success();
    env.but("branch new second-branch").assert().success();
    env.file("shared.txt", "from second-branch\n");
    env.but("commit -b second-branch -m 'second adds shared.txt'")
        .assert()
        .success();

    // Out-of-band: advance the gb-local target to a commit adding shared.txt with different
    // content, so first-branch still merges cleanly but second-branch conflicts after it.
    let target_tip = env.invoke_git("rev-parse gb-local/main");
    let wt = env
        .projects_root()
        .parent()
        .expect("sandbox root")
        .join("land-conflict-wt");
    let _ = std::fs::remove_dir_all(&wt);
    env.invoke_git(&format!(
        "worktree add --detach {} {target_tip}",
        git_path(&wt)
    ));
    std::fs::write(wt.join("shared.txt"), "from target\n").unwrap();
    env.invoke_git(&format!("-C {} add -A", git_path(&wt)));
    env.invoke_git(&format!(
        "-C {} commit -m 'target adds shared.txt'",
        git_path(&wt)
    ));
    let diverged = env.invoke_git(&format!("-C {} rev-parse HEAD", git_path(&wt)));
    env.invoke_git(&format!("worktree remove --force {}", git_path(&wt)));
    env.invoke_git(&format!("update-ref refs/heads/main {diverged}"));
    env.invoke_git(&format!("update-ref refs/remotes/gb-local/main {diverged}"));

    let output = env
        .but("merge first-branch second-branch --yes")
        .assert()
        .failure()
        .get_output()
        .stderr
        .clone();
    let stderr = String::from_utf8_lossy(&output);
    assert!(
        stderr.contains("after landing first-branch resulted in conflicts"),
        "the conflict must name the branch it conflicts after; got:\n{stderr}"
    );
    assert_eq!(
        diverged,
        env.invoke_git("rev-parse gb-local/main"),
        "a conflict in a later branch must not publish the earlier ones"
    );
    assert_eq!(
        status_json(&env)["stacks"].as_array().unwrap().len(),
        2,
        "both branches must remain applied after the failed land"
    );
}

/// A sandbox whose `origin` is a real bare repository holding `main`, with the workspace set up —
/// the shape the remote-copy cleanup tests need to observe deletions on the remote side.
fn sandbox_with_bare_origin() -> (Sandbox, std::path::PathBuf) {
    let (env, remote) = sandbox_from_with_bare_origin("repo-with-remote-and-head");
    env.but("config target main").assert().success();
    env.but("switch --workspace").assert().success();
    (env, remote)
}

/// The `fixture` sandbox with its `origin` replaced by a real bare repository holding `main`.
fn sandbox_from_with_bare_origin(fixture: &str) -> (Sandbox, std::path::PathBuf) {
    let env = Sandbox::open_with_default_settings(fixture);
    let remote = env.projects_root().with_extension("origin.git");
    env.invoke_git(&format!("init --bare {}", git_path(&remote)));
    env.invoke_git(&format!(
        "--git-dir={} symbolic-ref HEAD refs/heads/main",
        git_path(&remote)
    ));
    env.invoke_git(&format!("remote set-url origin {}", git_path(&remote)));
    env.invoke_git("push origin main:main");
    env.invoke_git("fetch origin");
    (env, remote)
}

/// A repository without any remote, whose target is the local `main`, in the managed workspace.
fn sandbox_without_remote() -> Sandbox {
    let env = Sandbox::empty();
    env.but("init --commit").assert().success();
    env.but("switch --workspace").assert().success();
    env
}

fn status_text(env: &Sandbox) -> String {
    let stdout = env
        .but("status")
        .env("NO_BG_TASKS", "1")
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    String::from_utf8(stdout).unwrap()
}

/// `path` with forward slashes, which `invoke_git`'s argument splitting keeps intact on Windows.
fn git_path(path: &std::path::Path) -> String {
    path.display().to_string().replace('\\', "/")
}

fn status_json(env: &Sandbox) -> serde_json::Value {
    let stdout = env
        .but("status --json")
        .allow_json()
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    serde_json::from_str(&String::from_utf8_lossy(&stdout)).unwrap()
}

/// The branches that stay applied are rebased after the target moved, so what would stop that has to
/// stop the merge first.
#[test]
fn merge_into_a_local_target_is_refused_before_it_moves_if_a_branch_is_damaged() {
    let env = Sandbox::open_with_default_settings("merge-gb-local-two-branches");
    env.invoke_git("remote remove gb-local");
    env.but("config target main").assert().success();
    env.but("switch --workspace").assert().success();
    for name in ["first", "second"] {
        env.but(format!("branch new {name}")).assert().success();
        env.file(name, "content");
        env.but(format!("commit -b {name} -m {name}"))
            .assert()
            .success();
    }
    env.file(".git/refs/heads/damaged", "");
    let main = env.invoke_git("rev-parse main");

    (env.but("merge first --yes").assert())
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: Can't change existing commits while a branch can't be read, as it may contain them: The reference at "refs/heads/damaged" could not be decoded[..]

"#]]);
    assert_eq!(
        env.invoke_git("rev-parse main"),
        main,
        "the target stays where it was"
    );
}

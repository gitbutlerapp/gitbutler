use but_testsupport::{CommandExt, git_at_dir};

use crate::support::{repo_with_feature_branch, set_project_target_to_feature, write_file};

fn assert_target_rejected_without_changes(
    root: &std::path::Path,
    expected_error: &str,
) -> anyhow::Result<()> {
    let repo = but_testsupport::open_repo(root)?;
    let mut ctx = but_ctx::Context::from_repo_for_testing(repo)?.with_memory_app_cache();
    write_file(root, "file.txt", "dirty work\n")?;
    let metadata_before = ctx.project_meta()?;
    let config_before = std::fs::read(root.join(".git/config"))?;
    let refs_before = git_at_dir(root).args(["show-ref"]).output()?.stdout;
    let head_before = git_at_dir(root)
        .args(["symbolic-ref", "HEAD"])
        .output()?
        .stdout;
    let diff_before = git_at_dir(root).args(["diff", "HEAD"]).output()?.stdout;
    let error =
        but_api::land::branch_land(&mut ctx, vec!["main".into()], false, false, false, vec![])
            .expect_err("unsupported targets must be rejected before delivery");
    assert_eq!(
        error.to_string(),
        expected_error,
        "reject the target configuration before attempting delivery"
    );
    assert_eq!(
        ctx.project_meta()?,
        metadata_before,
        "project metadata is unchanged"
    );
    assert_eq!(
        std::fs::read(root.join(".git/config"))?,
        config_before,
        "config bytes are unchanged"
    );
    assert_eq!(
        git_at_dir(root).args(["show-ref"]).output()?.stdout,
        refs_before,
        "no local or tracking refs move"
    );
    assert_eq!(
        git_at_dir(root)
            .args(["symbolic-ref", "HEAD"])
            .output()?
            .stdout,
        head_before,
        "HEAD is unchanged"
    );
    assert_eq!(
        git_at_dir(root).args(["diff", "HEAD"]).output()?.stdout,
        diff_before,
        "worktree changes are preserved"
    );
    Ok(())
}

#[test]
fn land_refuses_differently_named_target_upstream() -> anyhow::Result<()> {
    let (repo, tmp) = repo_with_feature_branch()?;
    set_project_target_to_feature(&repo)?;
    git_at_dir(tmp.path())
        .args(["update-ref", "refs/remotes/origin/trunk", "origin/main"])
        .run();
    git_at_dir(tmp.path())
        .args(["branch", "--set-upstream-to=origin/trunk", "main"])
        .run();
    assert_target_rejected_without_changes(
        tmp.path(),
        "`but merge` requires matching local and upstream branch names (local `main`, upstream `trunk`). Merge via a pull request instead.",
    )
}

#[test]
fn land_refuses_triangular_remotes() -> anyhow::Result<()> {
    let (repo, tmp) = repo_with_feature_branch()?;
    set_project_target_to_feature(&repo)?;
    git_at_dir(tmp.path())
        .args(["remote", "add", "fork", "../fork"])
        .run();
    git_at_dir(tmp.path())
        .args(["config", "gitbutler.project.pushRemote", "fork"])
        .run();
    assert_target_rejected_without_changes(
        tmp.path(),
        "`but merge` does not yet support triangular remotes (fetch `origin`, push `fork`). Merge via a pull request instead, or configure a single remote for the target branch.",
    )
}

/// A detached HEAD cannot be used as a landing checkout.
#[test]
fn land_refuses_detached_head() -> anyhow::Result<()> {
    let (repo, tmp) = repo_with_feature_branch()?;
    set_project_target_to_feature(&repo)?;
    git_at_dir(tmp.path())
        .args(["checkout", "--detach", "-q"])
        .run();
    let mut ctx = but_ctx::Context::from_repo_for_testing(repo)?.with_memory_app_cache();

    let err =
        but_api::land::branch_land(&mut ctx, vec!["main".into()], false, false, false, vec![])
            .expect_err("HEAD is detached, outside the managed workspace");

    assert_eq!(
        err.to_string(),
        "`but merge` requires the GitButler workspace or a checked-out branch."
    );
    Ok(())
}

/// Landing validates the branch's stack, so a branch in no lane is refused before anything is
/// fetched or published, rather than published without those checks.
#[test]
fn land_refuses_branch_outside_the_workspace() -> anyhow::Result<()> {
    let (repo, tmp) = repo_with_feature_branch()?;
    set_project_target_to_feature(&repo)?;
    let git = || git_at_dir(tmp.path());
    git().args(["checkout", "-q", "-b", "topic"]).run();
    write_file(tmp.path(), "topic.txt", "topic\n")?;
    git().args(["add", "topic.txt"]).run();
    git().args(["commit", "-q", "-m", "topic"]).run();
    git().args(["checkout", "-q", "main"]).run();
    let refs_before = git().args(["show-ref"]).output()?.stdout;
    let mut ctx = but_ctx::Context::from_repo_for_testing(repo)?.with_memory_app_cache();

    let err =
        but_api::land::branch_land(&mut ctx, vec!["topic".into()], false, false, false, vec![])
            .expect_err("topic is not part of the checked-out stack");

    assert_eq!(
        err.to_string(),
        "Refusing to land `topic`: it is not in the workspace. Apply or check out the branch first."
    );
    assert_eq!(
        git().args(["show-ref"]).output()?.stdout,
        refs_before,
        "a refused land moves no refs"
    );
    Ok(())
}

#[test]
fn deleted_merge_parent_requires_an_unnamed_commit_disclosure() -> anyhow::Result<()> {
    let (repo, tmp) = repo_with_feature_branch()?;
    let git = || git_at_dir(tmp.path());
    git().args(["branch", "--unset-upstream", "main"]).run();
    git().args(["checkout", "-qb", "side"]).run();
    git().args(["commit", "--allow-empty", "-m", "side"]).run();
    git().args(["checkout", "-qb", "top", "main"]).run();
    git().args(["commit", "--allow-empty", "-m", "top"]).run();
    git()
        .args(["merge", "--no-ff", "-m", "include side", "side"])
        .run();
    git().args(["branch", "-D", "side"]).run();
    set_project_target_to_feature(&repo)?;
    let tip = repo.head_id()?.detach();
    let mut ctx = but_ctx::Context::from_repo_for_testing(repo)?.with_memory_app_cache();
    let target = but_api::land::landing_target(&mut ctx)?;
    let lower = but_api::land::lower_stack(&mut ctx, "top")?;
    assert!(lower.segments.is_empty());
    assert_eq!(lower.other_commit_count, 1);
    let undisclosed = [("top".into(), but_api::land::LowerStack::default())];
    let err = but_api::land::land_selection(
        &mut ctx,
        &undisclosed,
        &target,
        &[("top".into(), tip)].into(),
    )
    .unwrap_err();
    assert!(
        err.to_string().contains("Review the landing again"),
        "{err}"
    );
    // The target integrates the deleted side parent after disclosure.
    git().args(["branch", "-f", "main", "top^2"]).run();
    assert_eq!(
        but_api::land::lower_stack(&mut ctx, "top")?.other_commit_count,
        0
    );
    but_api::land::land_selection(
        &mut ctx,
        &[("top".into(), lower)],
        &target,
        &[("top".into(), tip)].into(),
    )?;
    Ok(())
}

#[test]
fn selection_accepts_a_disclosed_side_branch_without_making_it_a_root() -> anyhow::Result<()> {
    let (repo, tmp) = repo_with_feature_branch()?;
    let git = || git_at_dir(tmp.path());
    git().args(["branch", "--unset-upstream", "main"]).run();
    git().args(["checkout", "-qb", "side"]).run();
    git().args(["commit", "--allow-empty", "-m", "side"]).run();
    git().args(["checkout", "-qb", "top", "main"]).run();
    git().args(["commit", "--allow-empty", "-m", "top"]).run();
    git()
        .args(["merge", "--no-ff", "-m", "include side", "side"])
        .run();
    set_project_target_to_feature(&repo)?;
    let tip = repo.head_id()?.detach();
    let mut ctx = but_ctx::Context::from_repo_for_testing(repo)?.with_memory_app_cache();
    let target = but_api::land::landing_target(&mut ctx)?;
    let lower = but_api::land::lower_stack(&mut ctx, "top")?;
    assert_eq!(lower.segments, ["side"]);
    let undisclosed = [("top".into(), but_api::land::LowerStack::default())];
    let err = but_api::land::land_selection(
        &mut ctx,
        &undisclosed,
        &target,
        &[("top".into(), tip)].into(),
    )
    .unwrap_err();
    assert!(
        err.to_string().contains("Review the landing again"),
        "{err}"
    );
    but_api::land::land_selection(
        &mut ctx,
        &[("top".into(), lower)],
        &target,
        &[("top".into(), tip)].into(),
    )?;
    assert_eq!(
        git().args(["rev-parse", "main"]).output()?.stdout,
        git().args(["rev-parse", &tip.to_string()]).output()?.stdout
    );
    Ok(())
}

#[test]
fn selection_rejects_a_remote_rewind_before_the_first_fetch() -> anyhow::Result<()> {
    // Fetch records a timestamp in the application project registry.
    but_testsupport::isolated_app_data_dir(check_remote_rewind)
}

fn check_remote_rewind() -> anyhow::Result<()> {
    crate::support::disable_askpass();
    let (repo, tmp) = repo_with_feature_branch()?;
    gitbutler_project::add(tmp.path())?;
    let remote = tempfile::tempdir()?;
    let git = || git_at_dir(tmp.path());
    git_at_dir(remote.path()).args(["init", "--bare"]).run();
    git()
        .args(["remote", "set-url", "origin"])
        .arg(remote.path())
        .run();
    git().args(["push", "origin", "main"]).run();
    git().args(["checkout", "-qb", "top"]).run();
    // Only the tracking ref names the commit that will be removed.
    git().args(["branch", "-f", "main", "main~1"]).run();
    git().args(["commit", "--allow-empty", "-m", "top"]).run();
    set_project_target_to_feature(&repo)?;
    let tip = repo.head_id()?.detach();
    let mut ctx = but_ctx::Context::from_repo_for_testing(repo)?.with_memory_app_cache();
    git()
        .args(["update-ref", "-d", "refs/remotes/origin/main"])
        .run();
    let target = but_api::land::landing_target(&mut ctx)?;
    let lower = but_api::land::lower_stack(&mut ctx, "top")?;

    assert_eq!(target.display_name(), "origin/main");
    // Another client rewinds main without updating our tracking ref.
    let refs = || git_at_dir(remote.path()).args(["show-ref"]).output();
    git_at_dir(remote.path())
        .args(["update-ref", "refs/heads/main", "main~1"])
        .run();
    let before = refs()?.stdout;
    assert!(but_api::land::landing_target(&mut ctx)? == target);
    let roots = [("top".into(), lower)];
    let err =
        but_api::land::land_selection(&mut ctx, &roots, &target, &[("top".into(), tip)].into())
            .unwrap_err();
    assert!(
        err.to_string().contains("Target history changed"),
        "{err:#}"
    );
    let err = but_api::land::land_confirmed_branches(
        &mut ctx,
        &roots,
        false,
        false,
        true,
        vec![tip],
        &target,
    )
    .unwrap_err();
    assert!(
        err.to_string().contains("Target history changed"),
        "{err:#}"
    );
    assert_eq!(refs()?.stdout, before);
    Ok(())
}

#[test]
fn selection_rejects_a_different_target_at_the_same_commit() -> anyhow::Result<()> {
    let (repo, tmp) = repo_with_feature_branch()?;
    let git = || git_at_dir(tmp.path());
    git().args(["branch", "--unset-upstream", "main"]).run();
    git().args(["branch", "release", "main"]).run();
    git().args(["checkout", "-qb", "top"]).run();
    git().args(["commit", "--allow-empty", "-m", "top"]).run();
    set_project_target_to_feature(&repo)?;
    let tip = repo.head_id()?.detach();
    let mut ctx = but_ctx::Context::from_repo_for_testing(repo)?.with_memory_app_cache();
    let target = but_api::land::landing_target(&mut ctx)?;
    let lower = but_api::land::lower_stack(&mut ctx, "top")?;
    let mut meta = ctx.project_meta()?;
    meta.target_ref = Some(but_core::ref_metadata::LocalRefName::new(
        "refs/heads/release".try_into()?,
    )?);
    meta.persist(&*ctx.repo.get()?)?;
    let before = git().args(["show-ref"]).output()?.stdout;
    let err = but_api::land::land_selection(
        &mut ctx,
        &[("top".into(), lower)],
        &target,
        &[("top".into(), tip)].into(),
    )
    .unwrap_err();
    assert!(err.to_string().contains("destination changed"), "{err:#}");
    assert_eq!(git().args(["show-ref"]).output()?.stdout, before);
    Ok(())
}

#[test]
fn unpublished_local_target_requires_consent() -> anyhow::Result<()> {
    let (repo, tmp) = repo_with_feature_branch()?;
    let git = || git_at_dir(tmp.path());
    git().args(["checkout", "-qb", "top"]).run();
    git().args(["commit", "--allow-empty", "-m", "top"]).run();
    set_project_target_to_feature(&repo)?;
    let mut ctx = but_ctx::Context::from_repo_for_testing(repo)?.with_memory_app_cache();
    let lower = but_api::land::lower_stack(&mut ctx, "top")?;
    assert_eq!(lower.segments, ["main"]);
    Ok(())
}

#[test]
fn confirmed_roots_reject_new_ancestors_and_moved_marks() -> anyhow::Result<()> {
    let (repo, tmp) = repo_with_feature_branch()?;
    let git = || git_at_dir(tmp.path());
    git().args(["branch", "--unset-upstream", "main"]).run();
    git().args(["checkout", "-qb", "top"]).run();
    git()
        .args(["commit", "--allow-empty", "-m", "bottom"])
        .run();
    let bottom = repo.head_id()?.detach();
    git().args(["commit", "--allow-empty", "-m", "top"]).run();
    let tip = repo.head_id()?.detach();
    set_project_target_to_feature(&repo)?;
    let mut ctx = but_ctx::Context::from_repo_for_testing(repo)?.with_memory_app_cache();
    let target = but_api::land::landing_target(&mut ctx)?;
    let roots = [("top".into(), but_api::land::lower_stack(&mut ctx, "top")?)];
    git().args(["branch", "bottom", "top~1"]).run();
    let err = but_api::land::land_confirmed_branches(
        &mut ctx,
        &roots,
        false,
        false,
        true,
        vec![tip],
        &target,
    )
    .unwrap_err();
    assert!(err.to_string().contains("branches below"), "{err:#}");

    let roots = [("top".into(), but_api::land::lower_stack(&mut ctx, "top")?)];
    let marks = [("top".into(), tip), ("bottom".into(), bottom)].into();
    git().args(["branch", "-f", "bottom", "main"]).run();
    let before = git().args(["show-ref"]).output()?.stdout;
    let err = but_api::land::land_selection(&mut ctx, &roots, &target, &marks).unwrap_err();
    assert!(err.to_string().contains("Marked branch"), "{err:#}");
    assert_eq!(git().args(["show-ref"]).output()?.stdout, before);
    Ok(())
}

#[test]
fn desktop_whole_stack_keeps_undisclosed_remote_branches() -> anyhow::Result<()> {
    but_testsupport::isolated_app_data_dir(|| {
        crate::support::disable_askpass();
        let (repo, tmp) = repo_with_feature_branch()?;
        gitbutler_project::add(tmp.path())?;
        let remote = tempfile::tempdir()?;
        let git = || git_at_dir(tmp.path());
        git_at_dir(remote.path()).args(["init", "--bare"]).run();
        git()
            .args(["remote", "set-url", "origin"])
            .arg(remote.path())
            .run();
        git().args(["push", "origin", "main"]).run();
        git().args(["checkout", "-qb", "side"]).run();
        git().args(["commit", "--allow-empty", "-m", "side"]).run();
        git().args(["push", "-u", "origin", "side"]).run();
        git().args(["checkout", "-qb", "top", "main"]).run();
        git().args(["commit", "--allow-empty", "-m", "top"]).run();
        git()
            .args(["merge", "--no-ff", "-m", "include side", "side"])
            .run();
        set_project_target_to_feature(&repo)?;
        let tip = repo.head_id()?.detach();
        let mut ctx = but_ctx::Context::from_repo_for_testing(repo)?.with_memory_app_cache();
        assert_eq!(
            but_api::land::lower_stack(&mut ctx, "top")?.segments,
            ["side"]
        );
        // Switch targets during the fetch, after the API has chosen main.
        git().args(["branch", "release", "main"]).run();
        git().args(["config", "remote.origin.uploadpack",
            "git config --local gitbutler.project.targetRef refs/heads/release && git upload-pack"]).run();
        let before = git_at_dir(remote.path())
            .args(["show-ref"])
            .output()?
            .stdout;
        let err =
            but_api::land::branch_land(&mut ctx, vec!["top".into()], false, false, true, vec![tip])
                .unwrap_err();
        assert!(err.to_string().contains("destination changed"), "{err:#}");
        assert_eq!(
            git_at_dir(remote.path())
                .args(["show-ref"])
                .output()?
                .stdout,
            before
        );
        git()
            .args(["config", "--unset", "remote.origin.uploadpack"])
            .run();
        git()
            .args(["config", "gitbutler.project.targetRef", "refs/heads/main"])
            .run();
        let result = but_api::land::branch_land(
            &mut ctx,
            vec!["top".into()],
            false,
            false,
            true,
            vec![tip],
        )?;
        assert!(result.deleted_remote_branches.is_empty());
        git_at_dir(remote.path())
            .args(["show-ref", "--verify", "refs/heads/side"])
            .run();
        Ok(())
    })
}

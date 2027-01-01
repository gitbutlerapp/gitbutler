use std::str::FromStr;

use anyhow::{Context as _, Result};
use bstr::ByteSlice;
use but_api_macros::but_api;
use but_core::RepositoryExt;
use but_ctx::{Context, ThreadSafeContext};
use but_rebase::{
    RebaseOutput,
    graph_rebase::{
        Editor, LookupStep as _,
        mutate::{InsertSide, RelativeToRef},
    },
};
use but_workspace::{commit_engine, legacy::push::Force};
use gitbutler_oplog::{
    OplogExt, SnapshotExt,
    entry::{OperationKind, SnapshotDetails},
};
use tracing::instrument;

use crate::commit::json::ChangesSource;

#[but_api(try_from = but_workspace::ui::RefInfo)]
#[instrument(err(Debug))]
pub fn head_info(ctx: &but_ctx::Context) -> Result<but_workspace::RefInfo> {
    let repo = ctx.clone_repo_for_merging_non_persisting()?;
    let meta = ctx.meta()?;
    // The worktree-discovering database borrow must end before the gerrit handle
    // borrows the database again below.
    let ws = {
        let mut db = ctx.db.get_cache_mut()?;
        but_workspace::ref_info::workspace(
            &repo,
            &meta,
            &mut db,
            ctx.project_meta()?,
            &but_graph::init::Options {
                worktrees: true,
                ..but_graph::init::Options::limited()
            },
            None,
        )?
    };
    let gerrit_mode_enabled = repo.git_settings()?.gitbutler_gerrit_mode.unwrap_or(false);
    let db = gerrit_mode_enabled
        .then(|| ctx.db.get_cache())
        .transpose()?;
    let gerrit_mode = match db.as_ref() {
        Some(db) => but_workspace::ref_info::GerritMode::Enabled(db.gerrit_metadata()),
        None => but_workspace::ref_info::GerritMode::Disabled,
    };
    let mut info = but_workspace::ref_info::graph_to_ref_info(
        &ws,
        &repo,
        but_workspace::ref_info::Options {
            project_meta: ctx.project_meta()?,
            traversal: but_graph::init::Options::limited(),
            expensive_commit_info: true,
            gerrit_mode,
        },
    )?;

    // Enrich active associations from the forge cache while keeping durable
    // stored identity for integrated branches.
    let forge_db = ctx.db.get_cache()?;
    info.apply_forge_review_associations(&but_forge::review_associations_by_head(
        &forge_db, &repo,
    )?);

    Ok(info)
}

#[cfg(unix)]
#[but_api]
#[instrument(err(Debug))]
pub fn show_graph_svg(ctx: &Context) -> Result<()> {
    let meta = ctx.meta()?;
    let (_guard, repo, ws, _db) = ctx.workspace_and_db()?;
    // This is the graph the rebase editor is built from, which is walked from the entrypoint as well.
    let heads = Vec::from_iter(ws.graph.entrypoint()?.commit().map(|commit| commit.id));
    but_graph::nosegment::workspace_segment_graph(&ws, &repo, &meta, heads)?.open_as_svg();
    Ok(())
}

fn update_push_status(branch: &mut but_workspace::ui::BranchDetails) {
    // If there are any commits that are LocalOnly, then the branch push state should be UnpushedCommits
    // However, if there are also any LocalAndRemote commits where the id != remote_commit_id, then it should be UnpushedCommitsRequiringForce

    let has_local_only = branch
        .commits
        .iter()
        .any(|c| matches!(c.state, but_workspace::ui::CommitState::LocalOnly));

    let has_diverged = branch.commits.iter().any(|c| {
        matches!(
            c.state,
            but_workspace::ui::CommitState::LocalAndRemote(remote_id) if c.id != remote_id
        )
    });

    let all_pushed = branch
        .commits
        .iter()
        .all(|c| matches!(c.state, but_workspace::ui::CommitState::LocalAndRemote(remote_id) if c.id == remote_id));

    branch.push_status = if has_diverged {
        but_workspace::ui::PushStatus::UnpushedCommitsRequiringForce
    } else if has_local_only {
        but_workspace::ui::PushStatus::UnpushedCommits
    } else if all_pushed {
        but_workspace::ui::PushStatus::NothingToPush
    } else {
        branch.push_status
    };
}

fn handle_gerrit(
    branch: &mut but_workspace::ui::BranchDetails,
    repo: &gix::Repository,
    db: &but_db::DbHandle,
) -> anyhow::Result<()> {
    let db = db.gerrit_metadata();
    for commit in branch.commits.iter_mut() {
        let change_id = repo
            .find_commit(commit.id)
            .ok()
            .and_then(|c| but_core::Commit::try_from(c).ok()?.headers()?.change_id);
        if let Some(change_id) = change_id
            && let Some(meta) = db.get(&change_id.to_string())?
        {
            commit.gerrit_review_url = Some(meta.review_url.clone());
            if matches!(commit.state, but_workspace::ui::CommitState::Integrated) {
                return Ok(());
            }
            if commit.id == meta.commit_id {
                // Pushed, and identical at the remote
                commit.state = but_workspace::ui::CommitState::LocalAndRemote(commit.id);
            } else {
                // Pushed but diverged
                let remote_oid = gix::ObjectId::from_str(&meta.commit_id)?;
                commit.state = but_workspace::ui::CommitState::LocalAndRemote(remote_oid);
            }
        }
    }
    Ok(())
}

#[but_api]
#[instrument(err(Debug))]
pub fn branch_details(
    ctx: &but_ctx::Context,
    branch_name: String,
    remote: Option<String>,
) -> Result<but_workspace::ui::BranchDetails> {
    let mut details = {
        let repo = ctx.clone_repo_for_merging_non_persisting()?;
        let meta = ctx.meta()?;
        let ref_name: gix::refs::FullName = match remote.as_deref() {
            None => {
                format!("refs/heads/{branch_name}")
            }
            Some(remote) => {
                format!("refs/remotes/{remote}/{branch_name}")
            }
        }
        .try_into()
        .map_err(anyhow::Error::from)?;
        let project_meta = ctx.project_meta()?;
        but_workspace::branch_details(&repo, ref_name.as_ref(), &meta, &project_meta)
    }?;
    let repo = ctx.repo.get()?;
    let db = ctx.db.get_cache()?;

    // The open forge-cache association, matching the workspace projection's
    // rule for active branches. There is no integrated arm here on purpose:
    // `but_workspace::branch_details` never computes the `Integrated` push
    // status, so branch-scoped surfaces resolve a landed branch's review from
    // the branch listing's cached review instead.
    details.review_id = None;
    details.pr_number = {
        let pushed_short_name = details
            .remote_tracking_branch
            .as_ref()
            .and_then(|full| gix::refs::FullName::try_from(full.clone()).ok())
            .and_then(|full| {
                but_core::extract_remote_name_and_short_name(full.as_ref(), &repo.remote_names())
                    .map(|(_, short)| short.to_string())
            });
        match pushed_short_name {
            Some(short) => but_forge::review_for_head_ref(&db, &short)?
                .filter(but_forge::ForgeReview::is_open)
                .and_then(|review| usize::try_from(review.number).ok()),
            None => None,
        }
    };

    let gerrit_mode = ctx
        .repo
        .get()?
        .git_settings()?
        .gitbutler_gerrit_mode
        .unwrap_or(false);
    if gerrit_mode {
        handle_gerrit(&mut details, &repo, &db)?;
        update_push_status(&mut details);
    }
    Ok(details)
}

/// Discard the specified worktree changes, returning any specs that could not be applied.
/// Pass no hunks in a spec to discard the whole file.
///
/// `changes_source` selects the main checkout or an active linked worktree. Linked worktree
/// discards are not snapshotted, as the oplog cannot restore their files.
#[but_api]
#[instrument(err(Debug))]
pub fn discard_worktree_changes(
    ctx: &mut Context,
    changes_source: ChangesSource,
    worktree_changes: Vec<but_core::DiffSpec>,
) -> Result<Vec<but_core::DiffSpec>> {
    let mut guard = ctx.exclusive_worktree_access();
    let context_lines = ctx.settings.context_lines;
    let refused = match crate::worktrees::open_changes_source(ctx, &changes_source)? {
        Some((_name, repo)) => {
            but_workspace::discard_workspace_changes(&repo, worktree_changes, context_lines)?
        }
        None => {
            let snapshot = ctx.prepare_snapshot(guard.read_permission()).ok();
            let refused = but_workspace::discard_workspace_changes(
                &*ctx.repo.get()?,
                worktree_changes,
                context_lines,
            );
            // Even if it failed, as undo then brings back what it discarded before that.
            if let Some(snapshot) = snapshot {
                let details = SnapshotDetails::new(OperationKind::DiscardChanges);
                ctx.commit_snapshot(snapshot, details, guard.write_permission())
                    .ok();
            }
            refused?
        }
    };
    if !refused.is_empty() {
        tracing::warn!(?refused, "Failed to discard at least one hunk");
    }
    Ok(refused)
}

/// This API allows the user to quickly "stash" a bunch of uncommitted changes - getting them out of the worktree.
/// Unlike the regular stash, the user specifies a new branch where those changes will be 'saved'/committed.
/// Immediately after the changes are committed, the branch is unapplied from the workspace, and the "stash" branch can be re-applied at a later time
/// In theory it should be possible to specify an existing "dumping" branch for this, but currently this endpoint expects a new branch.
/// Currently only supports the managed workspace.
#[but_api(commit_engine::ui::CreateCommitOutcome)]
#[instrument(err(Debug))]
pub fn stash_into_branch(
    ctx: &mut Context,
    branch_name: String,
    worktree_changes: Vec<but_core::DiffSpec>,
) -> Result<commit_engine::CreateCommitOutcome> {
    let mut guard = ctx.exclusive_worktree_access();
    let perm = guard.write_permission();

    // TODO: Support stashing from a regular branch without changing HEAD, with rollback on failure.
    // Independent branch creation previously rejected this mode before changing the checkout.
    // It now supports single-branch mode and can change the checkout, letting this operation reach
    // its workspace-specific steps and fail after mutating the repository. Keep this guard until
    // the whole stash operation is safe outside the managed workspace.
    // Try removing the guard to see a test fail, to indicate the setup.
    gitbutler_operating_modes::ensure_open_workspace_mode(ctx, perm.read_permission())?;
    let _ = ctx.snapshot_stash_into_branch(branch_name.clone(), perm);

    let full_ref_name = gix::refs::Category::LocalBranch
        .to_full_name(but_core::branch::normalize_short_name(branch_name.as_str())?.as_bstr())?;
    crate::branch::branch_create_with_perm(
        ctx,
        Some(full_ref_name.clone()),
        crate::branch::json::BranchCreatePlacement::Independent { order: None },
        perm,
    )?;
    let stack_id = {
        let (_, ws, _) = ctx.workspace_mut_and_db_mut_with_perm(perm)?;
        ws.find_segment_and_stack_by_refname(full_ref_name.as_ref())
            .and_then(|(stack, _)| stack.id)
            .context("created stash branch is missing its stack id")?
    };

    ctx.reload_repo_and_invalidate_workspace(perm)?;

    let outcome = {
        let context_lines = ctx.settings.context_lines;
        let mut meta = ctx.meta()?;
        let (repo, mut ws, mut db) = ctx.workspace_mut_and_db_mut_with_perm(perm)?;
        let editor = Editor::create(&mut ws, &mut meta, &repo, &mut db)?;
        let but_workspace::commit::CommitCreateOutcome {
            rebase,
            commit_selector,
            rejected_specs,
        } = but_workspace::commit::commit_create(
            editor,
            worktree_changes,
            RelativeToRef::Reference(full_ref_name.as_ref()),
            InsertSide::Below,
            "Mo-Stashed changes",
            context_lines,
            but_workspace::commit::ChangeSource::Head,
            but_workspace::commit::Conflicts::Reject,
        )?;

        let new_commit = commit_selector
            .map(|selector| rebase.lookup_pick(selector))
            .transpose()?;
        let rebase_output = if let Some(new_commit) = new_commit {
            let materialized = rebase.materialize(Default::default())?;
            let commit_mapping: Vec<_> = materialized
                .history
                .commit_mappings()
                .iter()
                .map(|(old, new)| (None, old, new))
                .collect();
            (!commit_mapping.is_empty()).then_some(RebaseOutput {
                top_commit: new_commit,
                references: Vec::new(),
                commit_mapping,
            })
        } else {
            None
        };

        Ok(commit_engine::CreateCommitOutcome {
            rejected_specs,
            new_commit,
            consumed: Default::default(),
            references: Vec::new(),
            rebase_output,
            index: None,
        })
    };

    ctx.reload_repo_and_invalidate_workspace(perm)?;

    gitbutler_branch_actions::update_workspace_commit_with_perm(ctx, false, perm)
        .context("failed to update gitbutler workspace")?;

    super::virtual_branches::unapply_stack_with_perm(ctx, stack_id, perm)?;

    outcome
}

/// `push_err`, also saying that the pull requests kept the targets they had for the push.
fn with_restore_failure(push_err: anyhow::Error, restore_err: &anyhow::Error) -> anyhow::Error {
    use but_error::AnyhowContextExt as _;
    let also = format!("Additionally failed to restore review targets: {restore_err:#}");
    match push_err.custom_context() {
        // Of a refusal, clients show only the message that comes with its code.
        Some(but_error::Context {
            code,
            message: Some(said),
        }) => {
            push_err.context(but_error::Context::new(format!("{said}\n\n{also}")).with_code(code))
        }
        _ => push_err.context(also),
    }
}

/// Push a branch and any parent references that lie within the current workspace projection.
#[but_api(json::PushResult)]
#[instrument(err(Debug))]
pub async fn workspace_branch_and_ancestors_push(
    ctx: ThreadSafeContext,
    with_force: bool,
    skip_force_push_protection: bool,
    branch: String,
    run_hooks: bool,
    push_opts: Vec<but_gerrit::PushFlag>,
) -> Result<WorkspaceBranchAndAncestorsPushOutcome> {
    let force = if with_force { Force::Yes } else { Force::No };
    let (skip, branch) = (skip_force_push_protection, branch.try_into()?);
    workspace_branch_and_ancestors_push_with(ctx, force, skip, branch, run_hooks, push_opts).await
}

/// [`workspace_branch_and_ancestors_push()`] with every choice of `force`.
pub async fn workspace_branch_and_ancestors_push_with(
    ctx: ThreadSafeContext,
    force: Force,
    skip_force_push_protection: bool,
    branch: gix::refs::FullName,
    run_hooks: bool,
    push_opts: Vec<but_gerrit::PushFlag>,
) -> Result<WorkspaceBranchAndAncestorsPushOutcome> {
    let sync_ctx = ctx.clone();
    let review_targets = {
        let ctx = ctx.clone().into_thread_local();
        crate::legacy::forge::review_target_updates_for_branch(&ctx, branch.as_ref())?
    };
    let flattened_review_targets =
        crate::legacy::forge::flatten_review_targets_before_push(sync_ctx.clone(), &review_targets)
            .await?;
    let push_branch = branch.clone();
    // This API also awaits forge synchronization, but the Git push remains synchronous and may
    // perform network I/O, hooks, and credential handling. Keep it off Tokio's async worker pool.
    let result = tokio::task::spawn_blocking(move || {
        let mut ctx = ctx.into_thread_local();
        workspace_branch_and_ancestors_push_only(
            &mut ctx,
            force,
            skip_force_push_protection,
            push_branch.as_ref(),
            run_hooks,
            push_opts,
        )
    })
    .await
    .context("Push task failed")
    .and_then(|result| result);
    let result = match result {
        Ok(result) => result,
        Err(push_err) => {
            if let Some(flattening) = &flattened_review_targets
                && let Err(restore_err) =
                    crate::legacy::forge::restore_review_targets(sync_ctx, flattening).await
            {
                return Err(with_restore_failure(push_err, &restore_err));
            }
            return Err(push_err);
        }
    };
    let review_sync = if !push_needs_review_sync(&result) {
        if flattened_review_targets.is_some() {
            crate::legacy::forge::sync_review_stack_for_branch(sync_ctx, branch).await
        } else {
            but_forge::ReviewSyncOutcome::NotNeeded
        }
    } else {
        crate::legacy::forge::sync_review_stacks_after_push(
            sync_ctx,
            branch,
            result.branch_sha_updates.clone(),
        )
        .await
    };
    Ok(WorkspaceBranchAndAncestorsPushOutcome {
        push: result,
        review_sync,
    })
}

fn push_needs_review_sync(result: &gitbutler_git::PushResult) -> bool {
    !result.branch_to_remote.is_empty()
}

/// The durable push result plus best-effort review synchronization.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceBranchAndAncestorsPushOutcome {
    #[serde(flatten)]
    pub push: gitbutler_git::PushResult,
    pub review_sync: but_forge::ReviewSyncOutcome,
}

/// Perform only the Git push portion of [`workspace_branch_and_ancestors_push()`].
pub fn workspace_branch_and_ancestors_push_only(
    ctx: &mut Context,
    force: Force,
    skip_force_push_protection: bool,
    branch: &gix::refs::FullNameRef,
    run_hooks: bool,
    push_opts: Vec<but_gerrit::PushFlag>,
) -> Result<gitbutler_git::PushResult> {
    let repo = ctx.clone_repo_for_merging_non_persisting()?;
    let meta = ctx.meta()?;
    let mut db = ctx.db.get_cache_mut()?;
    let ws = but_workspace::ref_info::workspace(
        &repo,
        &meta,
        &mut db,
        ctx.project_meta()?,
        &but_graph::init::Options {
            worktrees: true,
            ..but_graph::init::Options::limited()
        },
        None,
    )?;
    let gerrit_mode_enabled = repo.git_settings()?.gitbutler_gerrit_mode.unwrap_or(false);
    let gerrit_mode = if gerrit_mode_enabled {
        but_workspace::ref_info::GerritMode::Enabled(db.gerrit_metadata())
    } else {
        but_workspace::ref_info::GerritMode::Disabled
    };
    let head_info = but_workspace::ref_info::graph_to_ref_info(
        &ws,
        &repo,
        but_workspace::ref_info::Options {
            project_meta: ctx.project_meta()?,
            traversal: but_graph::init::Options::limited(),
            expensive_commit_info: true,
            gerrit_mode,
        },
    )?;
    let result = but_workspace::legacy::push::workspace_branch_and_ancestors_push(
        &repo,
        &ws,
        &head_info,
        &mut db,
        gerrit_mode_enabled,
        force,
        skip_force_push_protection,
        ctx.legacy_project.force_push_protection,
        branch,
        run_hooks,
        ctx.legacy_project.husky_hooks_enabled,
        push_opts,
    )?;

    Ok(result)
}

pub mod json {
    use serde::Serialize;

    /// JSON-friendly version of [`gitbutler_git::PushResult`].
    #[derive(Debug, Serialize)]
    #[cfg_attr(feature = "export-schema", derive(schemars::JsonSchema))]
    #[serde(rename_all = "camelCase")]
    pub struct PushResult {
        /// The name of the remote the push defaulted to.
        ///
        /// A branch may track a different remote, so read the remote off each entry's
        /// refname in `branchToRemote` rather than this one when acting on a branch.
        pub remote: String,
        /// The list of pushed branches with their remote refnames and the branch name on the remote.
        /// Format: (branch_name, remote_refname, remote_branch_name)
        pub branch_to_remote: Vec<(String, String, String)>,
        /// The list of branches with their before/after commit SHAs.
        /// Format: (branch_name, before_sha, after_sha)
        pub branch_sha_updates: Vec<(String, String, String)>,
        /// Best-effort synchronization of the complete review stack affected by the push.
        pub review_sync: but_forge::ReviewSyncOutcome,
    }
    #[cfg(feature = "export-schema")]
    but_schemars::register_sdk_type!(PushResult);

    impl From<super::WorkspaceBranchAndAncestorsPushOutcome> for PushResult {
        fn from(value: super::WorkspaceBranchAndAncestorsPushOutcome) -> Self {
            Self {
                remote: value.push.remote,
                branch_to_remote: value
                    .push
                    .branch_to_remote
                    .into_iter()
                    .map(|(name, refname, remote_branch_name)| {
                        (name, refname.to_string(), remote_branch_name)
                    })
                    .collect(),
                branch_sha_updates: value.push.branch_sha_updates,
                review_sync: value.review_sync,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{push_needs_review_sync, with_restore_failure};

    #[test]
    fn a_refused_push_also_says_that_restoring_review_targets_failed() {
        let refusal = but_error::Context::new("The remote refused the push")
            .with_code(but_error::Code::PreconditionFailed);
        let err = with_restore_failure(
            anyhow::anyhow!("git failed").context(refusal),
            &anyhow::anyhow!("offline"),
        );
        let shown = err.downcast_ref::<but_error::Context>().unwrap();
        assert_eq!(
            (shown.code, shown.to_string().as_str()),
            (
                but_error::Code::PreconditionFailed,
                "The remote refused the push\n\n\
                 Additionally failed to restore review targets: offline"
            ),
            "clients show this message and nothing else of the error"
        );
    }

    #[test]
    fn no_op_push_does_not_request_review_synchronization() {
        let no_op = gitbutler_git::PushResult {
            remote: "origin".into(),
            branch_to_remote: Vec::new(),
            branch_sha_updates: Vec::new(),
        };
        assert!(!push_needs_review_sync(&no_op));

        let pushed = gitbutler_git::PushResult {
            remote: "origin".into(),
            branch_to_remote: vec![(
                "feature".into(),
                "refs/remotes/origin/feature"
                    .try_into()
                    .expect("valid remote reference"),
                "feature".into(),
            )],
            branch_sha_updates: Vec::new(),
        };
        assert!(push_needs_review_sync(&pushed));
    }
}

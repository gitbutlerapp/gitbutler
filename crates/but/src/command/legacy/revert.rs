use but_api::{
    WorkspaceState,
    json::{ChangeIdString, HexHash},
};
use but_core::{
    DryRun,
    sync::{RepoExclusive, RepoShared},
};
use but_ctx::Context;
use but_hunk_dependency::rejection::{branch_of_commit, branches_touching_paths};
use but_oplog::legacy::{OperationKind, SnapshotDetails};
use but_rebase::merge::ConflictErrorContext;
use but_workspace::{RefInfo, commit::revert_commits::NotInHistory};
use gix::{ObjectId, refs::FullNameRef};
use itertools::Itertools as _;
use serde::Serialize;

use crate::{
    CliError, CliResult, IdMap,
    args::revert::Platform,
    bad_input,
    command::legacy::{
        commit::{
            BranchNameTarget, CommitAtOperation, CommitOperation, CommitOperationTargetIsh,
            CommitRelativeToTarget, RouteCommitOperationError, refuse_switch_with_detached_head,
            route_commit_operation,
        },
        pick::resolve_source_commits,
    },
    id::{CommitId, CommitWithId},
    theme::{self, Paint as _, Theme},
    utils::{
        CliOutput, CliOutputHuman, IntermediateChannel, WriteWithUtils, change_source::InvokedFrom,
        merged_upstream::MergedUpstream, rejection::shell_quote,
    },
};

#[derive(Debug)]
pub struct RevertOutcome {
    sources: Vec<ObjectId>,
    new_commits: Vec<CommitId>,
    branch_name: Option<BranchNameTarget>,
    /// Those of `sources` that are on a branch in the workspace, which can be removed instead.
    not_landed: Vec<ObjectId>,
    /// If there is a conflict that reverting the newest of `sources` first may avoid.
    newest_first: bool,
}

impl CliOutputHuman for RevertOutcome {
    fn on_human(self, out: &mut dyn WriteWithUtils, _agent: bool, t: &Theme) -> anyhow::Result<()> {
        let Self {
            sources,
            new_commits,
            branch_name,
            not_landed,
            newest_first,
        } = self;

        // Each with its revert, as removing only the commit would leave a revert of nothing.
        let removable: Vec<_> = (sources.iter().zip(&new_commits))
            .filter(|(source, _)| not_landed.contains(source))
            .flat_map(|(source, revert)| [*source, revert.commit_id])
            .collect();
        let discard = format!("`but discard {}`", short_ids(&removable));
        let sources = sources.into_iter().map(theme::Commit).join(", ");
        let new_commits = new_commits.into_iter().map(theme::Commit).join(", ");
        match branch_name {
            Some(BranchNameTarget::New(branch_name)) => writeln!(
                out,
                "Reverted {sources} on new branch {} with {new_commits}",
                theme::Branch(branch_name),
            )?,
            Some(BranchNameTarget::Existing(branch_name)) => writeln!(
                out,
                "Reverted {sources} on branch {} with {new_commits}",
                theme::Branch(branch_name),
            )?,
            None => writeln!(out, "Reverted {sources} with {new_commits}")?,
        }

        if !not_landed.is_empty() {
            writeln!(
                out,
                "\n{} Commits that have not landed can be removed instead, with their reverts: {}",
                t.hint.paint("Hint:"),
                t.command_suggestion.paint(discard),
            )?;
        }
        if newest_first {
            writeln!(
                out,
                "\n{} If these commits change the same lines, revert the newest first. To start over, run {}",
                t.hint.paint("Hint:"),
                t.command_suggestion.paint("`but undo`"),
            )?;
        }

        Ok(())
    }
}

/// A commit that `but revert` reverted.
#[derive(Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RevertedCommitJson {
    /// The full hash of the commit that was reverted.
    source_commit_id: HexHash,
    /// The full hash of the new commit that reverts it.
    new_commit_id: HexHash,
    /// The change ID of the new commit.
    #[serde(skip_serializing_if = "Option::is_none")]
    new_change_id: Option<ChangeIdString>,
}

/// The output of `but revert --json`.
#[derive(Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RevertJson {
    /// The reverted commits, in the order they were reverted.
    commits: Vec<RevertedCommitJson>,
    /// The short name of the branch the revert created, absent when it went on an existing branch.
    #[serde(skip_serializing_if = "Option::is_none")]
    branch: Option<String>,
}

impl CliOutput for RevertOutcome {
    type Json = RevertJson;

    fn on_json(self) -> RevertJson {
        let Self {
            sources,
            new_commits,
            branch_name,
            not_landed: _,
            newest_first: _,
        } = self;

        RevertJson {
            commits: sources
                .into_iter()
                .zip(new_commits)
                .map(|(source, new)| RevertedCommitJson {
                    source_commit_id: source.into(),
                    new_commit_id: new.commit_id.into(),
                    new_change_id: new.change_id.map(Into::into),
                })
                .collect(),
            branch: match branch_name {
                Some(BranchNameTarget::New(branch_name)) => Some(branch_name.shorten().to_string()),
                Some(BranchNameTarget::Existing(_)) | None => None,
            },
        }
    }
}

pub fn revert(
    ctx: &mut Context,
    mut out: IntermediateChannel<'_>,
    args: Platform,
    invoked_from: &InvokedFrom,
) -> CliResult<(RevertOutcome, WorkspaceState)> {
    let mut guard = ctx.exclusive_worktree_access();
    let id_map = IdMap::new_from_context(ctx, guard.read_permission(), Some(invoked_from))?;
    let head_info = but_api::legacy::workspace::head_info(ctx)?;

    let revert_op = resolve(
        ctx,
        &head_info,
        &mut out,
        guard.read_permission(),
        &id_map,
        args,
        invoked_from,
    )?;

    let sources = revert_op.sources.clone();
    let target = match &revert_op.commit_op {
        CommitOperation::CommitAt(CommitAtOperation { target }) => Some(target.clone()),
        CommitOperation::CommitToNewBranch(_) => None,
    };
    run(ctx, guard.write_permission(), revert_op)
        .map_err(|err| explain_refusal(ctx, guard.read_permission(), &sources, target, err))
}

/// Say how to go on from `err`, which rolled back reverting `sources` at `target`.
fn explain_refusal(
    ctx: &Context,
    perm: &RepoShared,
    sources: &[ObjectId],
    target: Option<CommitRelativeToTarget>,
    err: anyhow::Error,
) -> CliError {
    // The failed operation may have consumed the workspace cache. Not being able to explain `err`
    // must never mask it.
    let Ok((repo, ws, _db)) = ctx
        .invalidate_workspace_cache()
        .and_then(|()| ctx.workspace_and_db_with_perm(perm))
    else {
        return err.into();
    };

    if let Some(ConflictErrorContext { paths }) = err.downcast_ref() {
        let target_branch = target.and_then(|target| match target {
            CommitRelativeToTarget::Commit { commit, .. } => {
                branch_of_commit(&ws, commit.commit_id, None)
            }
            CommitRelativeToTarget::BranchTip { name, .. }
            | CommitRelativeToTarget::BranchBucket { name, .. } => Some(name),
            CommitRelativeToTarget::DetachedWorktree { .. } => None,
        });
        let target_stack = target_branch
            .and_then(|name| ws.find_segment_and_stack_by_refname(name.as_ref()))
            .map(|(stack, _)| stack);
        let mut branches = branches_touching_paths(&repo, &ws, paths);
        branches.retain(|name| {
            target_stack.is_none_or(|stack| {
                (stack.segments.iter()).all(|segment| segment.ref_name() != Some(name.as_ref()))
            })
        });
        let names: Vec<_> = (branches.iter())
            .map(|name| name.shorten().to_string())
            .collect();
        let (conflicting, branch) = match names.as_slice() {
            [] => ("another branch".to_owned(), "<BRANCH>".into()),
            [name] => (format!("'{name}'"), shell_quote(name)),
            names => (
                names.iter().map(|name| format!("'{name}'")).join(" or "),
                "<BRANCH>".into(),
            ),
        };
        return bad_input(format!(
            "The revert conflicts with {conflicting} in the workspace, in {}",
            paths.iter().join(", ")
        ))
        .hint(format!(
            "Both can't be applied at once. Run `but unapply {branch}`, then revert again. With \
             `--branch {branch}` the revert goes on that branch instead, and lands only with it"
        ))
        .into();
    }

    if err.is::<NotInHistory>() {
        let are_in = |tip: Option<ObjectId>| {
            tip.is_some_and(|tip| {
                (sources.iter()).all(|id| repo.is_ancestor(*id, tip).unwrap_or(false))
            })
        };
        // Pulling doesn't help a branch based on older history than the rest of the workspace.
        if are_in(ws.highest_base()) {
            return CliError::from(err).hint("Use `--branch` to put the revert on a new branch");
        }
        if are_in(upstream_tip(&repo, &ws)) {
            return CliError::from(err)
                .hint("Run `but pull` to update the workspace, then revert again");
        }
    }
    err.into()
}

fn resolve(
    ctx: &Context,
    head_info: &RefInfo,
    out: &mut IntermediateChannel<'_>,
    perm: &RepoShared,
    id_map: &IdMap,
    args: Platform,
    invoked_from: &InvokedFrom,
) -> CliResult<RevertOperation> {
    let Platform {
        branch,
        above,
        below,
        sources,
        no_edit: _,
        allow_merged,
        switch,
        json: _,
    } = args;

    let sources = resolve_source_commits(&*ctx.repo.get()?, id_map, sources, "reverted")?;
    let merged = MergedUpstream::new(
        &*ctx.repo.get()?,
        &ctx.project_meta()?,
        head_info,
        allow_merged,
    );
    let not_landed: Vec<_> = (sources.iter().copied())
        .filter(|id| matches!(id_map.get_commit_by_id(*id), Ok(CommitWithId::Local(_))))
        // With `--allow-merged`, `merged` can't tell.
        .filter(|id| !allow_merged.allow_merged && !merged.contains_commit(*id))
        .collect();

    let target_ish = CommitOperationTargetIsh::resolve(branch, above, below)?;
    let (repo, ws, _db) = ctx.workspace_and_db_with_perm(perm)?;
    let commit_op = route_commit_operation(
        &repo,
        &ws,
        head_info,
        out,
        id_map,
        target_ish,
        || invoked_from.managed_source(id_map),
        &merged,
        switch,
    )
    .map_err(|err| match err {
        RouteCommitOperationError::NoStackToCommitTo => {
            bad_input("Found no stack to put the revert on").into()
        }
        RouteCommitOperationError::UnclearTargetCantPrompt => {
            let hint = if not_landed.is_empty() {
                "Use `--branch` to put it on a new branch, or `--branch <BRANCH>` to name one"
                    .to_owned()
            } else {
                format!(
                    "Commits that have not landed can be removed instead: `but discard {}`. \
                     To revert, use `--branch <BRANCH>`",
                    short_ids(&not_landed),
                )
            };
            bad_input("Unclear where to put the revert. Found more than one stack")
                .hint(hint)
                .into()
        }
        RouteCommitOperationError::BranchlessWorktree(err) => err.into(),
        RouteCommitOperationError::Other(cli_error) => cli_error,
    })?;

    Ok(RevertOperation {
        sources,
        not_landed,
        commit_op,
    })
}

fn upstream_tip(repo: &gix::Repository, ws: &but_graph::Workspace) -> Option<ObjectId> {
    let name = ws.graph.project_meta.remote_target_ref(repo).ok()??;
    let mut reference = repo.find_reference(&name).ok()?;
    reference.peel_to_id().ok().map(gix::Id::detach)
}

fn short_ids(commits: &[ObjectId]) -> String {
    commits.iter().map(|id| id.to_hex_with_len(7)).join(" ")
}

#[derive(Debug)]
pub struct RevertOperation {
    pub sources: Vec<ObjectId>,
    /// Those of `sources` that are on a branch in the workspace, which can be removed instead.
    pub not_landed: Vec<ObjectId>,
    pub commit_op: CommitOperation,
}

pub fn run(
    ctx: &mut Context,
    perm: &mut RepoExclusive,
    revert_op: RevertOperation,
) -> anyhow::Result<(RevertOutcome, WorkspaceState)> {
    let RevertOperation {
        sources,
        not_landed,
        mut commit_op,
    } = revert_op;

    if let (Some(name @ None), Some(source)) = (commit_op.new_branch_name(), sources.first()) {
        *name = Some(but_core::branch::unique_revert_refname(
            &*ctx.repo.get()?,
            *source,
        )?);
    }
    let new_branch = commit_op.name_new_branch(&*ctx.repo.get()?)?;
    // Named so undo deletes the new branch again.
    let snapshot_refs: Vec<&FullNameRef> = new_branch.iter().map(AsRef::as_ref).collect();
    if commit_op.switch() {
        refuse_switch_with_detached_head(&*ctx.repo.get()?)?;
    }
    let snapshot_details =
        SnapshotDetails::new(OperationKind::RevertCommit).with_count(sources.len());
    let ((new_commits, branch_name), ws) = but_transaction::with_transaction_with_perm(
        ctx,
        perm,
        snapshot_details,
        &snapshot_refs,
        DryRun::No,
        |mut tx| {
            let (relative_to, side, branch_name) = commit_op.create_target(&mut tx)?;
            let new_commits = tx.revert_commits(sources.iter().copied(), relative_to, side)?;
            Ok(but_transaction::Commit((new_commits, branch_name)))
        },
    )?;

    let repo = ctx.repo.get()?;
    let newest_first = (ws.conflicted_commits.iter())
        .any(|(id, _)| new_commits.iter().any(|commit| commit.id == *id))
        && (sources.iter().tuple_combinations())
            .any(|(first, second)| repo.is_ancestor(*first, *second).unwrap_or(false));

    Ok((
        RevertOutcome {
            sources,
            new_commits: new_commits.into_iter().map(Into::into).collect(),
            branch_name,
            not_landed,
            newest_first,
        },
        ws,
    ))
}

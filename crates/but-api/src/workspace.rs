use std::{
    collections::HashSet,
    time::{SystemTime, UNIX_EPOCH},
};

use crate::WorkspaceState;
use anyhow::Context as _;
use bstr::{BString, ByteSlice};
use but_api_macros::but_api;
use but_core::{
    DryRun, RefMetadata,
    commit::SignCommit,
    extract_remote_name_and_short_name,
    sync::{RepoExclusive, RepoShared},
};
use but_error::AnyhowContextExt as _;
use but_forge::ForgeReview;
use but_oplog::legacy::{OperationKind, SnapshotDetails};
use but_rebase::graph_rebase::mutate::RelativeTo;
use but_serde::BStringForFrontend;
use but_workspace::{
    BottomUpdate, BottomUpdateKind, IntegrateUpstreamOutcome, ReviewIntegrationHint,
};
use nonempty::NonEmpty;
use tracing::{instrument, warn};

/// Result of restoring the previously applied branches into the workspace.
#[derive(Debug, Clone)]
pub struct WorkspaceRecreateResult {
    /// Workspace state after recreation, or the unchanged state for a no-op.
    pub workspace: WorkspaceState,
    /// Previously applied stack heads that could not be reapplied due to conflicts.
    pub conflicting_stacks: Vec<gix::refs::FullName>,
    /// Whether the repository was already on a managed workspace and nothing was changed.
    pub already_on_workspace: bool,
}

/// Recreate an existing workspace by applying all previously applied branches, under
/// caller-held exclusive access, recording one undo snapshot.
///
/// This incorporates changes made in single-branch mode. The current branch is included
/// unless it is the target or its local tracking branch. Conflicting stacks remain unapplied
/// and are returned as partial success. Already being on the workspace is a no-op, and then
/// no snapshot is prepared.
///
/// The workspace reference must already exist. This does not initialize a new workspace.
pub fn workspace_recreate_with_perm(
    ctx: &mut but_ctx::Context,
    perm: &mut RepoExclusive,
) -> anyhow::Result<WorkspaceRecreateResult> {
    let already_on_workspace = {
        let (repo, ws, _db) = ctx.workspace_and_db_with_perm(perm.read_permission())?;
        match &ws.kind {
            but_graph::workspace::WorkspaceKind::Managed { .. }
            | but_graph::workspace::WorkspaceKind::ManagedMissingWorkspaceCommit { .. } => true,
            but_graph::workspace::WorkspaceKind::AdHoc => {
                anyhow::ensure!(
                    repo.try_find_reference(but_core::WORKSPACE_REF_NAME)?
                        .is_some(),
                    "Cannot recreate a workspace without an existing workspace reference"
                );
                false
            }
        }
    };

    let maybe_oplog_entry = if already_on_workspace {
        None
    } else {
        but_oplog::UnmaterializedOplogSnapshot::from_details_with_perm(
            ctx,
            SnapshotDetails::new(OperationKind::SwitchToWorkspace),
            perm.read_permission(),
            DryRun::No,
        )
    };

    let conflicting_stacks = if already_on_workspace {
        Vec::new()
    } else {
        let mut meta = ctx.meta()?;
        let (repo, mut ws, mut db) = ctx.workspace_mut_and_db_mut_with_perm(perm)?;

        // The branches of each saved stack that still exist, tip first.
        let previously_applied_stacks: Vec<NonEmpty<gix::refs::FullName>> = {
            let workspace_ref: gix::refs::FullName = but_core::WORKSPACE_REF_NAME.try_into()?;
            let workspace_meta = meta.workspace(workspace_ref.as_ref())?;
            let mut existing_stacks = Vec::new();
            for stack in workspace_meta.stacks(but_core::ref_metadata::StackKind::Applied) {
                // A deleted tip must not hide surviving lower branches in the saved stack.
                // Only absence is recoverable; propagate reference lookup errors.
                let mut existing_branches = Vec::new();
                for branch in stack.branches.iter().filter(|branch| !branch.archived) {
                    if repo.try_find_reference(branch.ref_name.as_ref())?.is_some() {
                        existing_branches.push(branch.ref_name.clone());
                    }
                }
                existing_stacks.extend(NonEmpty::from_vec(existing_branches));
            }
            existing_stacks
        };

        // Reapply the saved stacks in metadata order. If it fails due to conflict or overlap,
        // remove the offending stack and try again.
        let mut stacks = previously_applied_stacks;
        let mut conflicting_stacks = Vec::new();
        loop {
            let editor =
                but_rebase::graph_rebase::Editor::create(&mut ws, &mut meta, &repo, &mut db)?;
            let (index, err) = match switch_to_workspace_with_stacks(editor, &stacks)? {
                Ok(rebase) => {
                    rebase.materialize(Default::default())?;
                    break;
                }
                Err(failed_stack) => failed_stack,
            };
            let stack = stacks.remove(index);
            if err
                .downcast_ref::<but_rebase::merge::ConflictErrorContext>()
                .is_some()
            {
                conflicting_stacks.push(stack.head);
            } else if err
                .downcast_ref::<but_workspace::branch::apply::OverlapErrorContext>()
                .is_some()
            {
                // A stack that shares commits with another one is usually already in the
                // workspace through it.
                warn!("Not reapplying an overlapping stack: {err:#}");
            } else {
                return Err(err);
            }
        }

        conflicting_stacks
    };

    if let Some(snapshot) = maybe_oplog_entry {
        _ = snapshot.commit(ctx, perm);
    }

    if !already_on_workspace {
        ctx.reload_repo_and_invalidate_workspace(perm)?;
    }
    let mut meta = ctx.meta()?;
    let (repo, ws, mut db) = ctx.workspace_mut_and_db_mut_with_perm(perm)?;
    let workspace = WorkspaceState::from_workspace_with_db(
        &ws,
        &mut meta,
        &repo,
        Default::default(),
        Vec::new(),
        &mut db,
    )?;
    Ok(WorkspaceRecreateResult {
        workspace,
        conflicting_stacks,
        already_on_workspace,
    })
}

/// Put a workspace commit on top of `HEAD` and check it out, then apply `stacks`, each given
/// tip first, to it.
///
/// If a stack can't be applied, its index in `stacks` is returned with the error, which carries a
/// [`but_rebase::merge::ConflictErrorContext`] if it conflicts with the stacks before it, and a
/// [`but_workspace::branch::apply::OverlapErrorContext`] if it shares commits with them.
fn switch_to_workspace_with_stacks<'ws, 'meta, M: RefMetadata>(
    editor: but_rebase::graph_rebase::Editor<'ws, 'meta, M>,
    stacks: &[NonEmpty<gix::refs::FullName>],
) -> anyhow::Result<
    Result<but_rebase::graph_rebase::SuccessfulRebase<'ws, 'meta, M>, (usize, anyhow::Error)>,
> {
    let (mut rebase, _) = but_workspace::editor_workspace::switch_to_workspace(editor)?;
    for (order, stack) in stacks.iter().enumerate() {
        rebase = match but_workspace::branch::apply_stack(
            rebase.into_editor(),
            stack.head.as_ref(),
            order,
        ) {
            Ok(outcome) => outcome.rebase,
            Err(err) => return Ok(Err((order, err))),
        };
    }
    let mut editor = rebase.into_editor();
    if let Some(target) = editor.target_selector() {
        for NonEmpty {
            head: tip,
            tail: lower_branches,
        } in stacks
        {
            for lower_branch in lower_branches {
                stack_lower_branch(&mut editor, target, tip.as_ref(), lower_branch.as_ref())?;
            }
        }
    }
    Ok(Ok(editor.rebase()?))
}

/// If `lower_branch` points to a commit in the lane of `tip` and is not already in a lane, move it
/// into the lane.
fn stack_lower_branch<M: RefMetadata>(
    editor: &mut but_rebase::graph_rebase::Editor<'_, '_, M>,
    target: but_rebase::graph_rebase::Selector,
    tip: &gix::refs::FullNameRef,
    lower_branch: &gix::refs::FullNameRef,
) -> anyhow::Result<()> {
    let Some(lower) = editor.try_select_reference(lower_branch) else {
        return Ok(());
    };
    // Must not already be in a lane.
    if !editor.direct_children(lower)?.is_empty() {
        return Ok(());
    }
    let [(commit, _)] = editor.direct_parents(lower)?[..] else {
        return Ok(());
    };
    // Find the other end of the edge that we must break (the child's commit).
    let mut step = editor.select_reference(tip)?;
    let child_of_commit = loop {
        if step == target {
            return Ok(());
        }
        let Some((parent, _)) = editor
            .direct_parents(step)?
            .into_iter()
            .min_by_key(|(_, order)| *order)
        else {
            return Ok(());
        };
        if parent == commit {
            break step;
        }
        step = parent;
    };
    for order in editor.remove_edges(child_of_commit, commit)? {
        editor.add_edge(child_of_commit, lower, order)?;
    }
    Ok(())
}

/// The persisted status of fetches performed through [`workspace_fetch_from_remotes()`].
#[derive(Debug, Clone, Default, serde::Serialize)]
#[cfg_attr(feature = "export-schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceFetchStatus {
    /// When the most recent fetch attempt finished, in milliseconds since the Unix epoch.
    pub last_attempted_ms: Option<u64>,
    /// When the most recent successful fetch finished, in milliseconds since the Unix epoch.
    /// Partial successes count; see [`workspace_fetch_from_remotes()`].
    pub last_successful_ms: Option<u64>,
    /// The per-remote errors produced by the most recent attempt, or `None` if every remote
    /// fetched successfully.
    pub last_error: Option<String>,
}

#[cfg(feature = "export-schema")]
but_schemars::register_sdk_type!(WorkspaceFetchStatus);

impl TryFrom<but_db::FetchStatus> for WorkspaceFetchStatus {
    type Error = std::num::TryFromIntError;

    fn try_from(value: but_db::FetchStatus) -> Result<Self, Self::Error> {
        Ok(Self {
            last_attempted_ms: Some(value.last_attempted_ms.try_into()?),
            last_successful_ms: value
                .last_successful_ms
                .map(TryInto::try_into)
                .transpose()?,
            last_error: value.last_error,
        })
    }
}

/// Fetch the configured remotes and persist the outcome for [`workspace_fetch_status()`]. With the
/// `"auto"` action, for a fetch that nobody asked for, only the ones in use: the target branch's
/// remote, the push remote and those that local branches track.
///
/// Fetching continues after an individual remote fails so every one of them gets an attempt.
/// Failures of remotes the workspace does not depend on are tolerated: the call fails only when
/// the target branch's remote or the configured push remote failed (or when no target is
/// configured to judge by), so an unreachable unrelated remote (an old fork, a deleted mirror)
/// does not block syncing. Every fetched remote's error is still persisted on the fetch status.
/// Credential prompts are associated with `action`, which defaults to `"unknown"`.
///
/// The network fetch runs without any repository lock so other operations stay responsive while
/// remotes are contacted; exclusive access is only acquired afterwards for the bookkeeping that
/// reacts to updated remote refs. Within this process, overlapping fetch calls for the same
/// repository serialize among themselves so concurrent `git fetch` runs cannot trip over Git's
/// per-ref locks; fetches from other processes are not affected.
#[but_api]
#[instrument(skip_all, err(Debug))]
pub fn workspace_fetch_from_remotes(
    ctx: &mut but_ctx::Context,
    action: Option<String>,
) -> anyhow::Result<()> {
    let askpass_action = Some(action.unwrap_or_else(|| "unknown".to_owned()));
    // `Ok(Some(errors))` is a partial success: the remotes the workspace depends on fetched
    // fine while unrelated ones failed, so the operation succeeds but the errors are kept for
    // the status.
    let fetch_result: anyhow::Result<Option<String>> = (|| {
        let repo_path = ctx.workdir_or_gitdir()?;
        let (remotes, depended_remotes) = {
            let repo = ctx.repo.get()?;
            (
                remotes_to_contact(&repo, askpass_action.as_deref())?,
                depended_remotes(&repo),
            )
        };
        // Overlapping `git fetch` runs of the same repository can fail on Git's per-ref locks,
        // so fetches wait for each other while other operations stay unblocked.
        let repo_fetch_lock = fetch_lock(&ctx.gitdir);
        let _fetch_guard = repo_fetch_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let failures = remotes
            .iter()
            .filter_map(|remote| {
                gitbutler_git::fetch_with_askpass(&repo_path, remote, askpass_action.clone())
                    .err()
                    .map(|err| (remote, err))
            })
            .collect::<Vec<_>>();

        if failures.is_empty() {
            return Ok(None);
        }
        // Without a target to judge by, every failure fails the operation.
        let depended_failed = match &depended_remotes {
            Some(depended) => failures
                .iter()
                .any(|(remote, _)| depended.contains(*remote)),
            None => true,
        };
        if !depended_failed {
            let ignored = failures
                .iter()
                .map(|(remote, err)| format!("{remote}: {err:#}"))
                .collect::<Vec<_>>()
                .join("\n");
            warn!("fetch succeeded for all depended-on remotes, ignoring failures: {ignored}");
            return Ok(Some(ignored));
        }

        // Keep the failure's own error context (e.g. the `ProjectGitAuth` code and its
        // user-facing message) intact whenever possible: return a single failure as-is, and
        // reapply the first failure's code when several failures collapse into one message.
        Err(if failures.len() == 1 {
            let (remote, err) = failures.into_iter().next().expect("length checked above");
            err.context(format!("fetching remote `{remote}` failed"))
        } else {
            let code = failures
                .iter()
                .find_map(|(_, err)| err.custom_context().map(|ctx| ctx.code));
            let joined = failures
                .iter()
                .map(|(remote, err)| format!("{remote}: {err}"))
                .collect::<Vec<_>>()
                .join("\n");
            let err = anyhow::anyhow!(joined);
            match code {
                Some(code) => err.context(code),
                None => err,
            }
        })
    })();

    let attempted_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|err| anyhow::anyhow!("system clock is before the Unix epoch: {err}"))?
        .as_millis()
        .try_into()
        .map_err(|err| anyhow::anyhow!("fetch timestamp does not fit in the database: {err}"))?;
    let _guard = ctx.exclusive_worktree_access();
    match &fetch_result {
        Ok(ignored_errors) => ctx
            .db
            .get_cache_mut()?
            .fetch_status_mut()
            .record_success(attempted_ms, ignored_errors.as_deref())?,
        Err(err) => ctx
            .db
            .get_cache_mut()?
            .fetch_status_mut()
            .record_failure(attempted_ms, &format!("{err:#}"))?,
    }

    // A partial failure may still have updated some remote refs.
    ctx.invalidate_workspace_cache()?;
    move_unrelated_cutoff_to_upstream(ctx);
    prune_missing_branch_stack_order(ctx)?;
    fetch_result.map(|_| ())
}

/// Delete the remote-tracking refs whose branches the remotes no longer have, as an update does
/// once it has rebased, so branches merged and deleted on the forge stop showing as pushed.
/// Every remote gets an attempt, and the first failure is returned. Like
/// [`workspace_fetch_from_remotes()`], it holds no repository lock while the remotes are contacted.
pub fn workspace_prune_remotes(
    ctx: &mut but_ctx::Context,
    action: Option<String>,
) -> anyhow::Result<()> {
    let repo_path = ctx.workdir_or_gitdir()?;
    let remotes = remotes_to_contact(&*ctx.repo.get()?, action.as_deref())?;
    let repo_fetch_lock = fetch_lock(&ctx.gitdir);
    let pruned = {
        let _fetch_guard = repo_fetch_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        remotes
            .iter()
            .map(|remote| {
                gitbutler_git::prune_with_askpass(&repo_path, remote, action.clone())
                    .with_context(|| format!("pruning remote `{remote}` failed"))
            })
            .collect::<Vec<_>>()
    };
    let _guard = ctx.exclusive_worktree_access();
    ctx.invalidate_workspace_cache()?;
    pruned.into_iter().collect()
}

/// The configured remotes the workspace depends on: the target branch's, plus the push remote when
/// it differs, as its remote-tracking refs drive push status. `None` without a target, or if the
/// target's remote isn't configured (stale metadata), as it was never fetched and can't vouch for
/// anything.
///
/// The same policy lives in `legacy::virtual_branches::fetch_from_remotes`, which doesn't consider
/// the push remote; keep them aligned until the legacy path dies.
fn depended_remotes(repo: &gix::Repository) -> Option<Vec<String>> {
    let remote_names = repo.remote_names();
    let is_configured = |remote: &String| remote_names.iter().any(|name| *name == remote.as_str());
    let meta = but_core::ref_metadata::ProjectMeta::resolve(repo).ok()?;
    let target_ref = meta.remote_target_ref(repo).ok().flatten()?;
    let (target, _branch) = extract_remote_name_and_short_name(target_ref.as_ref(), &remote_names)?;
    let push = (meta.push_remote).filter(|push| is_configured(push) && *push != target);
    is_configured(&target).then(|| std::iter::once(target).chain(push).collect())
}

/// The configured remotes to contact for `action`.
///
/// `"auto"`, which nobody asked for, stays with the ones in use: the target's, the push remote and
/// those that local branches track. Another one, like a work machine or an old fork, could ask for
/// credentials out of nowhere. With none in use, as before a first fetch, it's as for the others.
///
/// Any other action contacts them all. Those with `remote.<name>.skipFetchAll` set are left out as
/// `git fetch --all` does, except for the target's and the push remote, and when asked for, those
/// that local branches track, as a forced push relies on seeing what's there.
pub(crate) fn remotes_to_contact(
    repo: &gix::Repository,
    action: Option<&str>,
) -> anyhow::Result<Vec<String>> {
    let push_remote = but_core::ref_metadata::ProjectMeta::resolve(repo)
        .ok()
        .and_then(|meta| meta.push_remote);
    let needed: Vec<String> = (depended_remotes(repo).into_iter().flatten())
        .chain(push_remote)
        .collect();
    let tracked: HashSet<BString> = (repo.references()?.local_branches()?)
        .filter_map(Result::ok)
        .filter_map(|branch| {
            repo.branch_remote_name(branch.name().shorten(), gix::remote::Direction::Fetch)
        })
        .collect();
    let is_tracked = |remote: &String| tracked.contains(remote.as_bytes().as_bstr());

    let config = repo.config_snapshot();
    let is_skipped = |remote: &String| {
        config.boolean(format!("remote.{remote}.skipFetchAll").as_str()) == Some(true)
    };
    let mut remotes = (repo.remote_names().iter())
        .map(|name| name.to_str().map(str::to_owned))
        .collect::<Result<Vec<_>, _>>()?;
    let only_used =
        action == Some("auto") && (remotes.iter()).any(|r| needed.contains(r) || is_tracked(r));
    remotes.retain(|remote| {
        needed.contains(remote)
            || match only_used {
                true => is_tracked(remote) && !is_skipped(remote),
                false => is_tracked(remote) || !is_skipped(remote),
            }
    });
    Ok(remotes)
}

/// Return the in-process lock that serializes network fetches for the repository at `gitdir`,
/// so overlapping fetches wait for each other without blocking other repository operations.
fn fetch_lock(gitdir: &std::path::Path) -> std::sync::Arc<std::sync::Mutex<()>> {
    static FETCH_LOCKS: std::sync::Mutex<
        std::collections::BTreeMap<std::path::PathBuf, std::sync::Arc<std::sync::Mutex<()>>>,
    > = std::sync::Mutex::new(std::collections::BTreeMap::new());
    let mut map = FETCH_LOCKS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    std::sync::Arc::clone(map.entry(gitdir.to_owned()).or_default())
}

/// Move the cutoff to the tip of the target's upstream if the two never shared a commit, so that
/// the local commits beneath it are in the workspace's lanes, and an update rebases them.
///
/// The first commit in a clone of an empty repository is its cutoff while nothing is upstream, but
/// someone else's first commit can get there instead. An update refuses such a cutoff, so failing
/// to move it doesn't have to fail the fetch.
pub(crate) fn move_unrelated_cutoff_to_upstream(ctx: &but_ctx::Context) {
    let moved = (|| {
        let mut project_meta = ctx.project_meta()?;
        {
            let repo = ctx.repo.get()?;
            let upstream = project_meta.remote_target_ref(&repo)?;
            let (Some(cutoff), Some(upstream)) = (project_meta.target_commit_id, upstream) else {
                return Ok(());
            };
            let Some(mut upstream) = repo.try_find_reference(upstream.as_ref())? else {
                return Ok(());
            };
            if !but_workspace::never_shared_history(&repo, cutoff, upstream.name())? {
                return Ok(());
            }
            project_meta.target_commit_id = Some(upstream.peel_to_commit()?.id);
        }
        ctx.set_project_meta(project_meta)
    })();
    if let Err(err) = moved {
        warn!(?err, "could not move the cutoff to the target's upstream");
    }
}

/// Reconcile branch-order metadata against the current local branch refs, unless one of them can't
/// be read, as that one isn't missing.
pub(crate) fn prune_missing_branch_stack_order(ctx: &but_ctx::Context) -> anyhow::Result<()> {
    let local_branch_refs = {
        let repo = ctx.repo.get()?;
        repo.references()?
            .prefixed("refs/heads/")?
            .map(|reference| reference.map(|reference| reference.name().to_owned()))
            .collect::<Result<Vec<_>, _>>()
    };
    let Ok(local_branch_refs) = local_branch_refs else {
        return Ok(());
    };
    ctx.meta()?
        .remove_missing_branch_stack_order_references(&local_branch_refs)?;
    Ok(())
}

/// Return the persisted status of fetches performed through
/// [`workspace_fetch_from_remotes()`].
///
/// A project that hasn't used the workspace fetch API returns an empty status. Legacy fetch state
/// is intentionally not imported.
#[but_api]
#[instrument(skip_all, err(Debug))]
pub fn workspace_fetch_status(ctx: &but_ctx::Context) -> anyhow::Result<WorkspaceFetchStatus> {
    ctx.db
        .get_cache()?
        .fetch_status()
        .get()?
        .map(TryInto::try_into)
        .transpose()
        .map(Option::unwrap_or_default)
        .map_err(Into::into)
}

/// Return the current detailed graph workspace for the frontend.
///
/// This is a read-only projection of the current workspace graph. It does not
/// mutate the cached [`WorkspaceState`] returned by mutation APIs.
#[but_api]
#[instrument(skip_all, err(Debug))]
pub fn get_workspace(
    ctx: &but_ctx::Context,
    perm: &RepoShared,
) -> anyhow::Result<but_workspace::ui::workspace::DetailedGraphWorkspace> {
    let mut meta = ctx.meta()?;
    let (repo, workspace, mut db) = ctx.workspace_and_db_mut_with_perm(perm)?;
    let mut workspace = workspace.clone();
    but_workspace::workspace::detailed_graph_workspace(&mut workspace, &mut meta, &repo, &mut db)
        .map(Into::into)
}

/// Make `target_ref` the project's default target without applying branches or entering
/// managed workspace mode.
///
/// This acquires exclusive worktree access from `ctx` before updating project metadata.
/// See [`but_workspace::init::set_target_ref_and_init_project()`] for details. The target is always
/// validated against `HEAD`; an unreachable stored target commit is replaced by their merge-base.
/// An omitted `push_remote` preserves its current value. It deliberately records no oplog snapshot
/// because only project metadata and the target's upstream configuration change, not repository state.
#[but_api]
#[instrument(err(Debug))]
pub fn set_target_ref_and_init_project(
    ctx: &mut but_ctx::Context,
    target_ref: &gix::refs::FullNameRef,
    push_remote: Option<String>,
) -> anyhow::Result<()> {
    let mut guard = ctx.exclusive_worktree_access();
    {
        let repo = ctx.repo.get()?;
        let target_ref = but_core::ref_metadata::LocalRefName::new(target_ref.to_owned())?;
        but_workspace::init::set_target_ref_and_init_project(&repo, &target_ref, push_remote)?;
    }
    // The target may now track a remote branch, which the cached repository sees once reloaded.
    ctx.reload_repo_and_invalidate_workspace(guard.write_permission())?;
    drop(guard);
    Ok(())
}

/// Set the remote used to publish branches without changing the default target.
///
/// This acquires exclusive repository access, updates project metadata through
/// [`but_workspace::init::set_push_remote()`], and invalidates the cached workspace projection.
#[but_api]
#[instrument(err(Debug))]
pub fn set_push_remote(ctx: &mut but_ctx::Context, push_remote: String) -> anyhow::Result<()> {
    let guard = ctx.exclusive_worktree_access();
    {
        let repo = ctx.repo.get()?;
        but_workspace::init::set_push_remote(&repo, push_remote)?;
    }
    ctx.invalidate_workspace_cache()?;
    drop(guard);
    Ok(())
}

/// Mark the conflicted uncommitted files at the worktree-relative `paths` as resolved,
/// taking the current worktree content (or the file's absence) as the resolution.
///
/// For lower-level details, see [`but_workspace::resolve_worktree_conflicts()`].
#[but_api]
#[instrument(err(Debug))]
pub fn resolve_worktree_conflicts(
    ctx: &mut but_ctx::Context,
    paths: Vec<BString>,
) -> anyhow::Result<()> {
    let mut guard = ctx.exclusive_worktree_access();
    resolve_worktree_conflicts_with_perm(ctx, paths, guard.write_permission())
}

/// Mark conflicts resolved under caller-held exclusive access, recording one undo snapshot.
///
/// See [`resolve_worktree_conflicts()`] for behavior.
pub fn resolve_worktree_conflicts_with_perm(
    ctx: &mut but_ctx::Context,
    paths: Vec<BString>,
    perm: &mut RepoExclusive,
) -> anyhow::Result<()> {
    if paths.is_empty() {
        return Ok(());
    }
    let maybe_oplog_entry = but_oplog::UnmaterializedOplogSnapshot::from_details_with_perm(
        ctx,
        SnapshotDetails::new(OperationKind::ResolveConflicts),
        perm.read_permission(),
        DryRun::No,
    );
    but_workspace::resolve_worktree_conflicts(&*ctx.repo.get()?, paths)?;
    if let Some(snapshot) = maybe_oplog_entry {
        snapshot.commit(ctx, perm).ok();
    }
    Ok(())
}

#[derive(Debug, Clone)]
pub struct WorkspaceIntegrateUpstreamOutcome {
    /// The post-operation or preview workspace state.
    pub workspace_state: WorkspaceState,
    /// The updated default target-commit page, or `None` for a dry run or a failed page read.
    pub target_commits: Option<crate::target_commits::TargetCommitPage>,
    /// Dirty worktree paths that would conflict when applied onto the resulting workspace head.
    pub worktree_conflicts: Vec<BStringForFrontend>,
}

pub mod json {
    use but_serde::BStringForFrontend;
    use serde::{Deserialize, Serialize};

    /// JSON transport type returned by workspace recreation.
    #[derive(Debug, Serialize)]
    #[cfg_attr(feature = "export-schema", derive(schemars::JsonSchema))]
    #[serde(rename_all = "camelCase")]
    pub struct WorkspaceRecreateResult {
        /// Workspace state after recreation, or the unchanged state for a no-op.
        pub workspace: crate::json::WorkspaceState,
        /// Previously applied stack heads that could not be reapplied due to conflicts.
        pub conflicting_stacks: Vec<but_workspace::ui::ref_info::BranchReference>,
        /// Whether the repository was already on a managed workspace and nothing was changed.
        pub already_on_workspace: bool,
    }

    #[cfg(feature = "export-schema")]
    but_schemars::register_sdk_type!(WorkspaceRecreateResult);

    impl TryFrom<super::WorkspaceRecreateResult> for WorkspaceRecreateResult {
        type Error = anyhow::Error;

        fn try_from(
            value: super::WorkspaceRecreateResult,
        ) -> Result<WorkspaceRecreateResult, anyhow::Error> {
            Ok(WorkspaceRecreateResult {
                workspace: value.workspace.try_into()?,
                conflicting_stacks: value
                    .conflicting_stacks
                    .into_iter()
                    .map(Into::into)
                    .collect(),
                already_on_workspace: value.already_on_workspace,
            })
        }
    }

    /// JSON transport type for how a stack bottom should be updated.
    #[derive(Debug, Clone, Copy, Serialize, Deserialize)]
    #[cfg_attr(feature = "export-schema", derive(schemars::JsonSchema))]
    #[serde(rename_all = "camelCase")]
    pub enum BottomUpdateKind {
        /// Rebase the selected bottom-most commit onto the target branch.
        Rebase,
        /// Create a merge commit at the top of the selected stack.
        Merge,
    }

    #[cfg(feature = "export-schema")]
    but_schemars::register_sdk_type!(BottomUpdateKind);

    impl From<BottomUpdateKind> for but_workspace::BottomUpdateKind {
        fn from(value: BottomUpdateKind) -> Self {
            match value {
                BottomUpdateKind::Rebase => Self::Rebase,
                BottomUpdateKind::Merge => Self::Merge,
            }
        }
    }

    /// JSON transport type describing one stack bottom to update.
    #[derive(Debug, Clone, Serialize, Deserialize)]
    #[cfg_attr(feature = "export-schema", derive(schemars::JsonSchema))]
    #[serde(rename_all = "camelCase")]
    pub struct BottomUpdate {
        /// How the selected stack bottom should be updated.
        pub kind: BottomUpdateKind,
        /// The bottom-most commit or empty bottom reference to update.
        pub selector: crate::commit::json::RelativeTo,
    }

    #[cfg(feature = "export-schema")]
    but_schemars::register_sdk_type!(BottomUpdate);

    impl From<BottomUpdate> for but_workspace::BottomUpdate {
        fn from(value: BottomUpdate) -> Self {
            let BottomUpdate { kind, selector } = value;
            Self {
                kind: kind.into(),
                selector: selector.into(),
            }
        }
    }

    /// JSON transport type returned by upstream integration.
    #[derive(Debug, Serialize)]
    #[cfg_attr(feature = "export-schema", derive(schemars::JsonSchema))]
    #[serde(rename_all = "camelCase")]
    pub struct WorkspaceIntegrateUpstreamOutcome {
        /// The post-operation or preview workspace state.
        pub workspace_state: crate::json::WorkspaceState,
        /// The updated default target-commit page, or `None` for a dry run or a failed page read.
        pub target_commits: Option<crate::target_commits::TargetCommitPage>,
        /// Dirty worktree paths that would conflict when applied onto the resulting workspace head.
        #[cfg_attr(feature = "export-schema", schemars(with = "Vec<String>"))]
        pub worktree_conflicts: Vec<BStringForFrontend>,
    }

    #[cfg(feature = "export-schema")]
    but_schemars::register_sdk_type!(WorkspaceIntegrateUpstreamOutcome);

    impl TryFrom<super::WorkspaceIntegrateUpstreamOutcome> for WorkspaceIntegrateUpstreamOutcome {
        type Error = anyhow::Error;

        fn try_from(value: super::WorkspaceIntegrateUpstreamOutcome) -> Result<Self, Self::Error> {
            Ok(Self {
                workspace_state: value.workspace_state.try_into()?,
                target_commits: value.target_commits,
                worktree_conflicts: value.worktree_conflicts,
            })
        }
    }
}

/// Build one rebase update for the bottom of each of `lanes`, which must rest on the target.
pub fn rebase_lane_bottoms<'a>(
    lanes: impl IntoIterator<Item = but_workspace::ref_info::Lane<'a>>,
) -> Vec<BottomUpdate> {
    lanes
        .into_iter()
        .filter_map(|lane| {
            let segment = lane.segments.last()?;
            let selector = match segment.commits.last() {
                Some(commit) => RelativeTo::Commit(commit.id),
                None => RelativeTo::Reference(segment.ref_info.as_ref()?.ref_name.clone()),
            };
            Some(BottomUpdate {
                kind: BottomUpdateKind::Rebase,
                selector,
            })
        })
        .collect()
}

/// What an update from the target rebases onto it, as `but pull --update` picks it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateScope {
    /// The workspace and the worktrees, as `but pull` does.
    All,
    /// The stacks, with the linked worktrees resting on them, as they move with them, and the
    /// target's own branch when it's checked out with no commits of its own.
    Workspace,
    /// The linked worktrees on the target's history with work of their own.
    Worktrees,
}

impl UpdateScope {
    pub fn workspace(self) -> bool {
        matches!(self, UpdateScope::All | UpdateScope::Workspace)
    }

    /// Whether it updates the linked worktrees resting on the target.
    pub fn worktrees(self) -> bool {
        matches!(self, UpdateScope::All | UpdateScope::Worktrees)
    }
}

/// The lanes of `head_info` resting on the target that `scope` selects for rebasing.
pub fn selected_lanes(
    head_info: &but_workspace::RefInfo,
    scope: UpdateScope,
) -> Vec<but_workspace::ref_info::Lane<'_>> {
    let stacks = (head_info.stacks.iter())
        .filter(|_| scope.workspace())
        .map(but_workspace::branch::Stack::lane);
    let worktrees = (head_info.worktrees.iter())
        .filter(|worktree| scope.worktrees() && worktree.rebasable_base().is_some())
        .map(but_workspace::worktrees::WorktreeInfo::lane);
    stacks.chain(worktrees).collect()
}

/// Whether updating what `scope` selects onto `target_tip` would change anything. The workspace
/// would when `target_commit`, the stored one, isn't the tip, the local target can fast-forward to
/// it, or `HEAD` is behind it. The worktrees would when one the update rebases is behind it.
pub fn is_behind_target(
    repo: &gix::Repository,
    head_info: &but_workspace::RefInfo,
    scope: UpdateScope,
    target_tip: gix::ObjectId,
    target_commit: gix::ObjectId,
) -> anyhow::Result<bool> {
    Ok(
        (scope.workspace() && head_info.workspace_behind(repo, target_tip, target_commit)?)
            || (scope.worktrees() && !head_info.worktrees_behind(repo, target_tip)?.is_empty()),
    )
}

/// The name of the target branch within its remote, like `main` for `refs/remotes/origin/main`.
/// A target without upstream uses its local name, which is what pushing it creates.
///
/// Errors if no target is set, or if the upstream's remote cannot be determined.
pub fn remote_target_short_name(
    project_meta: &but_core::ref_metadata::ProjectMeta,
    repo: &gix::Repository,
) -> anyhow::Result<String> {
    let Some(target_ref) = project_meta.remote_target_ref(repo)? else {
        return Ok(project_meta.target_ref_or_err()?.shorten().to_string());
    };
    but_core::extract_remote_name_and_short_name(target_ref.as_ref(), &repo.remote_names())
        .map(|(_remote_name, short_name)| short_name.to_string())
        .with_context(|| format!("failed to determine remote for branch {target_ref}"))
}

fn review_integration_hints_from_reviews(
    target_branch_name: &str,
    incoming_commit_ids: &HashSet<String>,
    reviews: impl IntoIterator<Item = ForgeReview>,
) -> Vec<ReviewIntegrationHint> {
    let mut seen = HashSet::new();

    reviews
        .into_iter()
        .filter(|review| {
            review.is_merged()
                && review.target_branch == target_branch_name
                && review
                    .integration_commit_shas
                    .iter()
                    .any(|sha| incoming_commit_ids.contains(sha))
        })
        .filter_map(|review| {
            Some((
                gix::ObjectId::from_hex(review.sha.as_bytes()).ok()?,
                review.source_branch,
            ))
        })
        .filter(|hint| seen.insert(hint.clone()))
        .map(
            |(head_commit_at_merge, source_branch)| ReviewIntegrationHint {
                head_commit_at_merge,
                source_branch,
            },
        )
        .collect()
}

fn forge_review_integration_hints(
    workspace: &but_graph::Workspace,
    project_meta: &but_core::ref_metadata::ProjectMeta,
    db: &but_db::DbHandle,
    repo: &gix::Repository,
) -> anyhow::Result<Vec<ReviewIntegrationHint>> {
    let Ok(target_branch_name) = remote_target_short_name(project_meta, repo) else {
        return Ok(vec![]);
    };

    let incoming_commit_ids = workspace
        .incoming_target_commit_ids(repo)?
        .into_iter()
        .map(|id| id.to_hex().to_string())
        .collect::<HashSet<_>>();
    if incoming_commit_ids.is_empty() {
        return Ok(vec![]);
    }

    let associated_reviews = but_forge::list_cached_forge_reviews(db)?;

    Ok(review_integration_hints_from_reviews(
        &target_branch_name,
        &incoming_commit_ids,
        associated_reviews,
    ))
}

/// Integrate upstream changes into the current workspace without recording an
/// oplog entry.
///
/// This acquires exclusive worktree access from `ctx`, applies the requested
/// upstream updates, and returns the resulting workspace state plus information about
/// worktree conflicts. When `dry_run`
/// is enabled, the returned workspace previews the integration without
/// materializing the rebase. See
/// [`workspace_integrate_upstream_only_with_perm()`] for lower-level details.
#[but_api(try_from = json::WorkspaceIntegrateUpstreamOutcome)]
#[instrument(err(Debug))]
pub fn workspace_integrate_upstream_only(
    ctx: &mut but_ctx::Context,
    updates: Vec<json::BottomUpdate>,
    dry_run: DryRun,
) -> anyhow::Result<WorkspaceIntegrateUpstreamOutcome> {
    let mut guard = ctx.exclusive_worktree_access();
    workspace_integrate_upstream_only_with_perm(
        ctx,
        updates.into_iter().map(Into::into).collect(),
        true,
        dry_run,
        guard.write_permission(),
    )
}

/// Apply `updates` to the workspace and rebase the linked worktrees on the target's history
/// onto it, as `but pull` does, recording an oplog snapshot on success.
///
/// This acquires exclusive worktree access from `ctx` and commits a best-effort
/// `MergeUpstream` oplog snapshot when the integration succeeds. When `dry_run` is enabled,
/// the returned workspace previews the integration and no oplog entry is persisted. See
/// [`workspace_integrate_upstream_with_perm()`] for lower-level details.
#[but_api(try_from = json::WorkspaceIntegrateUpstreamOutcome)]
#[instrument(err(Debug))]
pub fn workspace_integrate_upstream(
    ctx: &mut but_ctx::Context,
    updates: Vec<json::BottomUpdate>,
    dry_run: DryRun,
) -> anyhow::Result<WorkspaceIntegrateUpstreamOutcome> {
    let mut guard = ctx.exclusive_worktree_access();
    let perm = guard.write_permission();
    let head_info = {
        let (repo, ws, _db) = ctx.workspace_and_db_with_perm(perm.read_permission())?;
        but_workspace::graph_to_ref_info(
            &ws,
            &repo,
            but_workspace::ref_info::Options {
                project_meta: ws.graph.project_meta.clone(),
                traversal: but_graph::init::Options::limited(),
                expensive_commit_info: false,
                ..Default::default()
            },
        )?
    };
    let worktrees = rebase_lane_bottoms(selected_lanes(&head_info, UpdateScope::Worktrees));
    workspace_integrate_upstream_with_perm(
        ctx,
        (updates.into_iter().map(Into::into))
            .chain(worktrees)
            .collect(),
        dry_run,
        perm,
    )
}

/// Integrate upstream changes under caller-held exclusive repository access
/// and record an oplog snapshot on success.
///
/// It prepares a best-effort `MergeUpstream` oplog snapshot, performs the
/// integration, and commits the snapshot only if the mutation succeeds. When
/// `dry_run` is enabled, it returns a preview of the resulting workspace state
/// plus worktree conflicts and skips oplog persistence.
/// For lower-level implementation details, see [`but_workspace::integrate_upstream()`].
pub fn workspace_integrate_upstream_with_perm(
    ctx: &mut but_ctx::Context,
    updates: Vec<but_workspace::BottomUpdate>,
    dry_run: DryRun,
    perm: &mut RepoExclusive,
) -> anyhow::Result<WorkspaceIntegrateUpstreamOutcome> {
    workspace_integrate_upstream_with_details_and_perm(
        ctx,
        updates,
        true,
        dry_run,
        SnapshotDetails::new(OperationKind::MergeUpstream),
        perm,
    )
}

/// Like [`workspace_integrate_upstream_with_perm()`], but rebases the lanes of `head_info`, the
/// workspace as it is now, that `scope` selects. Unless `scope` includes the workspace, the
/// target's own branch stays where it is when checked out, as the stacks do.
pub fn workspace_integrate_upstream_scoped_with_perm(
    ctx: &mut but_ctx::Context,
    head_info: &but_workspace::RefInfo,
    scope: UpdateScope,
    dry_run: DryRun,
    perm: &mut RepoExclusive,
) -> anyhow::Result<WorkspaceIntegrateUpstreamOutcome> {
    workspace_integrate_upstream_with_details_and_perm(
        ctx,
        rebase_lane_bottoms(selected_lanes(head_info, scope)),
        scope.workspace(),
        dry_run,
        SnapshotDetails::new(OperationKind::MergeUpstream),
        perm,
    )
}

/// Like [`workspace_integrate_upstream_with_perm()`], but records the oplog snapshot with
/// `details`, for operations that integrate as one of their steps, like landing a branch.
/// `follow_checked_out_target` is as [`but_workspace::integrate_upstream_with_hints()`] takes it.
pub(crate) fn workspace_integrate_upstream_with_details_and_perm(
    ctx: &mut but_ctx::Context,
    updates: Vec<but_workspace::BottomUpdate>,
    follow_checked_out_target: bool,
    dry_run: DryRun,
    details: SnapshotDetails,
    perm: &mut RepoExclusive,
) -> anyhow::Result<WorkspaceIntegrateUpstreamOutcome> {
    let local_target_ref = (|| -> anyhow::Result<Option<gix::refs::FullName>> {
        let project_meta = ctx.project_meta()?;
        let Some(target_ref) = project_meta.target_ref.as_ref() else {
            return Ok(None);
        };
        let repo = ctx.repo.get()?;
        let Some(upstream) = project_meta.remote_target_ref(&repo)? else {
            return Ok(None);
        };
        let Some(mut upstream_reference) = repo.try_find_reference(upstream.as_ref())? else {
            return Ok(None);
        };
        but_workspace::local_tracking_branch_to_fast_forward(
            &repo,
            target_ref.as_local_full_name_ref(),
            upstream_reference.peel_to_id()?.detach(),
            project_meta.target_commit_id,
        )
    })();
    let local_target_ref = match local_target_ref {
        Ok(local_target_ref) => local_target_ref,
        Err(err) => {
            warn!(
                ?err,
                "failed to identify local target branch for undo snapshot"
            );
            None
        }
    };
    let maybe_oplog_entry = but_oplog::UnmaterializedOplogSnapshot::from_details_with_refs_and_perm(
        ctx,
        details,
        local_target_ref
            .as_ref()
            .map(|name| name.as_ref())
            .as_slice(),
        perm.read_permission(),
        dry_run,
    );

    let result = workspace_integrate_upstream_only_with_perm(
        ctx,
        updates,
        follow_checked_out_target,
        dry_run,
        perm,
    );
    if let Some(snapshot) = maybe_oplog_entry
        && result.is_ok()
    {
        snapshot.commit(ctx, perm).ok();
    }

    result
}

/// Integrate upstream changes under caller-held exclusive repository access.
///
/// This delegates to [`but_workspace::integrate_upstream()`] and returns the
/// resulting workspace state plus worktree conflicts info.
/// When `dry_run` is enabled, it returns a preview of the resulting workspace
/// without materializing the rebase. `follow_checked_out_target` is as
/// [`but_workspace::integrate_upstream_with_hints()`] takes it.
pub fn workspace_integrate_upstream_only_with_perm(
    ctx: &mut but_ctx::Context,
    updates: Vec<but_workspace::BottomUpdate>,
    follow_checked_out_target: bool,
    dry_run: DryRun,
    perm: &mut RepoExclusive,
) -> anyhow::Result<WorkspaceIntegrateUpstreamOutcome> {
    fetch_blobs_missing_from_partial_clone(ctx)?;
    let mut meta = ctx.meta()?;
    let (workspace_state, worktree_conflicts) = {
        let project_meta = ctx.project_meta()?;
        let (repo, mut ws, mut db) = ctx.workspace_mut_and_db_mut_with_perm(perm)?;
        let review_hints = match forge_review_integration_hints(&ws, &project_meta, &db, &repo) {
            Ok(review_hints) => review_hints,
            Err(err) => {
                warn!(
                    ?err,
                    "failed to derive forge review integration hints; continuing without hints"
                );
                Vec::new()
            }
        };
        let cached_target = ws.graph.project_meta.target_commit_id;
        // A dry run discards the commits it rebases, so signing them only costs time.
        let sign_commit = if dry_run.into() {
            SignCommit::No
        } else {
            SignCommit::IfSignCommitsEnabled
        };
        let IntegrateUpstreamOutcome {
            mut rebase,
            project_meta,
        } = but_workspace::integrate_upstream_with_hints(
            &mut ws,
            &mut meta,
            project_meta,
            &repo,
            &mut db,
            updates,
            &review_hints,
            sign_commit,
            follow_checked_out_target,
        )?;
        let worktree_conflicts = but_workspace::worktree_conflicts_for_rebase(&rebase)?;

        if dry_run.into() {
            let workspace_state = WorkspaceState::from_rebase_preview(&mut rebase)?;
            // The preview was projected against the new target; the cached workspace,
            // which the next caller of this context reuses, has not moved.
            rebase.project_meta_mut().target_commit_id = cached_target;
            return Ok(WorkspaceIntegrateUpstreamOutcome {
                workspace_state,
                target_commits: None,
                worktree_conflicts,
            });
        }

        let materialized = rebase.materialize(Default::default())?;
        project_meta.persist(&repo)?;
        if let Err(err) = but_workspace::fast_forward_local_tracking_branch(
            &repo,
            project_meta.target_ref_or_err()?.as_local_full_name_ref(),
            project_meta.target_commit_id_or_err()?,
            cached_target,
        ) {
            warn!(?err, "failed to fast-forward local target branch");
        }

        let workspace_state = WorkspaceState::from_materialized(materialized, &repo)?;
        (workspace_state, worktree_conflicts)
    };
    ctx.invalidate_workspace_cache()?;

    Ok(WorkspaceIntegrateUpstreamOutcome {
        workspace_state,
        target_commits: crate::target_commits::workspace_target_commits_with_perm(
            ctx,
            None,
            None,
            perm.read_permission(),
        )
        .inspect_err(|err| {
            warn!(
                ?err,
                "failed to read target commits after upstream integration"
            )
        })
        .ok(),
        worktree_conflicts,
    })
}

/// In a partial clone (`git clone --filter=blob:none`), a fetch brings the target's new commits
/// and trees but not their blobs. Git fetches a missing blob from the promisor remote when it
/// first needs it; gix can't yet (GitoxideLabs/gitoxide#1046), so the rebase stops at the first
/// such blob it writes into a tree. Fetch the blobs the target gained in one batch beforehand,
/// as Git does for its own lazy fetches.
fn fetch_blobs_missing_from_partial_clone(ctx: &but_ctx::Context) -> anyhow::Result<()> {
    use gix::diff::tree_with_rewrites::Change;

    let (remote, missing) = {
        let repo = ctx.repo.get()?;
        let project_meta = ctx.project_meta()?;
        let Some(target_ref) = project_meta.remote_target_ref(&repo)? else {
            return Ok(());
        };
        let Some((remote, _branch)) =
            extract_remote_name_and_short_name(target_ref.as_ref(), &repo.remote_names())
        else {
            return Ok(());
        };
        let config = repo.config_snapshot();
        let is_promisor_remote = config
            .boolean(format!("remote.{remote}.promisor").as_str())
            .unwrap_or(false)
            || config
                .string("extensions.partialClone")
                .is_some_and(|name| name == remote.as_str());
        if !is_promisor_remote {
            return Ok(());
        }
        let Some(old_target) = project_meta.target_commit_id else {
            return Ok(());
        };
        let new_target = repo
            .find_reference(target_ref.as_ref())?
            .peel_to_id()?
            .detach();
        if new_target == old_target {
            return Ok(());
        }
        let old_tree = repo.find_commit(old_target)?.tree()?;
        let new_tree = repo.find_commit(new_target)?.tree()?;
        // Rename tracking would read the very blobs that may be missing, so leave it off.
        let changes =
            repo.diff_tree_to_tree(&old_tree, &new_tree, gix::diff::Options::default())?;
        let missing: Vec<_> = changes
            .iter()
            .filter_map(|change| {
                let (entry_mode, id) = match change {
                    Change::Addition { entry_mode, id, .. }
                    | Change::Modification { entry_mode, id, .. } => (*entry_mode, *id),
                    Change::Deletion { .. } | Change::Rewrite { .. } => return None,
                };
                (entry_mode.is_blob_or_symlink() && !repo.has_object(id).unwrap_or(false))
                    .then_some(id)
            })
            .collect();
        (remote, missing)
    };
    if missing.is_empty() {
        return Ok(());
    }
    tracing::info!(
        count = missing.len(),
        %remote,
        "fetching the blobs the target gained, which the partial clone is missing"
    );
    gitbutler_git::fetch_objects_with_askpass(
        ctx.workdir_or_gitdir()?,
        &remote,
        &missing,
        Some("fetch".to_owned()),
    )
    .with_context(|| {
        format!(
            "failed to fetch {} blobs missing from the partial clone from remote '{remote}'",
            missing.len()
        )
    })?;
    // Otherwise the repository can take a second to see objects that arrived in a pack.
    let repo = ctx.repo.get()?;
    repo.objects.store_ref().mark_disk_state_stale();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{review_integration_hints_from_reviews, workspace_fetch_from_remotes};
    use but_core::RefMetadata;
    use but_testsupport::{CommandExt, git_at_dir, open_repo};
    use std::collections::HashSet;
    use std::path::Path;

    fn repo_with_feature_branch() -> anyhow::Result<(gix::Repository, tempfile::TempDir)> {
        let tmp = tempfile::tempdir()?;
        git_at_dir(tmp.path()).args(["init", "-b", "main"]).run();
        git_at_dir(tmp.path())
            .args(["config", "user.name", "GitButler"])
            .run();
        git_at_dir(tmp.path())
            .args(["config", "user.email", "gitbutler@example.com"])
            .run();
        write_file(tmp.path(), "file.txt", "one\n")?;
        git_at_dir(tmp.path()).args(["add", "file.txt"]).run();
        git_at_dir(tmp.path()).args(["commit", "-m", "one"]).run();
        git_at_dir(tmp.path()).args(["branch", "feature"]).run();
        git_at_dir(tmp.path())
            .args(["remote", "add", "origin", "../origin"])
            .run();
        git_at_dir(tmp.path())
            .args(["update-ref", "refs/remotes/origin/main", "HEAD"])
            .run();
        git_at_dir(tmp.path())
            .args(["branch", "--set-upstream-to=origin/main", "main"])
            .run();
        write_file(tmp.path(), "file.txt", "two\n")?;
        git_at_dir(tmp.path()).args(["commit", "-am", "two"]).run();

        Ok((open_repo(tmp.path())?, tmp))
    }

    fn write_file(root: &Path, relative_path: &str, content: &str) -> anyhow::Result<()> {
        std::fs::write(root.join(relative_path), content)?;
        Ok(())
    }

    /// [`but_askpass::disable()`] must be called at most once per process, but several tests
    /// in this binary fetch.
    fn disable_askpass() {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(but_askpass::disable);
    }

    /// A worktree repository with a real local bare `origin` plus a `broken` remote whose
    /// repository does not exist, so fetching `origin` succeeds while `broken` fails.
    fn repo_with_healthy_and_broken_remotes() -> anyhow::Result<(gix::Repository, tempfile::TempDir)>
    {
        let tmp = tempfile::tempdir()?;
        let work = tmp.path().join("repo");
        std::fs::create_dir(&work)?;
        git_at_dir(&work)
            .args(["-c", "init.defaultBranch=main", "init"])
            .run();
        git_at_dir(&work)
            .args(["config", "user.name", "GitButler"])
            .run();
        git_at_dir(&work)
            .args(["config", "user.email", "gitbutler@example.com"])
            .run();
        write_file(&work, "file.txt", "one\n")?;
        git_at_dir(&work).args(["add", "file.txt"]).run();
        git_at_dir(&work).args(["commit", "-m", "one"]).run();
        git_at_dir(tmp.path())
            .args(["clone", "--bare", "repo", "origin.git"])
            .run();
        git_at_dir(&work)
            .args(["remote", "add", "origin", "../origin.git"])
            .run();
        git_at_dir(&work)
            .args(["update-ref", "refs/remotes/origin/main", "HEAD"])
            .run();
        git_at_dir(&work)
            .args(["branch", "--set-upstream-to=origin/main", "main"])
            .run();
        git_at_dir(&work)
            .args(["remote", "add", "broken", "/nonexistent/path/broken.git"])
            .run();
        Ok((open_repo(&work)?, tmp))
    }

    #[test]
    fn unused_remotes_are_left_alone_unless_asked_for() -> anyhow::Result<()> {
        disable_askpass();
        let (repo, _tmp) = repo_with_healthy_and_broken_remotes()?;
        let work = repo.workdir().expect("not bare").to_owned();
        let git = |args: &[&str]| git_at_dir(&work).args(args).run();
        // Fetching `broken` fails, which the status keeps.
        let contacts_broken = |action: &str| -> anyhow::Result<bool> {
            let mut ctx =
                but_ctx::Context::from_repo_for_testing(open_repo(&work)?)?.with_memory_app_cache();
            let target_ref = gix::refs::FullName::try_from("refs/heads/main")?;
            super::set_target_ref_and_init_project(&mut ctx, target_ref.as_ref(), None)?;
            workspace_fetch_from_remotes(&mut ctx, Some(action.into()))?;
            Ok(super::workspace_fetch_status(&ctx)?.last_error.is_some())
        };

        assert!(!contacts_broken("auto")?, "nothing uses it");
        assert!(contacts_broken("modal")?, "a fetch asked for gets them all");

        git(&["config", "remote.broken.skipFetchAll", "true"]);
        assert!(!contacts_broken("modal")?, "Git is told to leave it out");

        git(&["branch", "feature"]);
        git(&["config", "branch.feature.remote", "broken"]);
        assert!(!contacts_broken("auto")?, "Git is told to leave it out");
        assert!(contacts_broken("modal")?, "a branch tracks it");

        git(&["config", "remote.broken.skipFetchAll", "false"]);
        assert!(contacts_broken("auto")?, "a branch tracks it");
        Ok(())
    }

    #[test]
    fn fetch_tolerates_failing_remote_unrelated_to_the_target() -> anyhow::Result<()> {
        disable_askpass();
        let (repo, _tmp) = repo_with_healthy_and_broken_remotes()?;
        let mut ctx = but_ctx::Context::from_repo_for_testing(repo)?.with_memory_app_cache();
        let target_ref = gix::refs::FullName::try_from("refs/heads/main")?;
        super::set_target_ref_and_init_project(&mut ctx, target_ref.as_ref(), None)?;

        workspace_fetch_from_remotes(&mut ctx, None)
            .expect("the target's remote is healthy, so the broken unrelated remote is tolerated");

        let status = super::workspace_fetch_status(&ctx)?;
        assert!(
            status.last_successful_ms.is_some(),
            "a partial success advances the success timestamp"
        );
        let error = status
            .last_error
            .expect("the unrelated remote's failure is kept for diagnostics");
        assert!(
            error.contains("broken"),
            "the kept error names the failing remote: {error}"
        );
        Ok(())
    }

    #[test]
    fn fetch_without_a_configured_target_fails_on_any_remote_failure() -> anyhow::Result<()> {
        disable_askpass();
        let (repo, _tmp) = repo_with_healthy_and_broken_remotes()?;
        let mut ctx = but_ctx::Context::from_repo_for_testing(repo)?.with_memory_app_cache();

        workspace_fetch_from_remotes(&mut ctx, None)
            .expect_err("without a target to judge by, every failure fails the operation");

        let status = super::workspace_fetch_status(&ctx)?;
        assert!(
            status.last_successful_ms.is_none(),
            "a targetless failure must not advance the success timestamp"
        );
        Ok(())
    }

    #[test]
    fn fetch_fails_when_the_targets_own_remote_fails() -> anyhow::Result<()> {
        disable_askpass();
        let (repo, tmp) = repo_with_healthy_and_broken_remotes()?;
        drop(repo);
        let work = tmp.path().join("repo");
        git_at_dir(&work)
            .args(["update-ref", "refs/remotes/broken/main", "HEAD"])
            .run();
        git_at_dir(&work)
            .args(["branch", "--set-upstream-to=broken/main", "main"])
            .run();
        let repo = open_repo(&work)?;
        let mut ctx = but_ctx::Context::from_repo_for_testing(repo)?.with_memory_app_cache();
        let target_ref = gix::refs::FullName::try_from("refs/heads/main")?;
        super::set_target_ref_and_init_project(&mut ctx, target_ref.as_ref(), None)?;

        workspace_fetch_from_remotes(&mut ctx, None)
            .expect_err("the target's own remote failed, so the whole fetch fails");

        let status = super::workspace_fetch_status(&ctx)?;
        assert!(
            status.last_successful_ms.is_none(),
            "a target failure must not advance the success timestamp"
        );
        assert!(
            status.last_error.is_some(),
            "the target remote's failure is recorded on the status"
        );
        Ok(())
    }

    #[test]
    fn fetch_fails_when_the_push_remote_fails() -> anyhow::Result<()> {
        disable_askpass();
        let (repo, _tmp) = repo_with_healthy_and_broken_remotes()?;
        let mut ctx = but_ctx::Context::from_repo_for_testing(repo)?.with_memory_app_cache();
        let target_ref = gix::refs::FullName::try_from("refs/heads/main")?;
        super::set_target_ref_and_init_project(
            &mut ctx,
            target_ref.as_ref(),
            Some("broken".into()),
        )?;

        workspace_fetch_from_remotes(&mut ctx, None).expect_err(
            "the push remote's remote-tracking refs drive push status, so its failure counts",
        );
        Ok(())
    }

    #[test]
    fn an_update_after_a_fetch_keeps_commits_unrelated_to_the_upstream() -> anyhow::Result<()> {
        disable_askpass();
        let (repo, tmp) = repo_with_healthy_and_broken_remotes()?;
        let project_meta = but_core::ref_metadata::ProjectMeta {
            target_ref: Some(but_core::ref_metadata::LocalRefName::new(
                "refs/heads/main".try_into()?,
            )?),
            target_commit_id: Some(repo.head_id()?.detach()),
            ..Default::default()
        };
        let work = tmp.path().join("repo");
        let git = |args: &[&str]| git_at_dir(&work).args(args).run();
        // Someone else's first commit got to the empty remote before the one here.
        git(&["switch", "-q", "--orphan", "theirs"]);
        git(&["commit", "-q", "--allow-empty", "-m", "theirs"]);
        git(&["push", "-q", "--force", "origin", "theirs:main"]);
        git(&["update-ref", "-d", "refs/remotes/origin/main"]);
        git(&["switch", "-q", "main"]);
        git(&["branch", "-D", "theirs"]);
        let mut ctx =
            but_ctx::Context::from_repo_for_testing(open_repo(&work)?)?.with_memory_app_cache();
        ctx.set_project_meta(project_meta)?;
        let update = |ctx: &mut but_ctx::Context| {
            let info = crate::legacy::workspace::head_info(ctx)?;
            let mut guard = ctx.exclusive_worktree_access();
            super::workspace_integrate_upstream_scoped_with_perm(
                ctx,
                &info,
                super::UpdateScope::All,
                but_core::DryRun::No,
                guard.write_permission(),
            )
        };

        git(&["fetch", "-q", "origin"]);
        update(&mut ctx).expect_err("only our fetch moves the cutoff, so nothing is lost");

        workspace_fetch_from_remotes(&mut ctx, None)?;
        update(&mut ctx)?;
        assert_eq!(
            open_repo(&work)?.rev_parse_single("main~1")?,
            open_repo(&work)?.rev_parse_single("origin/main")?,
            "the local commit is on top of the upstream's"
        );
        Ok(())
    }

    #[test]
    fn failed_fetch_prunes_missing_branch_stack_order() -> anyhow::Result<()> {
        disable_askpass();
        let (repo, tmp) = repo_with_feature_branch()?;
        let feature: gix::refs::FullName = "refs/heads/feature".try_into()?;
        let main = repo.head_name()?.expect("HEAD is symbolic");
        let mut ctx = but_ctx::Context::from_repo_for_testing(repo)?.with_memory_app_cache();
        ctx.meta()?
            .set_branch_stack_order(&[feature, main.clone()])?;

        git_at_dir(tmp.path())
            .args(["branch", "-D", "feature"])
            .run();

        workspace_fetch_from_remotes(&mut ctx, None)
            .expect_err("the configured origin does not exist");

        assert!(
            ctx.meta()?.branch_stack_order(main.as_ref())?.is_none(),
            "failed fetch should still prune missing branch-order references"
        );
        Ok(())
    }

    #[test]
    fn set_target_ref_persists_local_target_and_upstream_cutoff() -> anyhow::Result<()> {
        let (repo, _tmp) = repo_with_feature_branch()?;
        let upstream_tip = repo.rev_parse_single("refs/remotes/origin/main")?.detach();
        assert_ne!(
            repo.head_id()?.detach(),
            upstream_tip,
            "local main is ahead of its upstream"
        );
        let mut ctx = but_ctx::Context::from_repo_for_testing(repo)?.with_memory_app_cache();
        let target_ref = gix::refs::FullName::try_from("refs/heads/main")?;

        super::set_target_ref_and_init_project(
            &mut ctx,
            target_ref.as_ref(),
            Some("origin".into()),
        )?;

        let stored_meta = ctx.project_meta()?;
        assert_eq!(
            stored_meta.target_ref,
            Some(but_core::ref_metadata::LocalRefName::new(
                "refs/heads/main".try_into()?,
            )?),
            "metadata stores the local target branch"
        );
        assert_eq!(
            stored_meta.target_commit_id,
            Some(upstream_tip),
            "initialization uses the upstream cutoff, not the local tip"
        );
        assert_eq!(stored_meta.push_remote.as_deref(), Some("origin"));

        Ok(())
    }

    #[test]
    fn set_push_remote_preserves_target_metadata() -> anyhow::Result<()> {
        let (repo, tmp) = repo_with_feature_branch()?;
        drop(repo);
        git_at_dir(tmp.path())
            .args(["config", "remote.fork.url", "../fork"])
            .run();
        let repo = open_repo(tmp.path())?;
        let mut ctx = but_ctx::Context::from_repo_for_testing(repo)?.with_memory_app_cache();
        let target_ref = gix::refs::FullName::try_from("refs/heads/main")?;
        super::set_target_ref_and_init_project(&mut ctx, target_ref.as_ref(), None)?;
        let before = ctx.project_meta()?;

        super::set_push_remote(&mut ctx, "fork".into())?;

        let after = ctx.project_meta()?;
        assert_eq!(after.target_ref, before.target_ref);
        assert_eq!(after.target_commit_id, before.target_commit_id);
        assert_eq!(after.push_remote.as_deref(), Some("fork"));
        Ok(())
    }

    #[test]
    fn set_target_ref_accepts_local_branch_refs() -> anyhow::Result<()> {
        let (repo, _tmp) = repo_with_feature_branch()?;
        let mut ctx = but_ctx::Context::from_repo_for_testing(repo)?.with_memory_app_cache();
        let target_ref = gix::refs::FullName::try_from("refs/heads/feature")?;

        super::set_target_ref_and_init_project(&mut ctx, target_ref.as_ref(), None)?;
        let stored = ctx.project_meta()?;
        assert_eq!(
            stored.target_ref,
            Some(but_core::ref_metadata::LocalRefName::new(target_ref)?),
            "the local target is persisted"
        );
        assert!(
            stored.target_commit_id.is_some(),
            "the local target has a validated base"
        );
        assert_eq!(
            stored.push_remote, None,
            "a local target does not require a push remote"
        );

        Ok(())
    }

    #[test]
    fn changing_target_uses_merge_base_when_stored_cutoff_is_not_reachable() -> anyhow::Result<()> {
        let (_repo, tmp) = repo_with_feature_branch()?;
        git_at_dir(tmp.path()).args(["checkout", "feature"]).run();
        write_file(tmp.path(), "feature.txt", "feature\n")?;
        git_at_dir(tmp.path()).args(["add", "feature.txt"]).run();
        git_at_dir(tmp.path())
            .args(["commit", "-m", "feature"])
            .run();
        git_at_dir(tmp.path())
            .args(["update-ref", "refs/remotes/origin/feature", "HEAD"])
            .run();
        git_at_dir(tmp.path())
            .args(["branch", "--set-upstream-to=origin/feature", "feature"])
            .run();
        git_at_dir(tmp.path()).args(["checkout", "main"]).run();

        let repo = open_repo(tmp.path())?;
        let target_ref = gix::refs::FullName::try_from("refs/heads/feature")?;
        let target_tip = repo
            .find_reference(target_ref.as_ref())?
            .peel_to_id()?
            .detach();
        let current_head = repo.head_id()?.detach();
        let expected_merge_base = repo
            .merge_base(current_head, target_tip)?
            .expect("the feature branch shares history with main")
            .detach();
        assert_ne!(
            expected_merge_base, target_tip,
            "the target has its own history"
        );
        assert_ne!(
            expected_merge_base, current_head,
            "the stored cutoff is not reachable from the new target"
        );

        let mut ctx = but_ctx::Context::from_repo_for_testing(repo)?.with_memory_app_cache();
        ctx.set_project_meta(but_core::ref_metadata::ProjectMeta {
            target_ref: Some(but_core::ref_metadata::LocalRefName::new(
                "refs/heads/main".try_into()?,
            )?),
            target_commit_id: Some(current_head),
            push_remote: None,
        })?;
        super::set_target_ref_and_init_project(&mut ctx, target_ref.as_ref(), None)?;

        let project_meta = ctx.project_meta()?;
        assert_eq!(project_meta.target_commit_id, Some(expected_merge_base));
        assert_eq!(project_meta.push_remote, None);

        Ok(())
    }

    fn review(
        sha: &str,
        integration_commit_shas: &[&str],
        target_branch: &str,
        merged_at: Option<&str>,
    ) -> but_forge::ForgeReview {
        but_forge::ForgeReview {
            html_url: "https://example.test/review/1".into(),
            number: 1,
            title: "review".into(),
            body: None,
            author: None,
            labels: vec![],
            draft: false,
            source_branch: "feature".into(),
            target_branch: target_branch.into(),
            sha: sha.into(),
            integration_commit_shas: integration_commit_shas
                .iter()
                .map(|s| s.to_string())
                .collect(),
            created_at: None,
            modified_at: None,
            merged_at: merged_at.map(str::to_owned),
            closed_at: merged_at.map(str::to_owned),
            repository_ssh_url: None,
            repository_https_url: None,
            repo_owner: None,
            head_repo_is_fork: false,
            auto_merge_enabled: false,
            reviewers: vec![],
            unit_symbol: "#".into(),
            last_sync_at: Default::default(),
        }
    }

    #[test]
    fn remote_target_short_name_uses_upstream_and_longest_matching_remote() -> anyhow::Result<()> {
        let (mut repo, _tmp) = repo_with_feature_branch()?;
        {
            let mut config = repo.config_snapshot_mut();
            config.set_raw_value("remote.foo.url", "../foo")?;
            config.set_raw_value("remote.foo.fetch", "+refs/heads/*:refs/remotes/foo/*")?;
            config.set_raw_value("remote.foo/bar.url", "../bar")?;
            config.set_raw_value(
                "remote.foo/bar.fetch",
                "+refs/heads/*:refs/remotes/foo/bar/*",
            )?;
            config.set_raw_value("branch.feature.remote", "foo/bar")?;
            config.set_raw_value("branch.feature.merge", "refs/heads/trunk")?;
        }
        let project_meta = but_core::ref_metadata::ProjectMeta {
            target_ref: Some(but_core::ref_metadata::LocalRefName::new(
                "refs/heads/feature".try_into()?,
            )?),
            ..Default::default()
        };
        assert_eq!(
            super::remote_target_short_name(&project_meta, &repo)?,
            "trunk",
            "review matching uses the upstream branch, not the local name or a shorter remote prefix"
        );
        Ok(())
    }

    #[test]
    fn remote_target_short_name_uses_local_name_without_upstream() -> anyhow::Result<()> {
        let (repo, _tmp) = repo_with_feature_branch()?;
        let project_meta = but_core::ref_metadata::ProjectMeta {
            target_ref: Some(but_core::ref_metadata::LocalRefName::new(
                "refs/heads/feature".try_into()?,
            )?),
            push_remote: Some("origin".into()),
            ..Default::default()
        };
        assert_eq!(
            super::remote_target_short_name(&project_meta, &repo)?,
            "feature",
            "a target without upstream is pushed under its local name, so reviews target that name"
        );
        Ok(())
    }

    #[test]
    fn review_hints_keep_only_merged_reviews_on_the_target_branch() {
        let hints = review_integration_hints_from_reviews(
            "main",
            &HashSet::from(["aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_string()]),
            vec![
                review(
                    "1234567890abcdef1234567890abcdef12345678",
                    &["aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"],
                    "main",
                    Some("2026-06-24T12:00:00Z"),
                ),
                review(
                    "abcdef1234567890abcdef1234567890abcdef12",
                    &["aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"],
                    "release",
                    Some("2026-06-24T12:00:00Z"),
                ),
                review(
                    "fedcba9876543210fedcba9876543210fedcba98",
                    &["aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"],
                    "main",
                    None,
                ),
            ],
        );

        assert_eq!(
            hints.len(),
            1,
            "only merged reviews targeting the current branch produce hints"
        );
        assert_eq!(
            hints[0].head_commit_at_merge.to_hex().to_string(),
            "1234567890abcdef1234567890abcdef12345678",
            "the hint should use the review head SHA reported by the forge"
        );
        assert_eq!(
            hints[0].source_branch, "feature",
            "the hint should retain the review's source-branch association"
        );
    }

    #[test]
    fn review_hints_dedupe_duplicate_review_heads() {
        let hints = review_integration_hints_from_reviews(
            "main",
            &HashSet::from(["aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_string()]),
            vec![
                review(
                    "1234567890abcdef1234567890abcdef12345678",
                    &["aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"],
                    "main",
                    Some("2026-06-24T12:00:00Z"),
                ),
                review(
                    "1234567890abcdef1234567890abcdef12345678",
                    &["aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"],
                    "main",
                    Some("2026-06-24T12:00:00Z"),
                ),
            ],
        );

        assert_eq!(
            hints.len(),
            1,
            "multiple incoming commits may map to the same merged review head"
        );
    }

    #[test]
    fn review_hints_ignore_reviews_without_matching_incoming_commit() {
        let hints = review_integration_hints_from_reviews(
            "main",
            &HashSet::from(["aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_string()]),
            vec![review(
                "1234567890abcdef1234567890abcdef12345678",
                &["bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"],
                "main",
                Some("2026-06-24T12:00:00Z"),
            )],
        );

        assert!(
            hints.is_empty(),
            "cached review hints should only match reviews whose landing commit is among incoming upstream commits"
        );
    }
}

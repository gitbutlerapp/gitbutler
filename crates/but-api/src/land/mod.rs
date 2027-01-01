//! `but_api::land::branch_land`: land one or more branches directly onto the target ref (the
//! "avoid pull requests" workflow), exposed for every client (CLI, desktop, SDK).
//!
//! This fast-forwards (or merges) the branches onto the configured target with a single update —
//! pushing to the real remote, or moving the local refs for a self-remote (`gb-local`) or a target
//! without an upstream — and then reconciles the remaining applied branches onto the moved target.
//! The reconcile is the one `but pull` runs, so in single-branch mode landing the checked-out
//! branch checks out the target branch afterwards, or a generated branch when the target can't be
//! reused.
//!
//! ## Boundary
//!
//! The input is the branches' names (refs, resolved by the caller from whatever identifier it
//! uses) plus flags; no `StackId` crosses the boundary. The output is a `BranchLandResult`
//! carrying the standard [`WorkspaceState`], so clients reason over graph state.
//!
//! ## Layering
//!
//! `merge` decides the topology and builds the (signed) merge commit, `deliver` pushes or moves
//! the refs, and `reconcile` updates the remaining branches via the modern graph integration path
//! ([`crate::workspace::workspace_integrate_upstream_with_perm`]). This module orchestrates them.
//!
//! Unlike the modern single-mutation endpoints, `branch_land` cannot hold one exclusive permission
//! throughout: it interleaves fetching the target remote with the retry loop, so it acquires and
//! releases worktree access per step, like the legacy public APIs. Only the target's fetch remote
//! is fetched — landing needs a fresh target tracking ref and nothing else, and an unreachable
//! unrelated remote must not block the land.
//! The reconcile step owns its own permission and oplog snapshot. The target move itself is not
//! captured by the oplog (see the CLI's undo caveats), matching the prior CLI behavior.
//!
//! A target without an upstream has nothing to fetch or push, so `land_locally` holds one
//! exclusive permission throughout and records the target move and the reconcile as a single
//! oplog entry, making the whole land undoable.

mod deliver;
mod merge;
mod reconcile;

use std::path::Path;

use anyhow::{Context as _, bail};
use but_api_macros::but_api;
use but_core::DryRun;
use but_ctx::Context;
use but_error::bail_precondition;
use but_oplog::legacy::{OperationKind, SnapshotDetails};
use gitbutler_git::GitContextExt as _;
use gix::prelude::ObjectIdExt;
use tracing::instrument;

use crate::WorkspaceState;

/// How many times we re-fetch and re-merge when the target moved underneath us before giving up.
const MAX_PUSH_ATTEMPTS: usize = 5;

/// What `branch_land` ended up doing, used to drive honest end-of-command reporting.
#[derive(Debug, Clone)]
pub enum BranchLandKind {
    /// Every branch was already reachable from the target; nothing was pushed or moved.
    AlreadyIntegrated,
    /// The target advanced to `new_target_oid` (a fast-forward to a branch tip, or a merge commit).
    Updated {
        new_target_oid: gix::ObjectId,
        /// The commit the target pointed at before landing, for undo recipes.
        prev_target_oid: gix::ObjectId,
    },
}

#[derive(Debug, Clone)]
pub struct BranchLandResult {
    pub landed: BranchLandKind,
    /// The requested branches that were already reachable from the target before landing, so
    /// landing them changed nothing. A branch that lands only because an earlier branch in the
    /// request brought it along (`but merge top bottom`) counts as landed, not as this.
    pub already_integrated: Vec<String>,
    /// The landed branches whose copy on the push remote was deleted after the land (only copies
    /// fully contained in the landed target are deleted).
    pub deleted_remote_branches: Vec<String>,
    /// Whether delivery moved local refs (a target without an upstream, or a `gb-local`
    /// self-remote) rather than pushing to a remote.
    pub local_delivery: bool,
    /// Set when the remaining branches were not reconciled onto the moved target — either the
    /// tracking ref hadn't caught up yet, or uncommitted worktree changes conflicted with the
    /// rebase. The land itself succeeded; the caller should suggest running `but pull`.
    pub reconcile_skipped: bool,
    pub workspace: WorkspaceState,
}

pub mod json {
    use crate::json::HexHash;
    use serde::Serialize;

    /// JSON transport type for what landing did to the target.
    #[derive(Debug, Serialize)]
    #[cfg_attr(feature = "export-schema", derive(schemars::JsonSchema))]
    #[serde(
        rename_all = "camelCase",
        rename_all_fields = "camelCase",
        tag = "type"
    )]
    pub enum BranchLandKind {
        /// Every branch was already reachable from the target.
        AlreadyIntegrated,
        /// The target advanced to a new commit.
        Updated {
            /// The commit the target now points at.
            #[cfg_attr(feature = "export-schema", schemars(with = "String"))]
            new_target_oid: HexHash,
            /// The commit the target pointed at before landing.
            #[cfg_attr(feature = "export-schema", schemars(with = "String"))]
            prev_target_oid: HexHash,
        },
    }

    #[cfg(feature = "export-schema")]
    but_schemars::register_sdk_type!(BranchLandKind);

    impl From<super::BranchLandKind> for BranchLandKind {
        fn from(value: super::BranchLandKind) -> Self {
            match value {
                super::BranchLandKind::AlreadyIntegrated => Self::AlreadyIntegrated,
                super::BranchLandKind::Updated {
                    new_target_oid,
                    prev_target_oid,
                } => Self::Updated {
                    new_target_oid: new_target_oid.into(),
                    prev_target_oid: prev_target_oid.into(),
                },
            }
        }
    }

    /// JSON transport type returned by [`branch_land`](super::branch_land).
    #[derive(Debug, Serialize)]
    #[cfg_attr(feature = "export-schema", derive(schemars::JsonSchema))]
    #[serde(rename_all = "camelCase")]
    pub struct BranchLandResult {
        /// What landing did to the target.
        pub landed: BranchLandKind,
        /// The requested branches that were already reachable from the target.
        pub already_integrated: Vec<String>,
        /// The landed branches whose copy on the push remote was deleted after the land.
        pub deleted_remote_branches: Vec<String>,
        /// Whether delivery moved local refs rather than pushing to a remote.
        pub local_delivery: bool,
        /// Whether the remaining branches were left un-reconciled (run `but pull` to finish).
        pub reconcile_skipped: bool,
        /// The post-land workspace state.
        pub workspace: crate::json::WorkspaceState,
    }

    #[cfg(feature = "export-schema")]
    but_schemars::register_sdk_type!(BranchLandResult);

    impl TryFrom<super::BranchLandResult> for BranchLandResult {
        type Error = anyhow::Error;

        fn try_from(value: super::BranchLandResult) -> Result<Self, Self::Error> {
            Ok(Self {
                landed: value.landed.into(),
                already_integrated: value.already_integrated,
                deleted_remote_branches: value.deleted_remote_branches,
                local_delivery: value.local_delivery,
                reconcile_skipped: value.reconcile_skipped,
                workspace: value.workspace.try_into()?,
            })
        }
    }
}

/// A target without an upstream is landed locally, so only targets with an upstream are checked.
/// Call this before confirmation or mutation; landing checks it again after reloading the repo.
pub fn ensure_supported_target_upstream(
    project_meta: &but_core::ref_metadata::ProjectMeta,
    repo: &gix::Repository,
) -> anyhow::Result<()> {
    let local = project_meta.target_ref_or_err()?;
    let Some(upstream) = project_meta.remote_target_ref(repo)? else {
        return Ok(());
    };
    let (fetch_remote, upstream_branch) =
        but_core::extract_remote_name_and_short_name(upstream.as_ref(), &repo.remote_names())
            .context("Could not determine the target upstream's remote")?;
    let push_remote = project_meta
        .push_remote
        .as_deref()
        .filter(|name| !name.is_empty())
        .unwrap_or(&fetch_remote);
    if push_remote != fetch_remote {
        bail_precondition!(
            "`but merge` does not yet support triangular remotes (fetch `{fetch_remote}`, \
             push `{push_remote}`). Merge via a pull request instead, or configure a single \
             remote for the target branch."
        );
    }
    if local.shorten() != upstream_branch {
        bail_precondition!(
            "`but merge` requires matching local and upstream branch names (local `{}`, upstream `{upstream_branch}`). Merge via a pull request instead.",
            local.shorten(),
        );
    }
    Ok(())
}

/// Land `branches` directly onto the configured target ref with a single target update.
///
/// `branches` are the short names of the branches to land (their `refs/heads/<branch>` refs), in
/// landing order; duplicates are ignored. Name every lower segment that would be published, or
/// pass `whole_stack` with the stack top to include all lower segments (including unnamed work).
/// Only explicitly named branches are eligible for remote cleanup through this endpoint.
/// Landed segments must be free of conflicted commits. HEAD must be the managed workspace or, in
/// single-branch mode, the checked-out branch (see [`ensure_landable_checkout`]), and a target
/// remote must be non-triangular.
///
/// `no_ff` always creates a merge commit; `ff_only` refuses to land unless the target can be
/// fast-forwarded to every branch tip in turn. Passing both is an error.
///
/// `expected_tips` is empty, or holds the tip the caller showed the user for each of `branches`, in
/// the same order: the land is refused if any branch moved since, as by an agent committing during
/// the confirmation or the fetch, because the push can't be undone. They're compared under the
/// worktree lock that decides the land.
///
/// This fetches the target, lands the branches one after another onto it locally (each a
/// fast-forward or signed merge commit), publishes the result with one push or ref move (retrying
/// when the target moves underneath us), then reconciles the remaining applied branches onto the
/// moved target. A conflict in any branch fails the whole land before anything is published. The
/// remote push is not undoable; see [`BranchLandResult::reconcile_skipped`] and the
/// workspace state for what to report.
///
/// A target without an upstream is moved locally instead, and the whole land is a single undoable
/// oplog entry, recorded as soon as the target moved so `but undo` reverts even a land whose
/// reconcile failed.
#[but_api(try_from = json::BranchLandResult)]
#[instrument(skip(ctx), err(Debug))]
pub fn branch_land(
    ctx: &mut Context,
    branches: Vec<String>,
    no_ff: bool,
    ff_only: bool,
    whole_stack: bool,
    expected_tips: Vec<gix::ObjectId>,
) -> anyhow::Result<BranchLandResult> {
    land_with_scope(
        ctx,
        branches,
        no_ff,
        ff_only,
        LandScope::Branches {
            whole_stack,
            target: None,
            disclosure: None,
        },
        expected_tips,
    )
}

/// The destination and history used to prepare a landing confirmation.
#[derive(PartialEq)]
pub struct LandingTarget {
    destination: LandingDestination,
    tip: gix::ObjectId,
}

// The destination can be pinned even before the first fetch creates a tracking ref.
#[derive(PartialEq)]
struct LandingDestination {
    branch: String,
    remote: Option<String>,
    fetch_url: Option<gix::Url>,
    push_url: Option<gix::Url>,
}

impl LandingTarget {
    /// Reject changes while the client was collecting the disclosure.
    pub fn verify_disclosure(&self, ctx: &mut Context) -> anyhow::Result<()> {
        if &landing_target(ctx)? != self {
            bail_precondition!(
                "Target changed while preparing the confirmation. Review the landing again."
            );
        }
        Ok(())
    }

    pub fn display_name(&self) -> String {
        match &self.destination.remote {
            Some(remote) => format!("{remote}/{}", self.destination.branch),
            None => self.destination.branch.clone(),
        }
    }

    pub fn remote(&self) -> Option<&str> {
        self.destination.remote.as_deref()
    }
    pub fn branch(&self) -> &str {
        &self.destination.branch
    }
}

impl LandingDestination {
    fn verify(
        &self,
        repo: &gix::Repository,
        meta: &but_core::ref_metadata::ProjectMeta,
    ) -> anyhow::Result<()> {
        if &Self::read(repo, meta)? != self {
            bail_precondition!("Landing destination changed. Review the landing again.");
        }
        Ok(())
    }

    fn read(
        repo: &gix::Repository,
        meta: &but_core::ref_metadata::ProjectMeta,
    ) -> anyhow::Result<Self> {
        ensure_supported_target_upstream(meta, repo)?;
        let branch = meta.target_ref_or_err()?.shorten().to_string();
        let remote = meta
            .remote_target_ref(repo)?
            .map(|upstream| {
                but_core::extract_remote_name_and_short_name(
                    upstream.as_ref(),
                    &repo.remote_names(),
                )
                .map(|(name, _)| name)
                .context("Missing target fetch remote")
            })
            .transpose()?;
        let config = remote
            .as_deref()
            .map(|name| repo.find_remote(name))
            .transpose()?;
        let url = |direction| config.as_ref().and_then(|r| r.url(direction)).cloned();
        Ok(Self {
            branch,
            remote,
            fetch_url: url(gix::remote::Direction::Fetch),
            push_url: url(gix::remote::Direction::Push),
        })
    }
}

/// Land the CLI branches against the destination used for disclosure.
pub fn land_confirmed_branches(
    ctx: &mut Context,
    roots: &[(String, LowerStack)],
    no_ff: bool,
    ff_only: bool,
    whole_stack: bool,
    expected_tips: Vec<gix::ObjectId>,
    target: &LandingTarget,
) -> anyhow::Result<BranchLandResult> {
    land_with_scope(
        ctx,
        roots.iter().map(|(name, _)| name.clone()).collect(),
        no_ff,
        ff_only,
        LandScope::Branches {
            whole_stack,
            target: Some(target),
            disclosure: whole_stack.then_some(roots),
        },
        expected_tips,
    )
}

#[derive(Clone, Copy)]
enum LandScope<'a> {
    Branches {
        whole_stack: bool,
        target: Option<&'a LandingTarget>,
        disclosure: Option<&'a [(String, LowerStack)]>,
    },
    Selection(
        &'a [(String, LowerStack)],
        &'a LandingTarget,
        &'a std::collections::HashMap<String, gix::ObjectId>,
    ),
}

impl<'a> LandScope<'a> {
    fn expected_target(self) -> Option<&'a LandingTarget> {
        match self {
            Self::Selection(_, target, _) => Some(target),
            Self::Branches { target, .. } => target,
        }
    }
}

/// Land only the selected roots. The lower refs disclosed for each root may
/// include ancestors outside the workspace, which cannot be roots themselves.
pub fn land_selection(
    ctx: &mut Context,
    selection: &[(String, LowerStack)],
    expected_target: &LandingTarget,
    marked_tips: &std::collections::HashMap<String, gix::ObjectId>,
) -> anyhow::Result<BranchLandResult> {
    if selection.is_empty() {
        bail_precondition!("Nothing to land: select a branch first.");
    }
    let expected_tips = selection
        .iter()
        .map(|(name, _)| {
            marked_tips
                .get(name)
                .copied()
                .with_context(|| format!("Missing confirmed tip for {name}"))
        })
        .collect::<anyhow::Result<Vec<_>>>()?;
    land_with_scope(
        ctx,
        selection.iter().map(|(name, _)| name.clone()).collect(),
        false,
        false,
        LandScope::Selection(selection, expected_target, marked_tips),
        expected_tips,
    )
}

fn land_with_scope(
    ctx: &mut Context,
    branches: Vec<String>,
    no_ff: bool,
    ff_only: bool,
    scope: LandScope<'_>,
    expected_tips: Vec<gix::ObjectId>,
) -> anyhow::Result<BranchLandResult> {
    if no_ff && ff_only {
        bail!("Cannot land with both `no_ff` and `ff_only`");
    }
    if !expected_tips.is_empty() && expected_tips.len() != branches.len() {
        bail!(
            "Got {} expected tips for {} branches",
            expected_tips.len(),
            branches.len()
        );
    }
    // Drop duplicate branches, together with their expected tips.
    let (branches, expected_tips) = {
        let mut seen = std::collections::HashSet::new();
        let mut unique_branches = Vec::new();
        let mut unique_tips = Vec::new();
        for (idx, branch) in branches.into_iter().enumerate() {
            if seen.insert(branch.clone()) {
                if let Some(tip) = expected_tips.get(idx) {
                    unique_tips.push(*tip);
                }
                unique_branches.push(branch);
            }
        }
        (unique_branches, unique_tips)
    };
    if branches.is_empty() {
        bail!("No branch to land");
    }

    let destination;
    let base_branch = {
        let mut guard = ctx.exclusive_worktree_access();
        let local_target = {
            // A caller may have checked the checkout already, as the CLI does before its
            // confirmation prompt. Reload so this check sees HEAD as it is now.
            ctx.reload_repo_and_invalidate_workspace(guard.write_permission())?;
            let (repo, ws, _db) = ctx.workspace_and_db_with_perm(guard.read_permission())?;
            ensure_landable_checkout(&ws)?;
            // Reject invalid roots before contacting a remote. Reachability still
            // needs the freshly fetched target and is checked again below.
            for branch in &branches {
                if !ws
                    .segments()
                    .any(|segment| segment_short_name(segment).as_ref() == Some(branch))
                {
                    bail_precondition!(
                        "Refusing to land `{branch}`: it is not in the workspace. Apply or check out the branch first."
                    );
                }
            }
            destination = LandingDestination::read(&repo, &ws.graph.project_meta)?;
            if let Some(expected) = scope.expected_target()
                && expected.destination != destination
            {
                bail_precondition!("Landing destination changed. Review the landing again.");
            }
            let project_meta = &ws.graph.project_meta;
            match project_meta.remote_target_ref(&repo)? {
                Some(_) => None,
                None => Some(project_meta.target_ref_or_err()?.clone()),
            }
        };
        if let Some(local_target) = local_target {
            drop(guard);
            return land_locally(
                ctx,
                &branches,
                &expected_tips,
                local_target,
                no_ff,
                ff_only,
                scope,
            );
        }
        crate::legacy::virtual_branches::get_base_branch_data(ctx, guard.write_permission())?
            .ok_or_else(|| anyhow::anyhow!("No base branch configured"))?
    };

    let target_branch_name = base_branch.short_name.clone();
    if target_branch_name.is_empty() {
        bail!("Configured target branch has no branch name");
    }
    let fetch_remote_name = base_branch
        .remote_name
        .clone()
        .context("Merging without a remote isn't supported yet")?;
    let push_remote_name = if base_branch
        .push_remote_name
        .as_ref()
        .context("Merging without a remote isn't supported yet")?
        .is_empty()
    {
        fetch_remote_name.clone()
    } else {
        base_branch
            .push_remote_name
            .as_ref()
            .context("Merging without a remote isn't supported yet")?
            .clone()
    };
    if push_remote_name.is_empty() {
        bail!("Configured target branch has no push remote");
    }

    let target_display = format!("{push_remote_name}/{target_branch_name}");
    let push_remote_url = if base_branch
        .push_remote_url
        .as_ref()
        .context("Merging without a remote isn't supported yet")?
        .is_empty()
    {
        base_branch
            .remote_url
            .as_ref()
            .context("Merging without a remote isn't supported yet")?
    } else {
        base_branch
            .push_remote_url
            .as_ref()
            .context("Merging without a remote isn't supported yet")?
    };
    let update_target_locally = {
        let repo = ctx.repo.get()?;
        remote_points_at_current_repo(&repo, push_remote_url)?
    };

    // Clients without a confirmation snapshot can still detect a rewind during fetch.
    let mut previous_target = match scope.expected_target() {
        Some(target) => Some(target.tip),
        None => {
            let repo = ctx.repo.get()?;
            peel_target_tip(&repo, &fetch_remote_name, &target_branch_name)?
        }
    };
    // Fetch only the target's remote: landing needs a fresh target tracking ref and nothing else,
    // and an unreachable unrelated remote must not block the land.
    fetch_target_remote(ctx, &fetch_remote_name)?;
    let mut landed_branch_names = Vec::new();
    let fetch_target_ref: gix::refs::FullName =
        format!("refs/remotes/{fetch_remote_name}/{target_branch_name}").try_into()?;

    // Land the branches, retrying when the target moves underneath us (optimistic concurrency).
    let mut landed: Option<BranchLandKind> = None;
    let mut already_integrated = Vec::new();
    for attempt in 1..=MAX_PUSH_ATTEMPTS {
        // Recompute the plan against the freshly-fetched target on every attempt — a branch can go
        // from fast-forwardable to divergent between retries.
        let plan = {
            let mut guard = ctx.exclusive_worktree_access();
            ctx.reload_repo_and_invalidate_workspace(guard.write_permission())?;
            let (repo, ws, _db) = ctx.workspace_and_db_with_perm(guard.read_permission())?;
            // A retry may publish a different set of commits. Validate and derive
            // cleanup names from the same locked workspace used for this plan.
            destination.verify(&repo, &ws.graph.project_meta)?;
            landed_branch_names = validate_landing(&repo, &ws, &branches, &target_display, scope)?;
            landed_branch_names.retain(|name| *name != target_branch_name);
            let plan = merge::plan_land(
                &repo,
                &branches,
                &expected_tips,
                fetch_target_ref.as_ref(),
                no_ff,
                ff_only,
            )?;
            ensure_target_progress(&repo, previous_target, plan.target_oid)?;
            previous_target = Some(plan.target_oid);
            plan
        };
        already_integrated = plan.already_integrated;

        let (new_target_oid, prev_target_oid) = (plan.new_target_oid, plan.target_oid);
        if new_target_oid == prev_target_oid {
            landed = Some(BranchLandKind::AlreadyIntegrated);
            break;
        }

        let push_result = if update_target_locally {
            let repo = ctx.repo.get()?;
            deliver::update_local_target_refs(
                &repo,
                new_target_oid,
                prev_target_oid,
                Some(&push_remote_name),
                &target_branch_name,
            )
        } else {
            deliver::push_to_target(ctx, new_target_oid, &push_remote_name, &target_branch_name)
        };

        match push_result {
            Ok(()) => {
                landed = Some(BranchLandKind::Updated {
                    new_target_oid,
                    prev_target_oid,
                });
                break;
            }
            Err(err)
                if deliver::is_retryable_concurrency_error(&err) && attempt < MAX_PUSH_ATTEMPTS =>
            {
                fetch_target_remote(ctx, &fetch_remote_name)?;
            }
            Err(err) if deliver::is_retryable_concurrency_error(&err) => {
                return Err(err.context(format!(
                    "Target branch kept moving; fetched and retried {MAX_PUSH_ATTEMPTS} times"
                )));
            }
            Err(err) if update_target_locally => {
                return Err(err.context("Failed to update local target branch"));
            }
            Err(err) => return Err(err.context("Failed to push to target branch")),
        }
    }

    let Some(landed) = landed else {
        // The loop only exits without a result when every attempt hit a retryable race; that path
        // already returned an error above, so this is unreachable in practice.
        bail!(
            "Failed to land {} onto {target_display}",
            branches.join(", ")
        );
    };

    // On the real-remote path, re-fetch so the tracking ref reflects the landed commit, then verify
    // it actually advanced before reconciling — otherwise the reconcile would be a silent no-op.
    if let BranchLandKind::Updated { new_target_oid, .. } = &landed
        && !update_target_locally
    {
        fetch_target_remote(ctx, &fetch_remote_name)?;

        // A concurrent push may have moved the tip *past* our commit, which still counts as the
        // target having advanced to include what we landed — so test reachability, not equality.
        let advanced = {
            let repo = ctx.repo.get()?;
            match peel_target_tip(&repo, &fetch_remote_name, &target_branch_name)? {
                Some(tip) => repo.is_ancestor(*new_target_oid, tip)?,
                None => false,
            }
        };
        if !advanced {
            return Ok(BranchLandResult {
                landed,
                already_integrated,
                deleted_remote_branches: Vec::new(),
                local_delivery: update_target_locally,
                reconcile_skipped: true,
                workspace: current_workspace_state(ctx)?,
            });
        }
    }

    // Drop the cached workspace view so the reconcile's status read peels the freshly-fetched target.
    ctx.invalidate_workspace_cache()?;

    let reconciled = reconcile::reconcile_after_land(ctx)?;

    // The direct-push counterpart of the forge's "delete branch after merge": drop the landed
    // branches' remote copies now that the target contains them. Leaving them behind is what makes
    // a later same-named branch show up as merged upstream and refuse commits. This must run after
    // the reconcile — integration detection reads the remote-tracking refs as evidence — and is
    // skipped when the reconcile was, so the still-applied branches keep that evidence for the
    // later `but pull`.
    let deleted_remote_branches = if reconciled.blocked_by_worktree {
        Vec::new()
    } else {
        let target_tip = {
            let repo = ctx.repo.get()?;
            peel_target_tip(&repo, &fetch_remote_name, &target_branch_name)?
        };
        target_tip
            .map(|tip| {
                deliver::delete_landed_remote_branches(
                    ctx,
                    &landed_branch_names,
                    &push_remote_name,
                    tip,
                    update_target_locally,
                )
            })
            .unwrap_or_default()
    };
    if !deleted_remote_branches.is_empty() {
        // The deletions changed refs after the reconcile's workspace read; drop the cached view so
        // later reads in this process don't serve the deleted remote-tracking refs.
        ctx.invalidate_workspace_cache()?;
    }

    Ok(BranchLandResult {
        landed,
        already_integrated,
        deleted_remote_branches,
        local_delivery: update_target_locally,
        reconcile_skipped: reconciled.blocked_by_worktree,
        workspace: reconciled.workspace,
    })
}

/// Land `branches` onto `target`, a local branch without an upstream: with nothing to fetch or
/// push, move `target` itself and reconcile the remaining branches.
fn land_locally(
    ctx: &mut Context,
    branches: &[String],
    expected_tips: &[gix::ObjectId],
    target: but_core::ref_metadata::LocalRefName,
    no_ff: bool,
    ff_only: bool,
    scope: LandScope<'_>,
) -> anyhow::Result<BranchLandResult> {
    let target_ref = target.as_local_full_name_ref();
    let target_branch_name = target_ref.shorten().to_string();

    let mut guard = ctx.exclusive_worktree_access();
    let plan = {
        let (repo, ws, _db) = ctx.workspace_and_db_with_perm(guard.read_permission())?;
        if let Some(expected) = scope.expected_target() {
            expected.destination.verify(&repo, &ws.graph.project_meta)?;
        }
        validate_landing(&repo, &ws, branches, &target_branch_name, scope)?;
        let plan = merge::plan_land(&repo, branches, expected_tips, target_ref, no_ff, ff_only)?;
        ensure_target_progress(
            &repo,
            scope.expected_target().map(|t| t.tip),
            plan.target_oid,
        )?;
        plan
    };
    let landed = if plan.new_target_oid == plan.target_oid {
        BranchLandKind::AlreadyIntegrated
    } else {
        BranchLandKind::Updated {
            new_target_oid: plan.new_target_oid,
            prev_target_oid: plan.target_oid,
        }
    };

    // Updating the remaining branches deletes any branch whose changes are now on the target, not
    // just the merged ones. So the undo snapshot records every applied branch, plus the target.
    // It is taken before anything changes: undo puts all of them back, and redo deletes the
    // branches the merge deleted.
    let applied_branches = {
        let (_repo, ws, _db) = ctx.workspace_and_db_with_perm(guard.read_permission())?;
        ws.stacks
            .iter()
            .flat_map(|stack| &stack.segments)
            .flat_map(|segment| segment.ref_names())
            .filter(|name| {
                name.category() == Some(gix::refs::Category::LocalBranch) && *name != target_ref
            })
            .map(ToOwned::to_owned)
            .collect::<Vec<_>>()
    };
    let preserved_refs = std::iter::once(target_ref)
        .chain(applied_branches.iter().map(|name| name.as_ref()))
        .collect::<Vec<_>>();
    let mut snapshot = but_oplog::UnmaterializedOplogSnapshot::from_details_with_refs_and_perm(
        ctx,
        SnapshotDetails::new(OperationKind::MergeBranch),
        &preserved_refs,
        guard.read_permission(),
        DryRun::No,
    );
    if let BranchLandKind::Updated {
        new_target_oid,
        prev_target_oid,
    } = &landed
    {
        {
            let repo = ctx.repo.get()?;
            deliver::update_local_target_refs(
                &repo,
                *new_target_oid,
                *prev_target_oid,
                None,
                &target_branch_name,
            )
            .context("Failed to update local target branch")?;
        }
        // Once the target moved there is something to undo, even if the reconcile fails.
        if let Some(snapshot) = snapshot.take() {
            snapshot.commit(ctx, guard.write_permission()).ok();
        }
    }
    ctx.invalidate_workspace_cache()?;

    let workspace = reconcile::reconcile_after_land_only_with_perm(ctx, guard.write_permission())
        .with_context(|| {
        format!("Failed to update the remaining branches onto `{target_branch_name}`")
    })?;
    if let Some(snapshot) = snapshot {
        snapshot.commit(ctx, guard.write_permission()).ok();
    }

    Ok(BranchLandResult {
        landed,
        already_integrated: plan.already_integrated,
        deleted_remote_branches: Vec::new(),
        local_delivery: true,
        reconcile_skipped: false,
        workspace,
    })
}

/// Refuse landing unless HEAD is the managed workspace or an ordinary checked-out branch.
/// The reconcile after the land rewrites whatever HEAD points at, so a detached HEAD or edit mode
/// must be refused before anything is published. Callers that confirm with the
/// user run this first, so they never ask about a land that can't happen.
pub fn ensure_landable_checkout(ws: &but_graph::Workspace) -> anyhow::Result<()> {
    let single_branch_checkout = ws.ref_name().is_some_and(|name| {
        name.category() == Some(gix::refs::Category::LocalBranch)
            && name.as_bstr() != gitbutler_operating_modes::EDIT_BRANCH_REF
    });
    if !ws.kind.has_managed_ref() && !single_branch_checkout {
        bail_precondition!("`but merge` requires the GitButler workspace or a checked-out branch.");
    }
    Ok(())
}

/// Validate every branch of a land request with [`validate_branch_landing`] before anything
/// mutates. Return only requested or disclosed names eligible for remote cleanup.
fn validate_landing(
    repo: &gix::Repository,
    ws: &but_graph::Workspace,
    branches: &[String],
    target_display: &str,
    scope: LandScope<'_>,
) -> anyhow::Result<Vec<String>> {
    // Covered marks are not independent roots, but the user confirmed their tips too.
    if let LandScope::Selection(_, _, marked) = scope {
        for (name, tip) in marked {
            if peel_ref(repo, &format!("refs/heads/{name}"))? != Some(*tip) {
                bail_precondition!("Marked branch `{name}` changed. Review the landing again.");
            }
        }
    }
    let mut landed = Vec::new();
    for branch in branches {
        let lower_segments =
            validate_branch_landing(repo, ws, branch, branches, target_display, scope)?;
        for name in std::iter::once(branch.clone()).chain(lower_segments) {
            if !landed.contains(&name) {
                landed.push(name);
            }
        }
    }
    Ok(landed)
}

/// Refuse landing `branch` if it would publish stack segments the request didn't opt into, or
/// conflicted commits. `requested` is every branch of the land request.
///
/// Explicit branch requests must name every lower segment or opt into the whole stack.
/// A TUI selection instead confirms the named and unnamed ancestors of each selected tip.
/// It leaves segments above the selection applied.
///
/// With `whole_stack`, `branch` must be the top of its stack, or have only requested segments above
/// it, so `--whole-stack` always means "the entire stack lands", never a partial land that strands
/// the segments above. Conflicted commits are refused in everything the tip would publish (the same
/// guard `but push` applies before sending commits to a remote).
///
/// Returns the named segments that land together with `branch`. A branch outside every lane is
/// refused, as none of these checks could run on it.
fn validate_branch_landing(
    repo: &gix::Repository,
    ws: &but_graph::Workspace,
    branch: &str,
    requested: &[String],
    target_display: &str,
    scope: LandScope<'_>,
) -> anyhow::Result<Vec<String>> {
    let Some(scan) = scan_stack(repo, ws, branch)? else {
        bail_precondition!(
            "Refusing to land `{branch}`: it is not in the workspace. Apply or check out the branch first."
        );
    };
    let lower = validate_landing_scope(branch, requested, target_display, scope, scan)?;
    // It would stop the rebase of the remaining branches, which only comes once this landed.
    but_core::branch::ensure_all_readable(repo)?;
    Ok(lower)
}

fn validate_landing_scope(
    branch: &str,
    requested: &[String],
    target_display: &str,
    scope: LandScope<'_>,
    scan: StackScan,
) -> anyhow::Result<Vec<String>> {
    if let LandScope::Selection(selection, _, _)
    | LandScope::Branches {
        disclosure: Some(selection),
        ..
    } = scope
    {
        let (_, disclosed) = selection
            .iter()
            .find(|(name, _)| name == branch)
            .context("Missing landing disclosure")?;
        if scan.other_commits.len() > disclosed.other_commit_count
            || scan
                .lower_segments
                .iter()
                .any(|name| !disclosed.segments.contains(name))
        {
            bail_precondition!("The branches below `{branch}` changed. Review the landing again.");
        }
    }
    if let Some(workspace_commit) = &scan.workspace_commit {
        bail_precondition!(
            "Refusing to land `{branch}`: it is built on GitButler's workspace commit, which would \
             also be published to {target_display} with every branch applied in it. To land only \
             the commits on top of it, first run `git rebase --onto {target_display} \
             {workspace_commit}` where `{branch}` is checked out.",
        );
    }
    let is_requested = |name: &String| requested.contains(name);

    // Judge "top of the stack" by position, not by names: a segment whose branch ref was deleted
    // still holds commits that "land the entire stack" would have to include.
    let covered_from_above = !scan.unnamed_upper && scan.upper_segments.iter().all(is_requested);
    if matches!(
        scope,
        LandScope::Branches {
            whole_stack: true,
            ..
        }
    ) && scan.has_upper
        && !covered_from_above
    {
        if let Some(top) = scan.upper_segments.first() {
            bail_precondition!(
                "Refusing to land `{branch}` with --whole-stack: it is not the top of its stack. \
                 --whole-stack lands the entire stack; name its top segment `{top}` instead.",
            );
        }
        bail_precondition!(
            "Refusing to land `{branch}` with --whole-stack: it is not the top of its stack — \
             unnamed segment(s) with commits sit above it (their branch refs no longer exist), so \
             landing `{branch}` would not land the entire stack.",
        );
    }

    if matches!(
        scope,
        LandScope::Branches {
            whole_stack: false,
            ..
        }
    ) {
        let unrequested_lower: Vec<&str> = scan
            .lower_segments
            .iter()
            .filter(|name| !is_requested(name))
            .map(String::as_str)
            .collect();
        if let Some(bottom) = scan.lower_segments.last()
            && !unrequested_lower.is_empty()
        {
            bail_precondition!(
                "Refusing to land `{branch}`: it is stacked on top of {} other segment(s) ({}) \
                 whose commits would also be published to {target_display}. Land the bottom \
                 segment `{bottom}`, or pass --whole-stack to land `{branch}` together with \
                 everything below it.",
                unrequested_lower.len(),
                unrequested_lower.join(", "),
            );
        }
        // Commits shared with a requested branch land with it.
        let unrequested_other: Vec<_> = scan
            .other_commits
            .iter()
            .filter(|(_, sharers)| sharers.is_empty() || !sharers.iter().any(is_requested))
            .cloned()
            .collect();
        if let Some(commits) = describe_other_commits(&unrequested_other) {
            bail_precondition!(
                "Refusing to land `{branch}`: {commits} would also be published to \
                 {target_display}. Pass --whole-stack to land `{branch}` together with \
                 everything below it.",
            );
        }
    }
    if !scan.conflicted.is_empty() {
        bail_precondition!(
            "Cannot land `{branch}`: it would publish {} conflicted commit{} ({}). \
             Resolve them first with `but resolve <commit>`.",
            scan.conflicted.len(),
            if scan.conflicted.len() == 1 { "" } else { "s" },
            scan.conflicted.join(", "),
        );
    }
    // Desktop callers authorize publishing a stack, but supply no list of
    // lower refs approved for remote deletion. Only clean up explicit roots.
    if matches!(
        scope,
        LandScope::Branches {
            disclosure: None,
            ..
        }
    ) {
        return Ok(Vec::new());
    }
    // Branches a worktree was started from, in other lanes, keep their remote copies.
    let StackScan {
        lower_segments,
        lane_below,
        ..
    } = scan;
    Ok(lower_segments
        .into_iter()
        .filter(|name| lane_below.contains(name))
        .collect())
}

/// Fetch the target's fetch remote and record the outcome on the project, mirroring the
/// bookkeeping `fetch_from_remotes` performs so `last_fetched` and auto-fetch scheduling stay
/// accurate for targeted fetches too.
fn fetch_target_remote(ctx: &Context, remote: &str) -> anyhow::Result<()> {
    use anyhow::Context as _;

    let result = ctx.fetch(remote, Some("land".to_string()));
    let timestamp = std::time::SystemTime::now();
    let project_data_last_fetched = match &result {
        Ok(()) => gitbutler_project::FetchResult::Fetched { timestamp },
        Err(err) => gitbutler_project::FetchResult::Error {
            timestamp,
            error: err.to_string(),
        },
    };
    gitbutler_project::update(gitbutler_project::UpdateRequest {
        project_data_last_fetched: Some(project_data_last_fetched),
        ..gitbutler_project::UpdateRequest::default_with_id(ctx.legacy_project.id.clone())
    })
    .context("failed to update project with last fetched timestamp")?;
    result
}

/// What landing `branch` would publish beyond the branch's own segment, for callers that must
/// describe a whole-stack land before invoking [`branch_land`]. Empty when nothing is below
/// `branch` or it is in no lane.
#[derive(Debug, Clone, Default)]
pub struct LowerStack {
    /// Named segments below `branch`, top to bottom.
    pub segments: Vec<String>,
    /// Describes the commits below `branch` outside `segments`, as their branch ref no longer exists
    /// or has newer commits — published all the same, so confirmations must disclose them.
    pub other_commits: Option<String>,
    /// How many commits `other_commits` describes. A landing confirmed with fewer is refused.
    pub other_commit_count: usize,
}

/// The [`LowerStack`] landing `branch` would publish along with it.
pub fn lower_stack(ctx: &mut Context, branch: &str) -> anyhow::Result<LowerStack> {
    recover_tracking_ref(ctx)?;
    let guard = ctx.exclusive_worktree_access();
    let (repo, ws, _db) = ctx.workspace_and_db_with_perm(guard.read_permission())?;
    Ok(scan_stack(&repo, &ws, branch)?
        .map(|scan| LowerStack {
            segments: scan.lower_segments,
            other_commits: describe_other_commits(&scan.other_commits),
            other_commit_count: scan.other_commits.len(),
        })
        .unwrap_or_default())
}

/// `branch`'s position in its stack as the landing guards see it.
#[derive(Default)]
struct StackScan {
    /// Named segments above `branch`, top of the stack first. Non-empty means landing `branch`
    /// would leave these stranded above a moved target.
    upper_segments: Vec<String>,
    /// Whether any segment sits above `branch` in its stack, named or not.
    has_upper: bool,
    /// Whether any segment above `branch` has no name (its branch ref was deleted).
    unnamed_upper: bool,
    /// Every local branch whose tip landing `branch` publishes: the named segments below it, top to
    /// bottom, followed by any other branch the graph places on a published commit.
    lower_segments: Vec<String>,
    /// The commits the tip publishes outside `branch` and the segments in `lower_segments`, in
    /// publishing order: on unnamed segments or off their first-parent paths, or shared with the
    /// other branches listed along with them.
    other_commits: Vec<(gix::ObjectId, Vec<String>)>,
    /// The named segments below `branch` in its own lane.
    lane_below: Vec<String>,
    /// Short hashes of the conflicted commits among everything the branch's tip publishes.
    conflicted: Vec<String>,
    /// Short hash of the workspace commit `branch` is built on. It merges every applied branch.
    workspace_commit: Option<String>,
}

/// Locate `branch` in the graph workspace, or `None` when no lane (an applied stack or a linked
/// worktree) has a segment by that name.
///
/// The stack layout (what sits above `branch`, and which segments are unnamed) comes from the
/// workspace projection, and is only used to refuse. What the tip publishes, which authorizes the
/// push, doesn't: it's everything reachable from the branch but not from the target, walked in
/// Git, and the branches landing with it are every local branch in the graph that points into that
/// set. So a branch the lossy projection drops can't slip onto the target unrequested.
fn scan_stack(
    repo: &gix::Repository,
    ws: &but_graph::Workspace,
    branch: &str,
) -> anyhow::Result<Option<StackScan>> {
    // Segments are ordered top of the stack first, so everything after `pos` is published along
    // with the branch's tip and everything before it sits on top of the branch.
    for segments in ws.lanes().map(|lane| lane.segments()) {
        let Some(pos) = segments
            .iter()
            .position(|s| segment_short_name(s).as_deref() == Some(branch))
        else {
            continue;
        };

        let published = published_commits(repo, &ws.graph.project_meta, branch)?;
        let upper_segments: Vec<String> = segments[..pos]
            .iter()
            .filter_map(segment_short_name)
            .collect();
        let mut lower_segments = Vec::new();
        let published_ids: std::collections::HashSet<_> = published.iter().copied().collect();
        let mut named_tips: Vec<_> = published.first().copied().into_iter().collect();
        let target_branch = ws
            .graph
            .project_meta
            .target_ref
            .as_ref()
            .map(|target| target.as_local_full_name_ref().shorten().to_string());
        // Without commits of its own, everything `branch` publishes is another branch's, like
        // that of a worktree started at its tip in another lane.
        let owns_nothing = segments[pos].commits.is_empty();
        for name in graph_local_branches(&ws.graph) {
            // Disclose unpublished local target work even at an equal tip.
            // Other equal tips require a lower segment rather than a peer.
            if name == branch {
                continue;
            }
            if let Some(tip) = peel_ref(repo, &format!("refs/heads/{name}"))?
                && published_ids.contains(&tip)
                && (target_branch.as_ref() == Some(&name)
                    || owns_nothing
                    || published.first() != Some(&tip)
                    || segments[pos + 1..]
                        .iter()
                        .any(|segment| segment_short_name(segment).as_ref() == Some(&name)))
            {
                named_tips.push(tip);
                lower_segments.push(name);
            }
        }

        // Use lane order only for presentation, after verifying membership in Git.
        lower_segments.sort_by_key(|name| {
            segments[pos + 1..]
                .iter()
                .position(|segment| segment_short_name(segment).as_ref() == Some(name))
                .unwrap_or(usize::MAX)
        });
        // Follow the first-parent history of each named tip. Anything else
        // published (including deleted merge parents) has no disclosed name.
        // Anonymous worktree boundaries remain unnamed even on a named path.
        let published_ids_all = published_ids.clone();
        let mut unnamed = published_ids;
        for tip in named_tips {
            let mut next = Some(tip);
            while let Some(id) = next {
                if !unnamed.remove(&id) {
                    break;
                }
                next = repo
                    .find_commit(id)?
                    .parent_ids()
                    .next()
                    .map(|id| id.detach());
            }
        }
        let anonymous: std::collections::HashSet<_> = ws
            .segments()
            .filter(|segment| segment_short_name(segment).is_none())
            .flat_map(|segment| segment.commits.iter().map(|commit| commit.id))
            .collect();
        // Each commit published outside `branch` and `lower_segments`, with the branches sharing it.
        let mut sharing: std::collections::HashMap<gix::ObjectId, Vec<String>> = published
            .iter()
            .copied()
            .filter(|id| unnamed.contains(id) || anonymous.contains(id))
            .map(|id| (id, Vec::new()))
            .collect();
        // A worktree started from another branch publishes that branch's commits too, though its
        // tip has newer ones. `branch` may also have no commits of its own and point into another
        // segment, as after `git switch -c next <branch>` and a commit on `next`: those below its
        // tip are its own.
        let tip = published.first().copied();
        for segment in ws.segments() {
            let Some(name) = segment_short_name(segment) else {
                continue;
            };
            if name == branch
                || lower_segments.contains(&name)
                || segment.commits.iter().any(|c| Some(c.id) == tip)
            {
                continue;
            }
            for commit in &segment.commits {
                if published_ids_all.contains(&commit.id) {
                    let sharers = sharing.entry(commit.id).or_default();
                    if !sharers.contains(&name) {
                        sharers.push(name.clone());
                    }
                }
            }
        }
        let other_commits: Vec<_> = published
            .iter()
            .filter_map(|id| sharing.remove_entry(id))
            .collect();
        let workspace_commit = published
            .iter()
            .copied()
            .find(|id| {
                but_workspace::WorkspaceCommit::from_id(id.attach(repo))
                    .is_ok_and(|commit| commit.is_managed())
            })
            .map(|id| id.attach(repo).shorten_or_id().to_string());
        let mut conflicted = Vec::new();
        for id in &published {
            if but_core::Commit::from_id(id.attach(repo))?.is_conflicted() {
                conflicted.push(id.attach(repo).shorten_or_id().to_string());
            }
        }

        return Ok(Some(StackScan {
            upper_segments,
            has_upper: pos > 0,
            unnamed_upper: segments[..pos]
                .iter()
                .any(|s| segment_short_name(s).is_none()),
            lane_below: segments[pos + 1..]
                .iter()
                .filter_map(segment_short_name)
                .collect(),
            lower_segments,
            other_commits,
            conflicted,
            workspace_commit,
        }));
    }
    Ok(None)
}

/// Describe `other_commits` for a confirmation or refusal, as [`LowerStack::other_commits`].
fn describe_other_commits(other_commits: &[(gix::ObjectId, Vec<String>)]) -> Option<String> {
    let mut sharers: Vec<&String> = Vec::new();
    for name in other_commits.iter().flat_map(|(_, names)| names) {
        if !sharers.contains(&name) {
            sharers.push(name);
        }
    }
    let count = other_commits.len();
    (count > 0).then(|| {
        if sharers.is_empty() {
            format!("{count} commit(s) on unnamed segment(s) below it")
        } else {
            let sharers: Vec<&str> = sharers.iter().map(|name| name.as_str()).collect();
            format!("{count} commit(s) it shares with {}", sharers.join(", "))
        }
    })
}

/// Capture the target used to determine which commits a landing would publish.
pub fn landing_target(ctx: &mut Context) -> anyhow::Result<LandingTarget> {
    {
        let mut guard = ctx.exclusive_worktree_access();
        ctx.reload_repo_and_invalidate_workspace(guard.write_permission())?;
    }
    recover_tracking_ref(ctx)?;
    let guard = ctx.exclusive_worktree_access();
    let (repo, ws, _db) = ctx.workspace_and_db_with_perm(guard.read_permission())?;
    Ok(LandingTarget {
        destination: LandingDestination::read(&repo, &ws.graph.project_meta)?,
        tip: target_tip(&repo, &ws.graph.project_meta)?,
    })
}

fn recover_tracking_ref(ctx: &mut Context) -> anyhow::Result<()> {
    // Confirmation runs before branch_land performs its normal fetch. Recover a
    // missing tracking ref before computing which ancestors would be published.
    let missing_remote = {
        let guard = ctx.exclusive_worktree_access();
        let (repo, ws, _db) = ctx.workspace_and_db_with_perm(guard.read_permission())?;
        ensure_supported_target_upstream(&ws.graph.project_meta, &repo)?;
        match ws.graph.project_meta.remote_target_ref(&repo)? {
            Some(remote) if repo.try_find_reference(remote.as_ref())?.is_none() => {
                let (name, _) = but_core::extract_remote_name_and_short_name(
                    remote.as_ref(),
                    &repo.remote_names(),
                )
                .context("Missing target fetch remote")?;
                Some(name)
            }
            _ => None,
        }
    };
    if let Some(remote) = missing_remote {
        fetch_target_remote(ctx, &remote)?;
        let mut guard = ctx.exclusive_worktree_access();
        ctx.reload_repo_and_invalidate_workspace(guard.write_permission())?;
    }
    Ok(())
}

fn target_tip(
    repo: &gix::Repository,
    project_meta: &but_core::ref_metadata::ProjectMeta,
) -> anyhow::Result<gix::ObjectId> {
    let target_ref = match project_meta.remote_target_ref(repo)? {
        Some(remote) => remote,
        None => project_meta
            .target_ref_or_err()?
            .as_local_full_name_ref()
            .to_owned(),
    };
    match repo.try_find_reference(target_ref.as_ref())? {
        Some(reference) => Ok(reference.into_fully_peeled_id()?.detach()),
        None => bail!("Missing landing target {target_ref}"),
    }
}

/// The commits landing `branch` publishes, tip first: those reachable from it but not from the
/// target as it is now. The target is its remote-tracking ref, or the local target branch when it
/// has no upstream.
fn published_commits(
    repo: &gix::Repository,
    project_meta: &but_core::ref_metadata::ProjectMeta,
    branch: &str,
) -> anyhow::Result<Vec<gix::ObjectId>> {
    let Some(tip) = peel_ref(repo, &format!("refs/heads/{branch}"))? else {
        bail!("Branch {branch} not found");
    };
    let target_tip = target_tip(repo, project_meta)?;
    Ok(repo
        .rev_walk([tip])
        .with_hidden([target_tip])
        .all()?
        .map(|info| info.map(|info| info.id))
        .collect::<Result<_, _>>()?)
}

/// Every local branch the graph knows about, by short name: the names of its segments and the refs
/// on its commits.
fn graph_local_branches(graph: &but_graph::Graph) -> Vec<String> {
    let mut names = Vec::new();
    for sidx in graph.segments() {
        let segment = &graph[sidx];
        let refs = segment.ref_name().into_iter().chain(
            segment
                .commits
                .iter()
                .flat_map(|commit| commit.refs.iter().map(|r| r.ref_name.as_ref())),
        );
        for ref_name in refs {
            if ref_name.category() != Some(gix::refs::Category::LocalBranch) {
                continue;
            }
            let name = ref_name.shorten().to_string();
            if !names.contains(&name) {
                names.push(name);
            }
        }
    }
    names
}

/// The short local-branch name of a segment, or `None` if the segment isn't a named local branch.
fn segment_short_name(segment: &but_graph::workspace::StackSegment) -> Option<String> {
    let ref_name = &segment.ref_info.as_ref()?.ref_name;
    (ref_name.category() == Some(gix::refs::Category::LocalBranch))
        .then(|| ref_name.shorten().to_string())
}

/// The current workspace state with no commit rewrites, for paths that return without reconciling.
/// Invalidates the cached workspace first so the state reflects the freshly-fetched target rather
/// than the pre-fetch graph.
fn current_workspace_state(ctx: &mut Context) -> anyhow::Result<WorkspaceState> {
    ctx.invalidate_workspace_cache()?;
    let mut meta = ctx.meta()?;
    let guard = ctx.exclusive_worktree_access();
    let (repo, ws, mut db) = ctx.workspace_and_db_mut_with_perm(guard.read_permission())?;
    WorkspaceState::from_workspace_with_db(
        &ws,
        &mut meta,
        &repo,
        std::collections::BTreeMap::new(),
        Vec::new(),
        &mut db,
    )
}

/// Peel a ref to its commit id, or `None` if it doesn't exist.
fn peel_ref(repo: &gix::Repository, name: &str) -> anyhow::Result<Option<gix::ObjectId>> {
    Ok(match repo.try_find_reference(name)? {
        Some(reference) => Some(reference.into_fully_peeled_id()?.detach()),
        None => None,
    })
}

/// A rewritten target can expose previously integrated work even when the
/// confirmed branch tips are unchanged. Whole-stack requests need this guard too.
fn ensure_target_progress(
    repo: &gix::Repository,
    previous: Option<gix::ObjectId>,
    current: gix::ObjectId,
) -> anyhow::Result<()> {
    if let Some(previous) = previous
        && !repo.is_ancestor(previous, current)?
    {
        bail_precondition!("Target history changed. Review the landing again.");
    }
    Ok(())
}

#[test]
fn retry_accepts_advances_but_refuses_a_rewind() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    gix::init(tmp.path())?;
    let repo = but_testsupport::open_repo(tmp.path())?;
    let tree = repo.object_hash().empty_tree();
    let base = repo
        .commit(
            "refs/heads/base",
            "base",
            tree,
            std::iter::empty::<gix::ObjectId>(),
        )?
        .detach();
    let integrated = repo
        .commit("refs/heads/main", "integrated lower branch", tree, [base])?
        .detach();
    ensure_target_progress(&repo, None, base)?;
    ensure_target_progress(&repo, Some(base), integrated)?;
    ensure_target_progress(&repo, Some(integrated), integrated)?;
    assert!(ensure_target_progress(&repo, Some(integrated), base).is_err());
    Ok(())
}

/// Peel the fetch remote's target tracking ref to its commit, if it exists.
fn peel_target_tip(
    repo: &gix::Repository,
    fetch_remote_name: &str,
    target_branch_name: &str,
) -> anyhow::Result<Option<gix::ObjectId>> {
    peel_ref(
        repo,
        &format!("refs/remotes/{fetch_remote_name}/{target_branch_name}"),
    )
}

/// The merge base of `a` and `b`, or `None` when they share no common ancestor.
fn merge_base_opt(
    repo: &gix::Repository,
    a: gix::ObjectId,
    b: gix::ObjectId,
) -> anyhow::Result<Option<gix::ObjectId>> {
    Ok(repo.merge_base(a, b)?.map(gix::Id::detach))
}

#[test]
fn merge_base_distinguishes_unrelated_history_from_missing_objects() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    gix::init(tmp.path())?;
    let repo = but_testsupport::open_repo(tmp.path())?;
    let root = |name: &str| {
        repo.commit(
            name,
            name,
            repo.object_hash().empty_tree(),
            std::iter::empty::<gix::ObjectId>(),
        )
        .map(gix::Id::detach)
    };
    let first = root("refs/heads/first")?;
    let second = root("refs/heads/second")?;
    assert_eq!(
        merge_base_opt(&repo, first, second)?,
        None,
        "unrelated roots have no merge base"
    );
    assert!(
        merge_base_opt(&repo, first, repo.object_hash().null()).is_err(),
        "a missing object is a traversal failure, not unrelated history"
    );
    Ok(())
}

/// Decide whether `remote_url` points at the repository we're sitting in (a `gb-local` self-remote)
/// so we can move local refs instead of pushing over the network.
fn remote_points_at_current_repo(repo: &gix::Repository, remote_url: &str) -> anyhow::Result<bool> {
    if remote_url.contains("://") || remote_url.starts_with("git@") {
        return Ok(false);
    }

    let workdir = repo.workdir().unwrap_or(repo.git_dir());
    let remote_path = Path::new(remote_url);
    let remote_path = if remote_path.is_absolute() {
        remote_path.to_path_buf()
    } else {
        workdir.join(remote_path)
    };

    let Ok(remote_path) = remote_path.canonicalize() else {
        return Ok(false);
    };
    let workdir = workdir.canonicalize()?;
    let git_dir = repo.git_dir().canonicalize()?;

    Ok(remote_path == workdir || remote_path == git_dir)
}

#[test]
fn middle_selection_can_confirm_unnamed_ancestors_without_landing_the_top() {
    let scan = || StackScan {
        upper_segments: vec!["top".into()],
        has_upper: true,
        unnamed_upper: false,
        lower_segments: vec!["bottom".into()],
        lane_below: vec!["bottom".into()],
        other_commits: vec![(gix::ObjectId::null(gix::hash::Kind::Sha1), Vec::new())],
        ..Default::default()
    };
    let requested = ["middle".into()];
    let validate =
        |scope| validate_landing_scope("middle", &requested, "origin/main", scope, scan());
    let selection = [(
        "middle".into(),
        LowerStack {
            segments: vec!["bottom".into()],
            other_commits: Some("1 commit(s) on unnamed segment(s) below it".into()),
            other_commit_count: 1,
        },
    )];
    let marked = std::collections::HashMap::new();
    let target = &LandingTarget {
        destination: LandingDestination {
            branch: "main".into(),
            remote: None,
            fetch_url: None,
            push_url: None,
        },
        tip: gix::ObjectId::null(gix::hash::Kind::Sha1),
    };
    assert_eq!(
        validate(LandScope::Selection(&selection, target, &marked)).unwrap(),
        ["bottom"]
    );
    let stale = [(
        "middle".into(),
        LowerStack {
            segments: vec!["bottom".into()],
            ..Default::default()
        },
    )];
    assert!(validate(LandScope::Selection(&stale, target, &marked)).is_err());
    let err = validate(LandScope::Branches {
        whole_stack: true,
        target: None,
        disclosure: None,
    })
    .unwrap_err();
    assert!(
        err.to_string().contains("not the top of its stack"),
        "{err}"
    );
}

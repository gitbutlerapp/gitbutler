use std::collections::BTreeSet;

use anyhow::{Context as _, bail, ensure};
use but_core::{
    ObjectStorageExt, RepositoryExt, ref_metadata,
    ref_metadata::{
        Workspace,
        WorkspaceCommitRelation::{Merged, Outside},
    },
};
use but_core::{
    WORKSPACE_REF_NAME,
    ref_metadata::{StackId, StackKind},
};
use but_error::bail_precondition;
use but_graph::{SegmentIndex, init::Overlay, petgraph::Direction, workspace::WorkspaceKind};
use but_rebase::graph_rebase::{Editor, LookupStep as _, Pick, Step, SuccessfulRebase};
use gix::{
    prelude::ObjectIdExt,
    reference::Category,
    refs::{
        FullNameRef, Target,
        transaction::{PreviousValue, RefEdit},
    },
};
use tracing::instrument;

use crate::branch::{setup_local_tracking_configuration, try_find_validated_ref};
use crate::{
    WorkspaceCommit,
    branch::{anon_stacks, ensure_no_missing_stacks},
    commit::merge::Tip,
    editor_workspace::enter_workspace,
    ref_info::WorkspaceExt,
};

/// A stack that conflicted while applying a branch.
#[derive(Clone)]
pub struct ConflictingStack {
    /// The stable id of the stack in workspace metadata.
    pub id: StackId,
    /// The tip branch name of the stack.
    /// Currently we require it to be named.
    pub ref_name: gix::refs::FullName,
}

impl std::fmt::Debug for ConflictingStack {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ConflictingStack")
            .field("id", &self.id)
            .field("ref_name", &self.ref_name.to_string())
            .finish()
    }
}

/// Attached to the error of [apply_stack()] if the branch shares commits with a stack of the
/// workspace, so callers can tell it apart from other failures.
#[derive(Debug, Clone)]
pub struct OverlapErrorContext {
    /// The branch that couldn't be applied.
    pub branch: gix::refs::FullName,
}

impl std::fmt::Display for OverlapErrorContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "'{}' overlaps with a stack of the workspace",
            self.branch.shorten()
        )
    }
}

/// What kind of apply operation completed.
#[derive(Debug, Copy, Clone, PartialEq, Eq, serde::Serialize)]
#[cfg_attr(feature = "export-schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub enum OutcomeStatus {
    /// The branch was already active in the current workspace, so nothing changed.
    AlreadyApplied,
    /// The branch was applied or recorded in the workspace.
    Applied,
    /// A workspace merge was attempted and conflicts prevented persistence.
    ConflictAborted,
}
#[cfg(feature = "export-schema")]
but_schemars::register_sdk_type!(OutcomeStatus);

impl OutcomeStatus {
    /// The stable lower-camel-case name used by machine-readable CLI output.
    pub fn as_str(self) -> &'static str {
        match self {
            OutcomeStatus::AlreadyApplied => "alreadyApplied",
            OutcomeStatus::Applied => "applied",
            OutcomeStatus::ConflictAborted => "conflictAborted",
        }
    }

    /// Whether this status represents a persisted repository/workspace mutation.
    pub fn persisted_mutation(self) -> bool {
        matches!(self, OutcomeStatus::Applied)
    }
}

/// Returned by [apply()].
pub struct Outcome {
    /// The workspace as it looks like now.
    ///
    /// The returned workspace can also be a proposed state that was not persisted because
    /// there was a conflict. Check [Outcome::conflicting_stacks]
    /// and [Outcome::status] to tell whether anything was actually persisted.
    pub workspace: but_graph::Workspace,
    pub status: OutcomeStatus,
    /// The branch(es) that were activated or recorded by the operation.
    ///
    /// This is empty when `apply()` did not persist any branch, including when the branch was already
    /// present in the workspace or when workspace merge conflicts aborted the operation. Use [Outcome::status]
    /// to distinguish applied, no-op, and conflict-aborted outcomes.
    ///
    /// If a remote tracking branch is given to apply, it will actually apply its local tracking branch, which is created on demand as well.
    /// Further, if there is no target or if the current branch isn't the target branch, then the current branch and the given one
    /// will be applied. The current branch is listed here too, unless workspace metadata already had it applied.
    pub applied_branches: Vec<gix::refs::FullName>,
    /// Stacks that conflicted while trying to apply the branch.
    ///
    /// Each entry includes the stable stack id and its tip ref name, so callers don't have to
    /// recover names from the returned workspace graph.
    pub conflicting_stacks: Vec<ConflictingStack>,
}

impl Outcome {
    /// Return `true` if apply performed work that should be visible to callers, including metadata-only repairs.
    /// This is `false` only for a true already-applied no-op.
    pub fn workspace_changed(&self) -> bool {
        !matches!(self.status, OutcomeStatus::AlreadyApplied)
    }
}

impl std::fmt::Debug for Outcome {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Outcome {
            workspace: _,
            status: _,
            conflicting_stacks,
            applied_branches,
        } = self;
        let mut f = f.debug_struct("Outcome");
        f.field("workspace_changed", &self.workspace_changed())
            .field(
                "applied_branches",
                &format!(
                    "[{}]",
                    applied_branches
                        .iter()
                        .map(|rn| rn.to_string())
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            );
        if !conflicting_stacks.is_empty() {
            f.field("conflicting_stacks", conflicting_stacks);
        }
        f.finish()
    }
}

/// Options for [apply()].
#[derive(Default, Debug, Clone)]
pub struct Options {
    /// Create new stack id, which by default is a function that generates a new StackId.
    pub new_stack_id: Option<fn(&gix::refs::FullNameRef) -> StackId>,
    /// By default applying branches that are already applied is considered an error. Setting this
    /// to `true` changes that so if we're not in a workspace, applying already applied branches is
    /// allowed.
    ///
    /// The apply follows the normal apply path, as if the branch wasn't applied.
    ///
    /// The use case for this is to go from single branch mode to workspace mode. If we're in SBM
    /// with branch `foo` applied and we apply `foo` with
    /// `allow_applying_already_applied_branch_when_outside_workspace` set to `true`, we'll be put
    /// into a workspace with only `foo` applied, regardless which branches were previously
    /// applied.
    pub allow_applying_already_applied_branch_when_outside_workspace: bool,
}

/// Returned by [apply_stack()].
pub struct ApplyStackOutcome<'ws, 'db> {
    /// The rebase that applies the stack once materialized.
    pub rebase: SuccessfulRebase<'ws, 'db>,
    /// Whether materializing `rebase` changes the workspace.
    pub status: OutcomeStatus,
    /// The branch(es) that become lanes once `rebase` is materialized.
    pub applied_branches: Vec<gix::refs::FullName>,
    /// The tracking configuration of a local tracking branch that `rebase` creates, to be written
    /// once `rebase` was materialized.
    pub tracking: Option<LocalTracking>,
}

/// A local branch created to track a remote-tracking branch.
pub struct LocalTracking {
    local: gix::refs::FullName,
    remote: gix::refs::FullName,
}

impl LocalTracking {
    /// Configure the local branch to track the remote-tracking branch in `repo`.
    pub fn write(&self, repo: &gix::Repository) -> anyhow::Result<()> {
        let (config, _) =
            setup_local_tracking_configuration(repo, self.local.as_ref(), self.remote.as_ref())?;
        but_core::git_config::commit_and_flush(config)
    }
}

/// Ensure that `branch` is a parent of the workspace commit, at `order` among its parents if it
/// isn't one yet, or as its last parent if `order` is `None` or past the end.
///
/// If there is no workspace commit, one is first created with `HEAD` as its parent.
///
/// For each parent of the workspace commit P, `target..branch` must have no commits in common with
/// `target..P`, or the error carries an [`OverlapErrorContext`].
///
/// If `branch` is a remote-tracking branch, its local tracking branch is applied instead. If that
/// doesn't exist, it's created at the remote-tracking commit, and its tracking configuration is
/// returned to be written after materializing.
pub fn apply_stack<'ws, 'meta>(
    editor: Editor<'ws, 'meta>,
    branch: &FullNameRef,
    order: impl Into<Option<usize>>,
) -> anyhow::Result<ApplyStackOutcome<'ws, 'meta>> {
    apply_stack_inner(editor, branch, order.into(), false)
}

/// Restore a saved stack unless its tip is already reachable in a workspace lane.
/// Unlike an explicit apply, shared history alone doesn't prevent restoring a distinct tip.
pub fn apply_saved_stack<'ws, 'meta>(
    editor: Editor<'ws, 'meta>,
    branch: &FullNameRef,
    order: impl Into<Option<usize>>,
) -> anyhow::Result<ApplyStackOutcome<'ws, 'meta>> {
    apply_stack_inner(editor, branch, order.into(), true)
}

#[instrument(skip(editor, order), err(Debug))]
fn apply_stack_inner<'ws, 'meta>(
    editor: Editor<'ws, 'meta>,
    branch: &FullNameRef,
    order: Option<usize>,
    restoring: bool,
) -> anyhow::Result<ApplyStackOutcome<'ws, 'meta>> {
    let (branch, remote_tracking_branch) = if branch.category() == Some(Category::RemoteBranch) {
        // Symbolic ones, `origin/HEAD` say, would make a local branch of the name they point through.
        if try_find_validated_ref(editor.repo(), branch, "apply")?.is_none() {
            bail!("Cannot apply non-existing branch '{}'", branch.shorten());
        }
        let Some((local_tracking_branch, _remote)) = editor
            .repo()
            .upstream_branch_and_remote_for_tracking_branch(branch)?
        else {
            bail_precondition!("Couldn't find remote refspecs that would match '{branch}'");
        };
        (local_tracking_branch, Some(branch))
    } else if branch.category() == Some(Category::LocalBranch) {
        (branch.to_owned(), None)
    } else {
        bail_precondition!("Can only apply local or remote-tracking branches, got '{branch}'");
    };
    let branch = branch.as_ref();

    let target = editor
        .target_selector()
        .map(|target| editor.find_commit_target(target))
        .transpose()?
        .map(|(_, target_commit)| target_commit.id);

    // If HEAD was not a parent of the workspace commit, it needs to be reported as applied. This
    // duplicates some of the work in enter_workspace. Figure out if this can be moved there.
    let head_name = match editor
        .head()
        .map(|head| editor.lookup_step(head))
        .transpose()?
    {
        Some(Step::Reference { refname, .. }) => Some(refname),
        Some(Step::Pick(_) | Step::None) | None => None,
    };
    let mut applied_branches: Vec<gix::refs::FullName> = head_name
        .filter(|head| {
            head.as_bstr() != WORKSPACE_REF_NAME
                && Some(head.as_ref()) != editor.target_ref()
                && head.as_ref() != branch
        })
        .into_iter()
        .collect();

    let workspace_commit_created = editor
        .workspace_reference()
        .and_then(|workspace_reference| editor.workspace_commit(workspace_reference))
        .is_none();
    let (rebase, workspace_commit) = enter_workspace(editor)?;
    let mut editor = rebase.into_editor();

    let mut tracking = None;

    // `branch_selector` needs to be Option because until we know that we are actually applying
    // something, we don't want to create one if it doesn't already exists.
    let (branch_selector, branch_commit_selector, branch_commit_id) =
        match editor.try_select_reference(branch) {
            Some(branch_selector) => {
                let (branch_commit_selector, branch_commit) =
                    editor.find_commit_target(branch_selector)?;
                (
                    Some(branch_selector),
                    branch_commit_selector,
                    branch_commit.id,
                )
            }
            None => {
                let repo = editor.repo();
                let branch_commit_id =
                    match (repo.try_find_reference(branch)?, remote_tracking_branch) {
                        (Some(mut reference), _) => reference.peel_to_commit()?.id,
                        (None, Some(remote_tracking_branch)) => {
                            tracking = Some(LocalTracking {
                                local: branch.to_owned(),
                                remote: remote_tracking_branch.to_owned(),
                            });
                            repo.find_reference(remote_tracking_branch)?
                                .peel_to_commit()?
                                .id
                        }
                        (None, None) => {
                            bail!("Cannot apply non-existing branch '{}'", branch.shorten())
                        }
                    };
                let branch_commit_selector = match editor.try_select_commit(branch_commit_id) {
                    Some(branch_commit_selector) => branch_commit_selector,
                    None => {
                        // The branch is outside of the graph the editor knows, so keep its history as is.
                        let mut pick = Pick::new_pick(branch_commit_id);
                        pick.preserved_parents =
                            Some(editor.find_commit(branch_commit_id)?.parents.to_vec());
                        pick.mutable = false;
                        editor.add_step(Step::Pick(pick))?
                    }
                };
                // The reference is only added once the branch becomes a lane, so a local tracking
                // branch isn't created for nothing.
                (None, branch_commit_selector, branch_commit_id)
            }
        };
    let already_applied = Some(branch) == editor.target_ref()
        || 'already_applied: {
            for (parent_selector, _order) in editor.direct_parents(workspace_commit)? {
                if Some(parent_selector) == branch_selector {
                    break 'already_applied true;
                }
            }
            false
        };
    if already_applied {
        // Branch is already applied, perhaps through enter_workspace() (or even before this
        // function was invoked)
        return Ok(ApplyStackOutcome {
            rebase: editor.rebase()?,
            status: if workspace_commit_created {
                OutcomeStatus::Applied
            } else {
                OutcomeStatus::AlreadyApplied
            },
            applied_branches,
            tracking: None,
        });
    }

    // Explicit apply rejects any overlap. Restoration only skips a stack if a lane
    // already contains its tip. The cutoff itself doesn't count: empty lanes can share it.
    let commits_to_check = if restoring {
        BTreeSet::from([branch_commit_id])
    } else {
        commits_in(editor.repo(), branch_commit_id, target)?
    };
    let mut empty_parents = Vec::new();
    for (parent_selector, _order) in editor.direct_parents(workspace_commit)? {
        // The target commit, or the target branch pointing at it, only stands in for the target
        // in a workspace without lanes.
        let is_target = Some(parent_selector) == editor.target_selector()
            || matches!(
                editor.lookup_step(parent_selector)?,
                Step::Reference { refname, .. } if Some(refname.as_ref()) == editor.target_ref()
            );
        if is_target {
            empty_parents.push(parent_selector);
            continue;
        }
        let parent_commit_id = editor.find_commit_target(parent_selector)?.1.id;
        let parent_commits = commits_in(editor.repo(), parent_commit_id, target)?;
        if !commits_to_check.is_disjoint(&parent_commits) {
            if restoring {
                return Ok(ApplyStackOutcome {
                    rebase: editor.rebase()?,
                    status: if workspace_commit_created {
                        OutcomeStatus::Applied
                    } else {
                        OutcomeStatus::AlreadyApplied
                    },
                    applied_branches,
                    tracking: None,
                });
            }
            let parent_label = match editor.lookup_step(parent_selector)? {
                Step::Reference { refname, .. } => format!("'{}'", refname.shorten()),
                Step::Pick(_) | Step::None => {
                    let (_, commit) = editor.find_commit_target(parent_selector)?;
                    commit.id.to_hex_with_len(7).to_string()
                }
            };
            return Err(anyhow::Error::msg(OverlapErrorContext {
                branch: branch.to_owned(),
            })
            .context(
                but_error::Context::new(format!(
                    "Cannot apply '{}' as it overlaps with {parent_label}",
                    branch.shorten()
                ))
                .with_code(but_error::Code::PreconditionFailed),
            ));
        }
    }

    let branch_selector = match branch_selector {
        Some(branch_selector) => branch_selector,
        None => {
            let branch_selector = editor.add_step(Step::new_reference(branch.to_owned()))?;
            editor.add_edge(branch_selector, branch_commit_selector, 0)?;
            branch_selector
        }
    };
    editor.insert_parent(workspace_commit, branch_selector, order)?;
    for empty_parent in empty_parents {
        editor.remove_edges(workspace_commit, empty_parent)?;
    }
    applied_branches.push(branch.to_owned());

    Ok(ApplyStackOutcome {
        rebase: editor.rebase()?,
        status: OutcomeStatus::Applied,
        applied_branches,
        tracking,
    })
}

/// The commits reachable from `tip` but not from `target` (if specified).
fn commits_in(
    repo: &gix::Repository,
    tip: gix::ObjectId,
    target: Option<gix::ObjectId>,
) -> anyhow::Result<BTreeSet<gix::ObjectId>> {
    let mut revwalk = tip.attach(repo).ancestors();
    if target.is_some() {
        revwalk = revwalk.with_hidden(target);
    }
    revwalk.all()?.map(|info| Ok(info?.id)).collect()
}

/// Apply `branch` to the given `workspace`, and possibly create the workspace reference in `repo`
/// along with its metadata in `db` if it doesn't exist yet.
/// The changed workspace will be checked out.
/// For a remote-tracking branch, apply the corresponding local branch, creating it only if absent.
/// Otherwise, add it to the existing `workspace`, and update its metadata accordingly.
/// **This means that the contents of `branch` is observable from the new state of `repo`**.
///
/// Note that `workspace` is expected to match the state in `repo` as it's used instead of querying `repo` directly
/// where possible.
///
/// Also note that we will create a managed workspace reference as needed if necessary, and a workspace commit if there is more than
/// one reference in the workspace afterward.
///
/// Metadata is staged and all affected refs are locked before checkout. A preparation failure can
/// leave unreachable Git objects, but doesn't change the checkout, refs, tracking config or metadata.
/// Once checkout starts, I/O failures can leave partial changes: Git and the database commit separately.
///
/// Note that when we exit early as the branch is already present, we ignore the `integration_mode` which controls how the workspace
/// merge commit is treated.
///
/// Note that options have no effect if `branch` is already in the workspace, so `apply` is *not* a way
/// to alter certain aspects of the workspace by applying the same branch again.
#[instrument(skip(workspace, repo, db), err(Debug))]
pub fn apply(
    branch: &FullNameRef,
    workspace: but_graph::Workspace,
    repo: &gix::Repository,
    db: &mut but_db::DbHandle,
    Options {
        new_stack_id,
        allow_applying_already_applied_branch_when_outside_workspace,
    }: Options,
) -> anyhow::Result<Outcome> {
    let ws = workspace;
    let new_stack_id = new_stack_id.unwrap_or(generate_new_stack_id);
    let branch_orig = branch;
    let (mut branch_ref, mut incoming_branch_is_remote_tracking_without_local_tracking) =
        (try_find_validated_ref(repo, branch, "apply")?, false);
    if ws.is_target_or_upstream(branch, repo)? {
        bail!("Cannot add the target '{branch}' branch to its own workspace");
    }
    let mut branch = branch.to_owned();
    if branch
        .category()
        .is_some_and(|c| c == Category::RemoteBranch)
    {
        // TODO(gix): we really want to have a function to return the local tracking branch
        //            fix this in other places, too.
        let Some((upstream_branch_name, _remote_name)) =
            repo.upstream_branch_and_remote_for_tracking_branch(branch.as_ref())?
        else {
            // TODO: actually create a local trakcing branch with proper configuration.
            bail!("Couldn't find remote refspecs that would match {branch}");
        };
        // Pretend the upstream branch is also the local tracking name.
        branch = upstream_branch_name;
        branch_ref = try_find_validated_ref(repo, branch.as_ref(), "apply")?;
        incoming_branch_is_remote_tracking_without_local_tracking = branch_ref.is_none();
    }
    let head_ref_name = repo.head_name()?;
    let head_on_managed_workspace_ref = match &ws.kind {
        WorkspaceKind::Managed { ref_info }
        | WorkspaceKind::ManagedMissingWorkspaceCommit { ref_info } => head_ref_name
            .as_ref()
            .is_some_and(|head| head == &ref_info.ref_name),
        WorkspaceKind::AdHoc => false,
    };
    let branch_has_applied_metadata =
        branch_has_applied_workspace_metadata(branch.as_ref(), &ws, db)?;
    let branch_in_stack = ws
        .find_segment_and_stack_by_refname(branch.as_ref())
        .is_some();
    let branch_in_worktree_lane = !branch_in_stack && ws.refname_is_segment(branch.as_ref());
    let branch_already_applied =
        (ws.ref_name() == Some(branch.as_ref()) || branch_in_stack) && branch_has_applied_metadata;
    if branch_in_worktree_lane
        || (branch_already_applied
            && (!allow_applying_already_applied_branch_when_outside_workspace
                || head_on_managed_workspace_ref))
    {
        // When exiting early, don't try to adjust the ws commit.
        return Ok(Outcome {
            workspace: ws,
            status: OutcomeStatus::AlreadyApplied,
            conflicting_stacks: Vec::new(),
            applied_branches: Vec::new(),
        });
    } else if !branch_has_applied_metadata
        && branch_in_stack
        && !matches!(ws.kind, WorkspaceKind::AdHoc)
    {
        // This means our workspace encloses the desired branch, but it's not checked out yet.
        let commit_to_checkout = ws
            .tip_commit()
            .map(|commit| commit.id)
            .context("Workspace must point to a commit to check out")?;
        let ws_ref_name = ws
            .ref_name()
            .context("Workspace metadata must be available to repair stale applied state")?;
        ensure!(
            but_core::is_workspace_ref_name(ws_ref_name),
            "Workspace metadata requires a workspace reference"
        );
        let mut ws_md = db.meta().workspace()?;
        add_branch_as_stack_forcefully(&mut ws_md, branch.as_ref(), new_stack_id);
        let tx = stage_workspace_metadata(db, &ws_md)?;
        let ws = super::reprojected(
            &ws,
            repo,
            &tx.meta(),
            Overlay::default(),
            Some((Some(ws_ref_name), commit_to_checkout)),
        )?;
        WorkspaceUpdate {
            new_head: commit_to_checkout,
            switch_to: Some(ws_ref_name),
            tracking: None,
            checkout: true,
        }
        .commit(repo, tx)?;

        // When exiting early, don't try to adjust the ws commit.
        return Ok(Outcome {
            workspace: ws,
            status: OutcomeStatus::Applied,
            conflicting_stacks: Vec::new(),
            applied_branches: vec![branch],
        });
    };

    if let Some(ws_ref_name) = ws.ref_name()
        && repo.try_find_reference(ws_ref_name)?.is_none()
    {
        // The workspace is the probably ad-hoc, and doesn't exist, *assume* unborn.
        bail!(
            "Cannot create reference on unborn branch '{}'",
            ws_ref_name.shorten()
        );
    }

    if ws.has_workspace_commit_in_ancestry(repo) {
        bail!("Refusing to work on workspace whose workspace commit isn't at the top");
    }

    if but_core::is_workspace_ref_name(branch.as_ref()) && db.meta().workspace_opt()?.is_some() {
        bail!(
            "Refusing to apply a reference that already is a workspace: '{}'",
            branch.shorten()
        );
    }
    // In general, we only have to deal with one branch to apply. But when we are on an adhoc workspace,
    // we need to assure both branches go into the existing or the new workspace:
    //  - the current one and the one to apply, if these are different.
    // The returned workspace ref name will be set to the new merge commit, if created, or it may not change
    // at all if the workspace can be created by just setting metadata.
    let (workspace_ref_name_to_update, branches_to_apply) = match &ws.kind {
        WorkspaceKind::Managed { ref_info }
        | WorkspaceKind::ManagedMissingWorkspaceCommit { ref_info } => {
            (ref_info.ref_name.clone(), vec![branch.clone()])
        }
        WorkspaceKind::AdHoc => {
            // We need to switch over to a possibly existing workspace.
            // We know that the current branch is *not* reachable from the workspace or isn't naturally included,
            // so it needs to be added as well.
            let next_ws_ref_name =
                gix::refs::FullName::try_from(WORKSPACE_REF_NAME).expect("known statically");
            let mut current_unmanaged_head_branch_name = ws.ref_name().map(|rn| rn.to_owned());
            if let Some(ref current_head_ref) = current_unmanaged_head_branch_name {
                // If our current branch is related to the next workspace's target, don't add it to the
                // soon-to-be-created workspace.
                // This is a 'trick' to allow callers to prevent 'main' to be added to the workspace automatically
                // even though the new workspace is supposed to have it as target.
                if ws
                    .graph
                    .project_meta
                    .target_ref
                    .as_ref()
                    .is_some_and(|target| {
                        target.as_local_full_name_ref() == current_head_ref.as_ref()
                    })
                {
                    current_unmanaged_head_branch_name.take();
                }
            }

            (
                next_ws_ref_name,
                current_unmanaged_head_branch_name
                    .into_iter()
                    .chain(Some(branch.clone()))
                    .collect(),
            )
        }
    };
    // Whether HEAD already points at the workspace ref, or sits directly on a branch. When it's on a
    // branch we move HEAD onto the workspace ref and rebuild the workspace around the branches we keep.
    let head_on_workspace_ref = head_ref_name
        .as_ref()
        .is_some_and(|head| head.as_bstr() == workspace_ref_name_to_update.as_bstr());

    // First, see if the branches to apply would naturally emerge if they had metadata.
    let ws_ref_id = match repo.try_find_reference(workspace_ref_name_to_update.as_ref())? {
        None => {
            // Pretend to create a workspace reference later at the current AdHoc workspace id
            ws.tip_commit().map(|c| c.id).context(
                "BUG: how can an empty ad-hoc workspace exist? Should have at least one stack-segment with commit",
            )?
        }
        Some(mut existing_workspace_reference) => match &ws.kind {
            WorkspaceKind::Managed { .. } | WorkspaceKind::ManagedMissingWorkspaceCommit { .. } => {
                existing_workspace_reference.peel_to_id()?.detach()
            }
            // If starting from an adhoc workspace, re-create the managed workspace from the current
            // HEAD and not from the old workspace. Branches that were previously applied might have
            // moved and thus the old workspace will contain out of date commits that'll become
            // anonymous segments.
            WorkspaceKind::AdHoc => repo.head_id()?.detach(),
        },
    };

    ensure!(
        but_core::is_workspace_ref_name(workspace_ref_name_to_update.as_ref()),
        "Workspace metadata requires a workspace reference"
    );
    let mut ws_md = db.meta().workspace()?;
    // When HEAD is on a branch that's already in the workspace, applying another branch re-roots
    // the workspace around just that branch plus the ones we apply.
    let head_branch_in_workspace = head_ref_name.as_ref().is_some_and(|head| {
        ws_md
            .find_branch(head.as_ref(), StackKind::Applied)
            .is_some()
    });
    {
        // Demote previously-applied stacks before re-applying, in two situations:
        //  - stale metadata whose stack no longer appears in the projection, and
        //  - re-rooting around a branch we have checked out that's already in the workspace: keep
        //    only that branch and the branch being applied.
        let projected_refs = ws
            .stacks
            .iter()
            .flat_map(|s| s.segments.iter())
            .filter_map(|seg| seg.ref_name().map(|rn| rn.as_bstr()))
            .collect::<std::collections::HashSet<_>>();
        for stack in &mut ws_md.stacks {
            let dropped_from_projection = !stack
                .branches
                .iter()
                .any(|b| projected_refs.contains(b.ref_name.as_ref().as_bstr()));
            let stack_is_kept = stack.branches.iter().any(|b| {
                branches_to_apply.iter().any(|rn| rn == &b.ref_name)
                    || head_ref_name
                        .as_ref()
                        .is_some_and(|head| head == &b.ref_name)
            });
            if dropped_from_projection || (head_branch_in_workspace && !stack_is_kept) {
                stack.workspacecommit_relation = Outside;
            }
        }
        for rn in &branches_to_apply {
            add_branch_as_stack_forcefully(&mut ws_md, rn.as_ref(), new_stack_id);
        }
    }

    let tracking = incoming_branch_is_remote_tracking_without_local_tracking
        .then(|| setup_local_tracking_configuration(repo, branch.as_ref(), branch_orig))
        .transpose()?;
    let branch_mds = branches_to_apply
        .iter()
        .map(|rn| {
            db.meta()
                .branch(rn.as_ref())
                .map(|md| (rn.to_owned(), md.branch))
        })
        .collect::<Result<Vec<_>, _>>()?;

    let overlay = Overlay::default()
        .with_entrypoint(ws_ref_id, Some(workspace_ref_name_to_update.clone()))
        .with_references_if_new(tracking.as_ref().map(|(_, id)| gix::refs::Reference {
            name: branch.to_owned(),
            target: Target::Object(*id),
            peeled: Some(*id),
        }))
        .with_branch_metadata_override(branch_mds)
        .with_workspace_metadata_override(Some(ws_md.clone()));
    let ws = super::reprojected(
        &ws,
        repo,
        &db.meta(),
        overlay.clone(),
        Some((Some(workspace_ref_name_to_update.as_ref()), ws_ref_id)),
    )?;

    let all_applied_branches_are_already_visible = branches_to_apply
        .iter()
        .all(|rn| ws.find_segment_and_stack_by_refname(rn.as_ref()).is_some());
    let tracking = tracking.map(|(config, id)| {
        let edit = RefEdit::update(
            branch.clone(),
            id,
            PreviousValue::MustNotExist,
            format!("GitButler creates local tracking for {branch_orig}"),
        );
        (config, edit)
    });
    // Switch HEAD when creating the workspace ref or leaving a directly checked-out branch.
    let switch_to = (!head_on_workspace_ref).then_some(workspace_ref_name_to_update.as_ref());
    let applied_branches = branches_to_apply
        .iter()
        .filter(|rn| {
            *rn == &branch
                || !(head_branch_in_workspace
                    && head_ref_name.as_ref().is_some_and(|head| head == *rn))
        })
        .map(|rn| (*rn).to_owned())
        .collect();
    // Take the no-merge shortcut only when the branches to apply are already visible *and* HEAD is
    // already at the workspace tip - either because it's on the workspace ref, or on a branch that
    // points at the same commit (e.g. a freshly created ad-hoc workspace, or a detached HEAD on the
    // sole stack). If HEAD sits on a different commit we must fall through to the merge path to
    // re-root the workspace around the applied branches, which is what legitimately (re)creates the
    // workspace commit.
    let head_id = repo.head_id().context("BUG: we assume HEAD is born here")?;
    if all_applied_branches_are_already_visible && head_id == ws_ref_id {
        let tx = stage_workspace_metadata(db, &ws_md)?;
        let ws_commit_with_new_message = WorkspaceCommit::from_graph_workspace_and_tree(
            &ws,
            repo,
            head_id.object()?.peel_to_tree()?.id,
        )?;
        let ws_commit_with_new_message = ws_commit_with_new_message.id.detach();
        let (workspace, new_head_id) = if (ws_commit_with_new_message != head_id
            && ws.kind.has_managed_commit())
            || needs_workspace_commit_without_remerge(&ws)
        {
            let workspace = super::reprojected(
                &ws,
                repo,
                &tx.meta(),
                overlay.with_entrypoint(
                    ws_commit_with_new_message,
                    Some(workspace_ref_name_to_update.clone()),
                ),
                Some((
                    Some(workspace_ref_name_to_update.as_ref()),
                    ws_commit_with_new_message,
                )),
            )?;
            (workspace, ws_commit_with_new_message)
        } else {
            (ws, ws_ref_id)
        };

        WorkspaceUpdate {
            new_head: new_head_id,
            switch_to,
            tracking,
            checkout: false,
        }
        .commit(repo, tx)?;
        return Ok(Outcome {
            workspace,
            status: OutcomeStatus::Applied,
            conflicting_stacks: Vec::new(),
            applied_branches,
        });
    }
    // We will want to merge, but be sure the branch exists, can't apply non-existing.
    if branch_ref.is_none() && !incoming_branch_is_remote_tracking_without_local_tracking {
        bail!(
            "Cannot apply non-existing branch '{branch}'",
            branch = branch.shorten()
        );
    }

    let ws_md_retry_base = ws_md.clone();
    let existing_stacks_superseded_by_branch =
        find_superseded_stacks(branch.as_ref(), &ws, &mut ws_md);
    // At this point, the workspace-metadata already knows the new branch(es), but the workspace itself
    // doesn't see one or more of to-be-applied branches (to become stacks).
    // These are, however, part of the graph by now, and we want to try to create a workspace
    // merge.
    let mut in_memory_repo = repo.clone().for_tree_diffing()?.with_object_memory();
    let mut merge_result = WorkspaceCommit::from_new_merge_with_metadata(
        filter_superseded_metadata_stacks(
            ws_md.stacks.iter(),
            &existing_stacks_superseded_by_branch,
        ),
        filter_superseded_anon_stacks(
            anon_stacks(&ws.stacks),
            &existing_stacks_superseded_by_branch,
        ),
        &ws.graph,
        &in_memory_repo,
        Some(branch.as_ref()),
    )?;
    ensure_no_missing_stacks(&merge_result)?;
    drop(existing_stacks_superseded_by_branch);

    if merge_result.has_conflicts() {
        let conflicting_stacks =
            correlate_conflicting_stacks(&ws_md, &merge_result.conflicting_stacks);
        return Ok(Outcome {
            workspace: ws,
            status: OutcomeStatus::ConflictAborted,
            conflicting_stacks,
            applied_branches: Vec::new(),
        });
    }

    let mut new_head_id = merge_result.workspace_commit_id;
    let mut conflicting_stacks =
        correlate_conflicting_stacks(&ws_md, &merge_result.conflicting_stacks);
    remove_conflicting_stacks_from_workspace(&mut ws_md, &conflicting_stacks);
    let overlay = overlay
        .with_entrypoint(new_head_id, Some(workspace_ref_name_to_update.clone()))
        .with_workspace_metadata_override(Some(ws_md.clone()));
    let mut ws = super::reprojected(
        &ws,
        &in_memory_repo,
        &db.meta(),
        overlay.clone(),
        Some((Some(workspace_ref_name_to_update.as_ref()), new_head_id)),
    )?;
    let collect_unapplied_branches = |ws: &but_graph::Workspace| {
        branches_to_apply
            .iter()
            .filter(|rn| !ws.refname_is_segment(rn.as_ref()))
            .collect::<Vec<_>>()
    };
    let unapplied_branches = collect_unapplied_branches(&ws);
    if !unapplied_branches.is_empty() {
        // Now that the merge is done, try to redo the operation one last time with dependent branches instead.
        // Only do that for the still unapplied branches, which should always find some sort of anchor.
        ws_md = ws_md_retry_base;
        for branch_to_add in branches_to_apply
            .iter()
            .filter(|rn| !unapplied_branches.contains(rn))
        {
            add_branch_as_stack_forcefully(&mut ws_md, branch_to_add.as_ref(), new_stack_id);
        }
        for rn in &unapplied_branches {
            // Here we have to check if the new ref would be able to become its own stack,
            // or if it has to be a dependent branch. Stacks only work if the ref rests on a base
            // outside the workspace, so if we find it in the workspace (in an ambiguous spot) it must be
            // a dependent branch
            if let Some(segment_to_insert_above) = ws
                .stacks
                .iter()
                .flat_map(|stack| stack.segments.iter())
                .find_map(|segment| {
                    segment
                        .commits
                        .iter()
                        .flat_map(|c| c.ref_iter())
                        .find_map(|ambiguous_rn| {
                            (ambiguous_rn == rn.as_ref())
                                .then_some(segment.ref_name())
                                .flatten()
                        })
                })
            {
                match ws_md.insert_new_segment_above_anchor_if_not_present(
                    rn.as_ref(),
                    segment_to_insert_above,
                ) {
                    None => {
                        // For now bail, until we know it's worth fixing this case automatically.
                        bail!(
                            "Missing reference {segment_to_insert_above} which should be known to workspace metadata to serve as insertion position for {rn}"
                        );
                    }
                    Some(false) => {
                        // The branch already existed, probably as stack, but it didn't come through. Remove it and use the anchor.
                        ws_md.remove_segment(rn.as_ref());
                        if ws_md.insert_new_segment_above_anchor_if_not_present(
                            rn.as_ref(),
                            segment_to_insert_above,
                        ) != Some(true)
                        {
                            bail!(
                                "Failed to assure that {rn} is in the workspace as dependent branch after removing it"
                            );
                        }
                    }
                    Some(true) => {}
                }
            } else {
                bail!("Unexpectedly failed to find anchor for {rn} to make it a dependent branch")
            }
        }

        // Redo the merge, with the different stack configuration.
        // Note that this is the exception, typically using stacks will be fine.
        let existing_stacks_superseded_by_branch =
            find_superseded_stacks(branch.as_ref(), &ws, &mut ws_md);
        merge_result = WorkspaceCommit::from_new_merge_with_metadata(
            filter_superseded_metadata_stacks(
                ws_md.stacks.iter(),
                &existing_stacks_superseded_by_branch,
            ),
            filter_superseded_anon_stacks(
                anon_stacks(&ws.stacks),
                &existing_stacks_superseded_by_branch,
            ),
            &ws.graph,
            &in_memory_repo,
            Some(branch.as_ref()),
        )?;
        ensure_no_missing_stacks(&merge_result)?;

        if merge_result.has_conflicts() {
            let conflicting_stacks =
                correlate_conflicting_stacks(&ws_md, &merge_result.conflicting_stacks);
            return Ok(Outcome {
                workspace: ws,
                status: OutcomeStatus::ConflictAborted,
                conflicting_stacks,
                applied_branches: Vec::new(),
            });
        }
        new_head_id = merge_result.workspace_commit_id;
        conflicting_stacks = correlate_conflicting_stacks(&ws_md, &merge_result.conflicting_stacks);
        remove_conflicting_stacks_from_workspace(&mut ws_md, &conflicting_stacks);
        ws = super::reprojected(
            &ws,
            &in_memory_repo,
            &db.meta(),
            overlay
                .with_entrypoint(new_head_id, Some(workspace_ref_name_to_update.clone()))
                .with_workspace_metadata_override(Some(ws_md.clone())),
            Some((Some(workspace_ref_name_to_update.as_ref()), new_head_id)),
        )?;
        let unapplied_branches = collect_unapplied_branches(&ws);

        if !unapplied_branches.is_empty() {
            bail!(
                "Unexpectedly failed to apply {branches} which is/are still not in the workspace",
                branches = unapplied_branches
                    .iter()
                    .map(|rn| rn.shorten().to_string())
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        }
    }

    // All work is done, persist and exit.
    // Note that it could be that some stacks aren't merged in,
    // while being present in the workspace metadata.
    // This is OK for us. We also trust that the hero-branch was merged in, no matter what.
    if let Some(storage) = in_memory_repo.objects.take_object_memory() {
        storage.persist(repo)?;
        drop(in_memory_repo);
    }
    ws.reconcile_metadata(&mut ws_md)?;
    let tx = stage_workspace_metadata(db, &ws_md)?;
    WorkspaceUpdate {
        new_head: new_head_id,
        switch_to,
        tracking,
        checkout: true,
    }
    .commit(repo, tx)?;
    Ok(Outcome {
        workspace: ws,
        status: OutcomeStatus::Applied,
        conflicting_stacks,
        applied_branches,
    })
}

/// Map conflicting merge tips back to workspace stack metadata.
///
/// Merge conflicts report the tip ref names that could not be merged. This function resolves each
/// reported ref name against the current workspace metadata, including both applied and unapplied
/// stacks, so callers receive the stable stack id together with the stack's current tip branch name.
///
/// Conflicts without a ref name, or whose ref name is no longer present in workspace metadata, are
/// skipped.
fn correlate_conflicting_stacks(
    ws_md: &Workspace,
    conflicts: &[crate::commit::merge::ConflictingStack],
) -> Vec<ConflictingStack> {
    conflicts
        .iter()
        .filter_map(|cs| cs.ref_name.as_ref())
        .filter_map(|conflicting_ref_name| {
            let stack = ws_md.find_stack_with_branch(
                conflicting_ref_name.as_ref(),
                StackKind::AppliedAndUnapplied,
            )?;
            Some(ConflictingStack {
                id: stack.id,
                ref_name: conflicting_ref_name.to_owned(),
            })
        })
        .collect()
}

/// Mark conflicting stacks as outside of the workspace commit.
///
/// This is used when the caller materializes a best-effort merge result despite conflicts. The
/// stack entries and branch metadata remain available, but their workspace relation is changed so
/// the conflicted branches are no longer represented by the checked-out workspace tree.
///
/// Each stack is expected to come from [correlate_conflicting_stacks], so a missing stack indicates
/// a programming error in the caller.
fn remove_conflicting_stacks_from_workspace(
    ws_md: &mut Workspace,
    conflicting_stacks: &[ConflictingStack],
) {
    for conflicting_stack in conflicting_stacks {
        let stack = ws_md
            .stacks
            .iter_mut()
            .find(|s| s.id == conflicting_stack.id)
            .expect("if it was found before it will be found as id");
        // TODO: this might as well be 'Unmerged' to keep them in the workspace, but not let them be merged.
        stack.workspacecommit_relation = Outside;
    }
}

fn branch_has_applied_workspace_metadata(
    branch: &FullNameRef,
    ws: &but_graph::Workspace,
    db: &but_db::DbHandle,
) -> anyhow::Result<bool> {
    let Some(ws_ref_name) = ws.ref_name() else {
        return Ok(true);
    };
    if ws_ref_name == branch {
        return Ok(true);
    }
    let ad_hoc = matches!(ws.kind, WorkspaceKind::AdHoc);
    if !ad_hoc && !but_core::is_workspace_ref_name(ws_ref_name) {
        return Ok(true);
    }
    let Some(workspace) = db.meta().workspace_opt()? else {
        return Ok(true);
    };
    // An ad-hoc checkout can contain a branch explicitly unapplied in the managed workspace.
    // A stale inactive copy must not override a stack that still applies the branch.
    Ok(workspace.find_branch(branch, StackKind::Applied).is_some()
        || (ad_hoc
            && workspace
                .find_branch(branch, StackKind::AppliedAndUnapplied)
                .is_none()))
}

fn filter_superseded_metadata_stacks<'a>(
    stack_iter: impl Iterator<Item = &'a ref_metadata::WorkspaceStack>,
    existing_stacks_superseded_by_branch: &[(
        SegmentIndex,
        Option<gix::refs::FullName>,
        Option<gix::ObjectId>,
    )],
) -> impl Iterator<Item = &'a ref_metadata::WorkspaceStack> {
    stack_iter.into_iter().filter(|ws_stack| {
        !existing_stacks_superseded_by_branch
            .iter()
            .any(|(_sidx, ref_name, _cid)| ws_stack.ref_name() == ref_name.as_ref())
    })
}

fn filter_superseded_anon_stacks(
    tips_iter: impl Iterator<Item = (usize, Tip)>,
    existing_stacks_superseded_by_branch: &[(
        SegmentIndex,
        Option<gix::refs::FullName>,
        Option<gix::ObjectId>,
    )],
) -> impl Iterator<Item = (usize, Tip)> {
    tips_iter.filter(|(_parent_idx, anon_tip)| {
        !existing_stacks_superseded_by_branch
            .iter()
            .any(|(sidx, _ref_name, cid)| {
                anon_tip.segment_idx == *sidx || cid.is_some_and(|cid| cid == anon_tip.commit_id)
            })
    })
}

/// If the branch to be applied already flows into the workspace, find the stacks it *whose tips* it flows
/// into, and remove these.
/// Note that we don't do that if it doesn't include the entire segment.
/// This check is lenient, and we allow the branch to be applied to not be in the graph yet for any known (or unknown) reason.
/// We keep enough information to identify these superseded stacks and recognise them by
///
/// `branch` is the branch to find in `workspace` and start the traversal from, whereas the existing `workspace` stacks
/// will be used as candidates for being superseded by it.
///
/// `ws_meta` will be adjusted to indicate that the superseded branches are outside the workspace.
#[expect(clippy::indexing_slicing)]
fn find_superseded_stacks(
    branch: &FullNameRef,
    workspace: &but_graph::Workspace,
    ws_meta: &mut ref_metadata::Workspace,
) -> Vec<(
    SegmentIndex,
    Option<gix::refs::FullName>,
    Option<gix::ObjectId>,
)> {
    let graph = &workspace.graph;
    let superseded = if let Some(branch_segment) = graph.segment_by_ref_name(branch) {
        // At this stage we know first segment isn't in the workspace, so exclude it.
        let _tip_commit_ids_and_sidx: Vec<_> = workspace
            .stacks
            .iter()
            .filter_map(|stack| {
                stack
                    .segments
                    .first()
                    .and_then(|s| s.commits.first().map(|c| (c.id, s.id)))
            })
            .collect();
        let mut superseded = Vec::new();
        graph.visit_all_segments_excluding_start_until(
            branch_segment.id,
            Direction::Outgoing,
            |segment| {
                let prune = _tip_commit_ids_and_sidx.iter().any(|(cid, sidx)| {
                    segment.id == *sidx || segment.commits.first().is_some_and(|c| c.id == *cid)
                });
                if prune {
                    superseded.push((
                        segment.id,
                        segment.ref_name().map(|rn| rn.to_owned()),
                        segment.commits.first().map(|c| c.id),
                    ));
                }
                prune
            },
        );
        superseded
    } else {
        tracing::warn!(
            ?branch,
            "Didn't find branch in graph to do the 'reaches into workspace' check"
        );
        Vec::new()
    };

    let metadata_stacks_to_remove = superseded
        .iter()
        .filter_map(|t| t.1.as_ref().map(|rn| rn.as_ref()))
        .filter_map(|superseded_tip_name| {
            ws_meta
                .find_owner_indexes_by_name(superseded_tip_name, StackKind::Applied)
                .map(|t| t.0)
        })
        .collect::<Vec<_>>();
    for superseded_stack_idx in metadata_stacks_to_remove {
        ws_meta.stacks[superseded_stack_idx].workspacecommit_relation = Outside;
    }

    superseded
}

#[expect(clippy::indexing_slicing)]
fn add_branch_as_stack_forcefully(
    ws_md: &mut Workspace,
    rn: &FullNameRef,
    new_stack_id: impl FnOnce(&gix::refs::FullNameRef) -> StackId,
) {
    let (stack_idx, branch_idx) = ws_md
        .find_owner_indexes_by_name(rn, StackKind::Applied)
        .unwrap_or_else(|| {
            ws_md.add_or_insert_new_stack_if_not_present(rn, None, Merged, new_stack_id)
        });

    let stack = &mut ws_md.stacks[stack_idx];
    if branch_idx != 0 && !stack.is_in_workspace() {
        // For now, just delete the branches that came before it so it's index 0/top most.
        // That way we bring in a new portion of the stack, but discard information like the `archived` flag
        // which probably leads to other issues down the line.
        let mut segment_idx = 0;
        stack.branches.retain(|_| {
            let keep = segment_idx >= branch_idx;
            segment_idx += 1;
            keep
        });
    }
    // Just be sure the new (or old) stack is in the workspace, and we will bring in the whole stack.
    stack.workspacecommit_relation = Merged;
}

/// Keep the metadata provisional until the tracking ref, its config and HEAD are written.
fn stage_workspace_metadata<'db>(
    db: &'db mut but_db::DbHandle,
    ws_md: &Workspace,
) -> anyhow::Result<but_db::Transaction<'db>> {
    let mut tx = db.immediate_transaction()?;
    tx.meta_mut()?.set_workspace(ws_md)?;
    Ok(tx)
}

struct WorkspaceUpdate<'a> {
    new_head: gix::ObjectId,
    switch_to: Option<&'a FullNameRef>,
    tracking: Option<(gix::config::FileTransaction, RefEdit)>,
    checkout: bool,
}

impl WorkspaceUpdate<'_> {
    fn commit(self, repo: &gix::Repository, tx: but_db::Transaction<'_>) -> anyhow::Result<()> {
        use gix::config::tree::{Core, keys::LockTimeout};
        use gix::lock::acquire::Fail;

        let mut edits = head_edits(self.new_head, self.switch_to);
        let config = self.tracking.map(|(config, edit)| {
            edits.push(edit);
            config
        });

        // Mirror gix's `edit_references` defaults: its lock timeout helper is private, and we need
        // to hold the prepared transaction across checkout instead of committing it immediately.
        let snapshot = repo.config_snapshot();
        let timeout = |key: &'static LockTimeout, default_ms| {
            key.try_into_lock_timeout(
                snapshot
                    .plumbing()
                    .integer_filter(key, gix::config::section::is_trusted),
            )
            .ok()
            .flatten()
            .unwrap_or_else(|| {
                Fail::AfterDurationWithBackoff(std::time::Duration::from_millis(default_ms))
            })
        };
        let committer = repo.committer().transpose()?;
        let refs = repo.refs.transaction().prepare(
            edits,
            timeout(&Core::FILES_REF_LOCK_TIMEOUT, 100),
            timeout(&Core::PACKED_REFS_TIMEOUT, 1000),
        )?;
        // gix otherwise only detects a missing identity when it writes the reflog at commit time.
        if committer.is_none() && repo.refs.write_reflog != gix::refs::store::WriteReflog::Disable {
            let old_target = match self.switch_to {
                Some(name) => repo
                    .try_find_reference(name)?
                    .and_then(|r| r.try_id().map(|id| id.detach())),
                None => repo.head()?.id().map(|id| id.detach()),
            };
            if config.is_some() || old_target != Some(self.new_head) {
                return Err(gix::refs::file::log::create_or_update::MissingCommitter.into());
            }
        }

        if self.checkout {
            but_core::worktree::safe_checkout_from_head(
                self.new_head,
                repo,
                but_core::worktree::checkout::Options {
                    skip_head_update: true,
                    ..Default::default()
                },
            )?;
        }
        refs.commit(committer)?;
        // Only configure tracking once the local branch exists.
        if let Some(config) = config {
            but_core::git_config::commit_and_flush(config)?;
        }
        tx.commit()?;
        Ok(())
    }
}

/// Move the current referent, or switch `HEAD` to `new_ref` and move that ref instead.
fn head_edits(new_ref_target: gix::ObjectId, new_ref: Option<&FullNameRef>) -> Vec<RefEdit> {
    match new_ref {
        None => vec![
            RefEdit::update(
                "HEAD".try_into().expect("well-formed root ref"),
                new_ref_target,
                PreviousValue::Any,
                "GitButler checkout workspace during apply-branch",
            )
            .with_deref(true),
        ],
        Some(new_ref) => {
            // This also means we want HEAD to point to it.
            vec![
                RefEdit::update(
                    "HEAD".try_into().expect("well-formed root ref"),
                    new_ref.to_owned(),
                    PreviousValue::Any,
                    "GitButler switch to workspace during apply-branch",
                ),
                RefEdit::update(
                    new_ref.to_owned(),
                    new_ref_target,
                    PreviousValue::Any,
                    "created by GitButler during apply-branch",
                ),
            ]
        }
    }
}

fn needs_workspace_commit_without_remerge(ws: &but_graph::Workspace) -> bool {
    match ws.kind {
        WorkspaceKind::Managed { .. } => false,
        WorkspaceKind::AdHoc => {
            // If it's still ad-hoc, there must be a reason, and we don't try to create a managed commit
            false
        }
        WorkspaceKind::ManagedMissingWorkspaceCommit { .. } => true,
    }
}

fn generate_new_stack_id(_: &gix::refs::FullNameRef) -> StackId {
    StackId::generate()
}

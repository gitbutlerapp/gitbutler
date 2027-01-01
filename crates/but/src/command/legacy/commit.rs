use std::{
    collections::HashSet,
    path::Path,
    time::{Duration, Instant},
};

use anyhow::Context as _;
use bstr::BString;
use but_api::{
    WorkspaceState,
    json::{ChangeIdString, HexHash},
};
use but_core::{
    DiffSpec, DryRun, HunkHeader,
    sync::{RepoExclusive, RepoExclusiveGuard},
};
use but_ctx::Context;
use but_rebase::graph_rebase::mutate::{InsertSide, RelativeTo};
use but_transaction::{IntermediateCommitCreateResult, Transaction};
use but_workspace::{RefInfo, branch::create_reference::Anchor, commit::ChangeSource};
use gitbutler_oplog::entry::{OperationKind, SnapshotDetails};
use gitbutler_repo::hooks::{ErrorData, HookResult, MessageData, MessageHookResult};
use gix::refs::FullName;
use nonempty::NonEmpty;
use serde::Serialize;

use crate::{
    CliError, CliId, CliResult, CliResultExt, IdMap,
    args::{
        atoms::{BranchArg, BranchOrCommit, CliIdArg, Purpose, ResolvedCliIdArg},
        commit::Platform,
    },
    bad_input,
    command::legacy::{
        reword2::CommitMessageSource,
        status::{Selectable, TuiOutcome, TuiRunOptions, tui_with_options},
    },
    error::BadInput,
    id::{CommitId, UncommittedHunkOrFile},
    theme::{self, Paint as _, Theme},
    utils::{
        CliOutput, CliOutputHuman, IntermediateChannel, WriteWithUtils,
        change_source::{ChangeSourceId, ChangeSourceRepo, InvokedFrom, UncommittedSelection},
        diff_specs::DiffSpecBuilder,
        merged_upstream::MergedUpstream,
        rejection,
        targeting::Side,
        worktrees::{worktree_branch, worktree_tip_target},
    },
};

#[derive(Debug, Clone)]
#[must_use]
pub struct CommitOutcome {
    pub new_commit: CommitId,
    pub branch_name: Option<BranchNameTarget>,
    pub(crate) changed_path_count: usize,
    /// What the `post-commit` hook printed when it failed.
    pub(crate) post_commit_hook_failure: Option<String>,
    /// How long the hooks took, including preparing the index they check. Zero if none ran.
    pub(crate) hook_time: Duration,
}

/// `--json` should only include newly created things. So if the branch already existed, its
/// `branch` field is null.
#[derive(Debug, Clone)]
pub enum BranchNameTarget {
    Existing(FullName),
    New(FullName),
}

impl CliOutputHuman for CommitOutcome {
    fn on_human(
        self,
        out: &mut dyn WriteWithUtils,
        _agent: bool,
        theme: &Theme,
    ) -> anyhow::Result<()> {
        let Self {
            new_commit,
            branch_name,
            changed_path_count: _,
            post_commit_hook_failure,
            hook_time: _,
        } = self;

        match branch_name {
            Some(BranchNameTarget::New(branch_name)) => writeln!(
                out,
                "Created commit {} on new branch {}",
                theme::Commit(new_commit),
                theme::Branch(branch_name),
            )?,
            Some(BranchNameTarget::Existing(branch_name)) => writeln!(
                out,
                "Created commit {} on branch {}",
                theme::Commit(new_commit),
                theme::Branch(branch_name),
            )?,
            None => writeln!(out, "Created commit {}", theme::Commit(new_commit))?,
        }
        write_post_commit_hook_failure(out, theme, post_commit_hook_failure.as_deref())?;

        Ok(())
    }
}

/// Warn that the `post-commit` hook failed, if it did, with what it printed.
pub(super) fn write_post_commit_hook_failure(
    out: &mut dyn WriteWithUtils,
    theme: &Theme,
    failure: Option<&str>,
) -> std::fmt::Result {
    if let Some(output) = failure {
        writeln!(
            out,
            "{} post-commit hook failed:\n{}",
            theme.attention.paint("Warning:"),
            output.trim_end()
        )?;
    }
    Ok(())
}

/// The output of `but commit --json`.
#[derive(Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CommitJson {
    /// The full hash of the new commit.
    commit_id: HexHash,
    /// The change ID of the new commit.
    change_id: Option<ChangeIdString>,
    /// The short name of the branch the commit created, null when it went on an existing branch.
    branch: Option<String>,
}

impl CliOutput for CommitOutcome {
    type Json = CommitJson;

    fn on_json(self) -> CommitJson {
        let Self {
            new_commit,
            branch_name,
            changed_path_count: _,
            post_commit_hook_failure: _,
            hook_time: _,
        } = self;

        let branch_name = match branch_name {
            Some(BranchNameTarget::New(branch_name)) => Some(branch_name.shorten().to_string()),
            _ => None,
        };

        CommitJson {
            commit_id: new_commit.commit_id.into(),
            change_id: new_commit.change_id.map(Into::into),
            branch: branch_name,
        }
    }
}

pub fn commit(
    ctx: &mut Context,
    mut out: IntermediateChannel<'_>,
    args: Platform,
    invoked_from: &InvokedFrom,
    current_dir: &Path,
) -> CliResult<(CommitOutcome, WorkspaceState)> {
    let guard = ctx.exclusive_worktree_access();
    let id_map = IdMap::new_from_context(ctx, guard.read_permission(), Some(invoked_from))?;
    let no_hooks = args.no_hooks;

    let (mut guard, commit_op, commit_selection, reword_op) = {
        let head_info = but_api::legacy::workspace::head_info(ctx)?;
        resolve(
            guard,
            ctx,
            args,
            &mut out,
            &head_info,
            &id_map,
            invoked_from,
            current_dir,
        )?
    };
    run(
        ctx,
        guard.write_permission(),
        commit_op,
        commit_selection,
        reword_op,
        !no_hooks,
    )
}

#[allow(clippy::too_many_arguments)]
fn resolve(
    guard: RepoExclusiveGuard,
    ctx: &mut Context,
    args: Platform,
    out: &mut IntermediateChannel<'_>,
    head_info: &RefInfo,
    id_map: &IdMap,
    invoked_from: &InvokedFrom,
    current_dir: &Path,
) -> CliResult<(
    RepoExclusiveGuard,
    CommitOperation,
    CommitSelection,
    CommitMessageSource,
)> {
    let Platform {
        no_message,
        message,
        file,
        branch,
        empty,
        above,
        below,
        interactive,
        changes,
        no_hooks: _,
        allow_merged,
        switch,
        // Read before dispatch to pick the output format.
        json: _,
    } = args;

    let merged = MergedUpstream::new(
        &*ctx.repo.get()?,
        &ctx.project_meta()?,
        head_info,
        allow_merged,
    );

    let target_ish = CommitOperationTargetIsh::resolve(branch, above, below)?;

    let (guard, commit_selection) = if !changes.is_empty() {
        let changes = changes
            .into_iter()
            .map(|change| {
                let repo = ctx.repo.get()?;
                match change.try_resolve_uncommitted(&repo, id_map)? {
                    Some(resolved) => Ok(resolved),
                    None => Err(unresolved_change_error(&change, &repo, id_map)),
                }
            })
            .collect::<CliResult<Vec<Vec<UncommittedHunkOrFile>>>>()?;
        let changes = changes.into_iter().flatten().collect();
        let Some(changes) = NonEmpty::from_vec(changes) else {
            return Err(bad_input("No changes to commit")
                .hint("Run `but status` to show applicable targets")
                .into());
        };
        (
            guard,
            CommitSelection::Changes(Box::new(UncommittedSelection::new(changes)?)),
        )
    } else if interactive {
        let Some(mut inout) = out.prepare_for_terminal_input() else {
            return Err(bad_input("Terminal doesn't support interactivity").into());
        };
        let (guard, outcome) = tui_with_options(
            ctx,
            guard,
            &mut inout,
            TuiRunOptions::PickChanges,
            invoked_from,
        )?;
        let ids = match outcome {
            TuiOutcome::Selection(ids) => ids,
            TuiOutcome::None => {
                return Err(bad_input("No changes to commit")
                    .hint("Pick changes by pressing space. Confirm with enter.")
                    .into());
            }
        };
        let changes = ids
            .into_iter()
            .map(|change| {
                match change {
                    Selectable::UncommittedHunkOrFile(id) => Ok(id),
                    _ => {
                        Err(anyhow::anyhow!("BUG: tui should only return uncommitted changes in PickChanges mode but got {change:?}"))
                    }
                }
            })
            .collect::<Result<Vec<_>, _>>()?;
        let Some(changes) = NonEmpty::from_vec(changes) else {
            return Err(bad_input("No changes to commit")
                .hint("Pick changes by pressing space. Confirm with enter.")
                .into());
        };
        (
            guard,
            CommitSelection::Changes(Box::new(UncommittedSelection::new(changes)?)),
        )
    } else if empty {
        (guard, CommitSelection::Nothing)
    } else {
        (
            guard,
            CommitSelection::AllChanges(invoked_from.managed_source(id_map)?),
        )
    };

    let mut commit_op = {
        let (repo, ws, _db) = ctx.workspace_and_db_with_perm(guard.read_permission())?;
        let default_lane = || match &commit_selection {
            CommitSelection::AllChanges(_) | CommitSelection::Changes(_) => {
                Ok(commit_selection.source())
            }
            CommitSelection::Nothing => invoked_from.managed_source(id_map),
        };
        route_commit_operation(
            &repo,
            &ws,
            head_info,
            out,
            id_map,
            target_ish,
            default_lane,
            &merged,
            switch,
        )
        .map_err(|err| match err {
            RouteCommitOperationError::NoStackToCommitTo => {
                bad_input("Found no stack that could be committed to").into()
            }
            RouteCommitOperationError::UnclearTargetCantPrompt => {
                bad_input("Unclear where to commit. Found more than one stack")
                    .hint("You can specify where to commit with `--branch [<BRANCH>]`")
                    .into()
            }
            RouteCommitOperationError::BranchlessWorktree(err) => err
                .hint("Run `but commit -b <new-branch>` inside that worktree to commit on a new branch at its HEAD")
                .into(),
            RouteCommitOperationError::Other(cli_error) => cli_error,
        })?
    };
    if let Some(worktree) = &invoked_from.linked_worktree
        && let CommitOperation::CommitToNewBranch(op) = &commit_op
    {
        let repo = ctx.repo.get()?;
        let worktree_repo = but_workspace::worktrees::open_worktree_repo(&repo, worktree.as_ref())?;
        if worktree_repo.head_name()?.is_some() {
            let checked_out = worktree_branch(&repo, worktree.as_ref())
                .map_err(|err| bad_input(err.to_string()))?;
            return Err(bad_input(format!(
                "Cannot commit to an unstacked branch from worktree {worktree}"
            ))
            .hint(format!(
                "Omit `-b` to commit to {}, the branch this worktree has checked out",
                checked_out.shorten()
            ))
            .into());
        }
        // A detached worktree has no branch of its own yet, so the new one starts at its `HEAD`
        // and is checked out there, like `git switch -c` would.
        let head = worktree_repo.head_commit()?;
        if but_graph::workspace::commit::is_managed_workspace_by_message(head.message_raw()?) {
            let main_worktree = repo
                .workdir()
                .context("BUG: a workspace has a main worktree")?;
            return Err(bad_input(format!(
                "Worktree {worktree} is detached at a GitButler workspace commit, so a new branch there would contain every applied branch"
            ))
            .hint(format!(
                "Run `but -C {} commit {worktree}:@ -b <new-branch>` to commit its changes to a new branch in the workspace instead",
                rejection::shell_quote(&main_worktree.to_string_lossy())
            ))
            .into());
        }
        let new_branch_name = match &op.branch_name {
            Some(name) => name.clone(),
            None => but_core::branch::unique_canned_refname(&repo)?,
        };
        commit_op = CommitOperation::CommitAt(CommitAtOperation {
            target: CommitRelativeToTarget::DetachedWorktree {
                worktree: worktree.clone(),
                head: head.id,
                new_branch_name,
            },
        });
    }

    {
        let repo = ctx.repo.get()?;
        if repo.head()?.is_unborn() {
            validate_branch_target_in_unborn_repo(&repo, &commit_op)?;
        }
    }

    let reword_op = CommitMessageSource::from_args(
        no_message,
        message,
        file.as_ref(),
        current_dir,
        out.format(),
    )?;

    Ok((guard, commit_op, commit_selection, reword_op))
}

/// The retired syntax put the target branch in positional position
/// (`but commit <branch> -m "message"`), which the modern grammar reads as a
/// change. When a change fails to resolve but names an applied branch,
/// suggest `-b` targeting instead of the generic missing-change hint.
fn unresolved_change_error(change: &CliIdArg, repo: &gix::Repository, id_map: &IdMap) -> CliError {
    let names_branch = change
        .parse(repo, id_map)
        .ok()
        .into_iter()
        .flatten()
        .any(|id| matches!(id, CliId::Branch(..)));
    let err = bad_input(format!("Could not find uncommitted change: '{change}'"));
    if names_branch {
        err.hint(format!(
            "'{change}' is a branch. To commit onto it, run `but commit -b {change} -m \"message\" [<change>...]`"
        ))
        .into()
    } else {
        err.hint(change.missing_hint(CliIdArg::CHANGE_MISSING_HINT, repo, id_map))
            .into()
    }
}

/// With `run_hooks`, the pre-commit and commit-msg hooks run and can refuse the commit, and the
/// post-commit hook runs after it, for changes from the main worktree.
pub fn run(
    ctx: &mut Context,
    perm: &mut RepoExclusive,
    commit_op: CommitOperation,
    commit_selection: CommitSelection,
    reword_op: CommitMessageSource,
    run_hooks: bool,
) -> CliResult<(CommitOutcome, WorkspaceState)> {
    // Owned for the whole operation: the `ChangeSource` handed to the transaction
    // below borrows from it.
    let source_repo = ChangeSourceRepo::open(ctx, &commit_selection.source())?;
    // The transaction below borrows `ctx`, so the hooks get a context of their own. They run in the
    // main worktree, so they can't check changes from a linked one.
    let hooks_ctx = (run_hooks && source_repo.is_head()).then(|| ctx.to_sync().into_thread_local());

    let mut hook_time = Duration::ZERO;
    let changes = {
        let context_lines = ctx.settings.context_lines;
        let repo = ctx.repo.get()?;

        // One repo per builder, which is also what keeps `reconcile_worktree_diff_specs`
        // from seeing a spec whose path is not among that checkout's changes.
        let mut builder = DiffSpecBuilder::for_change_source(&source_repo, &repo, context_lines);

        match commit_selection {
            // Each file is committed as the hooks leave it, whatever its hunks are now.
            CommitSelection::AllChanges(_) if run_hooks => {
                builder.push_whole_uncommitted_files()?;
            }
            CommitSelection::AllChanges(_) => {
                builder.push_changes_from_uncommitted_area()?;
            }
            CommitSelection::Changes(selection) => {
                for change in selection.into_changes() {
                    builder.push_changes_from_uncommitted(&change)?;
                }

                builder.reconcile_worktree_diff_specs()?;
            }
            CommitSelection::Nothing => {}
        }

        specs_after_pre_commit_hook(hooks_ctx.as_ref(), builder, &mut hook_time)?
    };

    {
        let repo = ctx.repo.get()?;
        if repo.head()?.is_unborn() {
            drop(repo);
            let (mut outcome, ws) =
                run_in_unborn_repo(ctx, perm, commit_op, changes, reword_op, run_hooks)?;
            outcome.hook_time += hook_time;
            outcome.post_commit_hook_failure =
                hooks_ctx.and_then(|ctx| post_commit_hook(&ctx, &mut outcome.hook_time));
            return Ok((outcome, ws));
        }
    }

    let rejection_target = commit_op.rejection_target();
    let retry = changes.clone();
    if commit_op.switch() {
        refuse_switch_with_detached_head(&*ctx.repo.get()?)?;
    }

    let changed_path_count = changes.len();
    let snapshot_details = SnapshotDetails::new(OperationKind::CreateCommit);

    let ((new_commit, branch_name), ws) = but_transaction::with_transaction_with_perm(
        ctx,
        perm,
        snapshot_details,
        &[],
        DryRun::No,
        |tx| {
            commit_with_transaction(
                tx,
                commit_op,
                changes,
                source_repo.as_change_source(),
                reword_op,
                hooks_ctx.as_ref(),
                &mut hook_time,
            )
            .map_err(CliError::carry)
        },
    )
    .map_err(|err| {
        rejection::explain_after_rollback(
            ctx,
            perm,
            "commit",
            rejection_target,
            retry,
            &source_repo,
            err,
        )
    })?;

    let outcome = CommitOutcome {
        new_commit,
        branch_name,
        changed_path_count,
        post_commit_hook_failure: hooks_ctx.and_then(|ctx| post_commit_hook(&ctx, &mut hook_time)),
        hook_time,
    };

    Ok((outcome, ws))
}

fn commit_with_transaction(
    mut tx: Transaction<'_, '_>,
    commit_op: CommitOperation,
    changes: Vec<DiffSpec>,
    source: ChangeSource<'_>,
    reword_op: CommitMessageSource,
    hooks_ctx: Option<&Context>,
    hook_time: &mut Duration,
) -> CliResult<but_transaction::Commit<(CommitId, Option<BranchNameTarget>)>> {
    let (
        IntermediateCommitCreateResult {
            new_commit,
            rejected_specs,
        },
        branch_name,
    ) = commit_op.execute(&mut tx, changes, source)?;

    if !rejected_specs.is_empty() {
        return Err(rejection::RejectedChanges(rejected_specs).into());
    }

    let new_commit =
        new_commit.context("BUG: rejected_specs is empty yet nothing was committed")?;

    let mut new_commit = reword_op.execute(new_commit.into(), &mut tx)?;
    // After the message source so the hook sees the final message, including one from the editor.
    if let Some(ctx) = hooks_ctx {
        let message = tx
            .repo()
            .find_commit(new_commit.commit_id)?
            .message_raw()?
            .to_string();
        if let Some(message) = commit_msg_hook(ctx, message, hook_time)? {
            new_commit = tx
                .reword_commit(new_commit.commit_id, BString::from(message).as_ref())?
                .into();
        }
    }

    Ok(but_transaction::Commit((new_commit, branch_name)))
}

pub enum CommitOperationTargetIsh {
    /// Target the branch if it exists, or create it at the newest base if it does not.
    Branch(CliIdArg),
    /// Target newest base with a new canned branch name.
    UnstackedCannedBranch,
    /// Targets above the [`CliIdArg`], which must denote either a commit or a branch.
    Above {
        target: CliIdArg,
        /// If target is a branch, this specifies the name of the new branch to create.
        new_branch_name: Option<Option<CliIdArg>>,
    },
    /// Targets below the [`CliIdArg`], which must denote either a commit or a branch. For commits,
    /// this is directly below. For branches, this is below the segment.
    Below {
        target: CliIdArg,
        /// If target is a branch, this specifies the name of the new branch to create.
        new_branch_name: Option<Option<CliIdArg>>,
    },
    /// The default target, makes a sensible choice about where to put the commit, creating a branch
    /// if necessary. This should be used if there is no input from the user about where to put the
    /// commit.
    Default,
}

impl CommitOperationTargetIsh {
    pub fn resolve(
        branch: Option<Option<CliIdArg>>,
        above: Option<CliIdArg>,
        below: Option<CliIdArg>,
    ) -> CliResult<Self> {
        Ok(match (branch, above, below) {
            (Some(Some(branch)), None, None) => CommitOperationTargetIsh::Branch(branch),
            (Some(None), None, None) => CommitOperationTargetIsh::UnstackedCannedBranch,
            (branch, Some(cli_id), None) => CommitOperationTargetIsh::Above {
                target: cli_id,
                new_branch_name: branch,
            },
            (branch, None, Some(cli_id)) => CommitOperationTargetIsh::Below {
                target: cli_id,
                new_branch_name: branch,
            },
            (None, None, None) => CommitOperationTargetIsh::Default,
            _ => {
                return Err(anyhow::anyhow!(
                    "BUG: Should not be able to supply more than one of above, below or branch"
                )
                .into());
            }
        })
    }
}

/// `default_lane` names the checkout whose lane a commit without a target goes to. It is only
/// asked for then, so a checkout that can't be named fails just the commits relying on it.
#[expect(clippy::too_many_arguments)]
pub fn route_commit_operation(
    repo: &gix::Repository,
    ws: &but_graph::Workspace,
    head_info: &RefInfo,
    out: &mut IntermediateChannel<'_>,
    id_map: &IdMap,
    target: CommitOperationTargetIsh,
    default_lane: impl FnOnce() -> CliResult<ChangeSourceId>,
    merged: &MergedUpstream,
    switch: bool,
) -> Result<CommitOperation, RouteCommitOperationError> {
    match target {
        CommitOperationTargetIsh::Above {
            target,
            new_branch_name,
        } => {
            let side = Side::Above;
            Ok(route_commit_above_or_below(
                repo,
                ws,
                id_map,
                target,
                side,
                merged,
                new_branch_name,
                switch,
            )?)
        }
        CommitOperationTargetIsh::Below {
            target,
            new_branch_name,
        } => {
            let side = Side::Below;
            Ok(route_commit_above_or_below(
                repo,
                ws,
                id_map,
                target,
                side,
                merged,
                new_branch_name,
                switch,
            )?)
        }
        CommitOperationTargetIsh::Branch(cli_id) => {
            if let Some(branch) = cli_id.try_resolve_branch(repo, id_map)? {
                let segment = branch.resolve_segment(head_info)?;
                let ref_info = segment.ref_info.with_context(|| {
                    format!("BUG: Segment resolved from branch name {branch} has no ref info")
                })?;
                merged.ensure_branch_not_merged(ref_info.ref_name.as_ref())?;

                let target = CommitRelativeToTarget::BranchTip {
                    name: ref_info.ref_name,
                    switch,
                };

                Ok(CommitOperation::CommitAt(CommitAtOperation { target }))
            } else {
                reject_workspace_target(repo, ws, &cli_id, "to")?;
                let branch = BranchArg(cli_id.0);
                let branch_name = branch.resolve_for_creation(repo, ws)?;
                Ok(CommitOperation::CommitToNewBranch(
                    CommitToNewBranchOperation {
                        branch_name: Some(branch_name),
                        switch,
                    },
                ))
            }
        }
        CommitOperationTargetIsh::UnstackedCannedBranch => Ok(CommitOperation::CommitToNewBranch(
            CommitToNewBranchOperation {
                branch_name: None,
                switch,
            },
        )),
        CommitOperationTargetIsh::Default => {
            // A worktree's lane defaults to where the TUI's heading gesture puts changes:
            // the tip of the branch checked out there, not a workspace stack.
            if let ChangeSourceId::Worktree(name) = default_lane()? {
                // The user didn't pick this target, but a detached or otherwise
                // branchless worktree is still their input to fix.
                let name = worktree_branch(repo, name.as_ref()).map_err(|err| {
                    RouteCommitOperationError::BranchlessWorktree(bad_input(err.to_string()))
                })?;
                merged.ensure_branch_not_merged(name.as_ref())?;
                return Ok(CommitOperation::CommitAt(CommitAtOperation {
                    target: CommitRelativeToTarget::BranchTip { name, switch },
                }));
            }
            // Branches that have landed upstream are not sensible default targets;
            // skip them so new work goes to a live branch or a fresh one.
            let stacks = head_info
                .stacks
                .iter()
                .filter(|stack| {
                    !stack
                        .segments
                        .first()
                        .is_some_and(|segment| merged.contains_segment(segment))
                })
                .collect::<Vec<_>>();

            match &stacks[..] {
                [] => Ok(CommitOperation::CommitToNewBranch(
                    CommitToNewBranchOperation {
                        branch_name: None,
                        switch,
                    },
                )),
                [stack] => {
                    let ref_info = stack
                        .segments
                        .first()
                        .and_then(|segment| segment.ref_info.as_ref())
                        .context("Head stack has no ref")?;
                    Ok(CommitOperation::CommitAt(CommitAtOperation {
                        target: CommitRelativeToTarget::BranchTip {
                            name: ref_info.ref_name.clone(),
                            switch,
                        },
                    }))
                }
                stacks => {
                    let stack_heads = stacks
                        .iter()
                        .flat_map(|stack| &stack.segments)
                        .filter_map(|segment| segment.ref_info.as_ref())
                        .filter(|ref_info| {
                            merged
                                .ensure_branch_not_merged(ref_info.ref_name.as_ref())
                                .is_ok()
                        })
                        .map(|ref_info| (ref_info.ref_name.shorten(), &ref_info.ref_name))
                        .collect::<Vec<_>>();

                    let Some(stack_heads) = NonEmpty::from_vec(stack_heads) else {
                        return Err(RouteCommitOperationError::NoStackToCommitTo);
                    };

                    let Some(mut input) = out.prepare_for_terminal_input() else {
                        return Err(RouteCommitOperationError::UnclearTargetCantPrompt);
                    };

                    let mut stack_heads =
                        stack_heads.map(|(name, branch)| (name, PickerItem::Branch(branch)));
                    stack_heads.push(("Create new stack".into(), PickerItem::NewStack));

                    let Some(selection) = input.prompt_select(
                        "Multiple stacks found. Choose one to commit to",
                        &stack_heads,
                    )?
                    else {
                        return Err(bad_input("No stack picked").into());
                    };

                    match selection {
                        PickerItem::Branch(full_name) => {
                            Ok(CommitOperation::CommitAt(CommitAtOperation {
                                target: CommitRelativeToTarget::BranchTip {
                                    name: (*full_name).clone(),
                                    switch,
                                },
                            }))
                        }
                        PickerItem::NewStack => Ok(CommitOperation::CommitToNewBranch(
                            CommitToNewBranchOperation {
                                branch_name: None,
                                switch,
                            },
                        )),
                    }
                }
            }
        }
    }
}

#[derive(Debug)]
pub enum RouteCommitOperationError {
    NoStackToCommitTo,
    UnclearTargetCantPrompt,
    /// The default lane is a linked worktree without a branch checked out, as the error says.
    BranchlessWorktree(BadInput),
    Other(CliError),
}

impl From<anyhow::Error> for RouteCommitOperationError {
    fn from(err: anyhow::Error) -> Self {
        Self::Other(err.into())
    }
}

impl From<CliError> for RouteCommitOperationError {
    fn from(value: CliError) -> Self {
        Self::Other(value)
    }
}

impl From<BadInput> for RouteCommitOperationError {
    fn from(value: BadInput) -> Self {
        Self::Other(value.into())
    }
}

fn reject_workspace_target(
    repo: &gix::Repository,
    ws: &but_graph::Workspace,
    target: &CliIdArg,
    position: &str,
) -> CliResult<()> {
    // Only replace the normal resolution error when this names the workspace target.
    if let Ok(Some(reference)) = repo.try_find_reference(target.0.as_str())
        && ws.is_target_or_upstream(reference.name(), repo)?
    {
        return Err(bad_input(format!(
            "Cannot commit {position} '{target}': it is the workspace target branch."
        ))
        .hint("Commit to a feature branch instead: `but commit -b <branch>` and merge with `but merge <branch>`.")
        .into());
    }
    Ok(())
}

enum PickerItem<'a> {
    Branch(&'a FullName),
    NewStack,
}

#[expect(clippy::too_many_arguments)]
fn route_commit_above_or_below(
    repo: &gix::Repository,
    ws: &but_graph::Workspace,
    id_map: &IdMap,
    target: CliIdArg,
    side: Side,
    merged: &MergedUpstream,
    new_branch_name: Option<Option<CliIdArg>>,
    switch: bool,
) -> CliResult<CommitOperation> {
    if let Some(name) = target.try_resolve_worktree(repo, id_map)? {
        let name = worktree_tip_target(repo, name.as_ref(), side, &target)?;
        merged.ensure_branch_not_merged(name.as_ref())?;
        if new_branch_name.is_some() {
            return Err(bad_input(
                "Cannot use `-b/--branch` when committing relative to worktrees",
            )
            .into());
        }
        return Ok(CommitOperation::CommitAt(CommitAtOperation {
            target: CommitRelativeToTarget::BranchTip { name, switch },
        }));
    }
    let resolved = target
        .resolve_in_workspace(repo, id_map, Purpose::Target, None)
        .hint(
            "Target must be an applied branch or commit. Run `but status` for applicable targets.",
        )
        .or_else(|err| {
            let position = match side {
                Side::Above => "above",
                Side::Below => "below",
            };
            reject_workspace_target(repo, ws, &target, position)?;
            Err(err)
        })?;
    let target = match resolved {
        ResolvedCliIdArg::AnonymousSegment(segment) => {
            return Err(crate::args::atoms::anonymous_segment_error(&segment.id));
        }
        resolved => match resolved
            .into_branch_or_commit()
            .hint("Run `but status` to show applicable targets")?
        {
            BranchOrCommit::Commit(commit) => {
                merged.ensure_commit_not_merged(commit.commit_id)?;

                if new_branch_name.is_some() {
                    return Err(bad_input(
                        "Cannot use `-b/--branch` when committing relative to commits",
                    )
                    .into());
                }

                CommitRelativeToTarget::Commit { commit, side }
            }
            BranchOrCommit::Branch(arg) => {
                let name = arg.resolve_local_branch_name()?;

                let new_branch_name = new_branch_name
                    .flatten()
                    .map(|branch| BranchArg(branch.0).resolve_for_creation(repo, ws))
                    .transpose()?;

                merged.ensure_branch_not_merged(name.as_ref())?;
                CommitRelativeToTarget::BranchBucket {
                    name,
                    side,
                    new_branch_name,
                    switch,
                }
            }
        },
    };
    Ok(CommitOperation::CommitAt(CommitAtOperation { target }))
}

pub enum CommitSelection {
    /// Every uncommitted change of the named checkout, which is what a bare `but commit` and a
    /// worktree's own uncommitted area both mean.
    AllChanges(ChangeSourceId),
    Changes(Box<UncommittedSelection>),
    Nothing,
}

impl CommitSelection {
    /// The checkout these changes are read from, validated to be a single one
    /// at construction, see [`UncommittedSelection`].
    fn source(&self) -> ChangeSourceId {
        match self {
            CommitSelection::AllChanges(source) => source.clone(),
            // An empty commit reads no changes at all, so the main worktree stands in.
            CommitSelection::Nothing => ChangeSourceId::Head,
            CommitSelection::Changes(selection) => selection.source().clone(),
        }
    }
}

#[derive(Debug)]
pub enum CommitOperation {
    CommitToNewBranch(CommitToNewBranchOperation),
    CommitAt(CommitAtOperation),
}

impl CommitOperation {
    /// The name of the branch it makes, if it makes one, which is `None` until it's named.
    pub fn new_branch_name(&mut self) -> Option<&mut Option<FullName>> {
        match self {
            CommitOperation::CommitToNewBranch(op) => Some(&mut op.branch_name),
            CommitOperation::CommitAt(CommitAtOperation {
                target:
                    CommitRelativeToTarget::BranchBucket {
                        new_branch_name, ..
                    },
            }) => Some(new_branch_name),
            // A detached worktree's new branch is named already.
            CommitOperation::CommitAt(CommitAtOperation {
                target:
                    CommitRelativeToTarget::Commit { .. }
                    | CommitRelativeToTarget::BranchTip { .. }
                    | CommitRelativeToTarget::DetachedWorktree { .. },
            }) => None,
        }
    }

    /// Make the branch it needs, if any, and return where its commits go.
    pub fn create_target(
        self,
        tx: &mut Transaction<'_, '_>,
    ) -> anyhow::Result<(RelativeTo, InsertSide, Option<BranchNameTarget>)> {
        match self {
            CommitOperation::CommitToNewBranch(CommitToNewBranchOperation {
                branch_name,
                switch,
            }) => {
                let branch_name = tx.create_unstacked_reference(branch_name, switch)?;
                Ok((
                    RelativeTo::Reference(branch_name.clone()),
                    InsertSide::Below,
                    Some(BranchNameTarget::New(branch_name)),
                ))
            }
            CommitOperation::CommitAt(op) => op.create_target(tx),
        }
    }

    pub fn switch(&self) -> bool {
        match self {
            CommitOperation::CommitToNewBranch(op) => op.switch,
            CommitOperation::CommitAt(op) => op.switch(),
        }
    }

    /// What the operation targets, for explaining rejected changes after a
    /// rollback.
    fn rejection_target(&self) -> rejection::Target {
        match self {
            CommitOperation::CommitToNewBranch(op) => rejection::Target::NewBranch {
                name: (op.branch_name.as_ref()).map(|name| name.shorten().to_string()),
                placed: false,
            },
            CommitOperation::CommitAt(op) => match &op.target {
                CommitRelativeToTarget::Commit { commit, side } => {
                    rejection::Target::Commit(commit.clone(), (*side).into())
                }
                CommitRelativeToTarget::BranchTip { name, switch: _ } => {
                    rejection::Target::Branch(name.clone())
                }
                CommitRelativeToTarget::BranchBucket {
                    name: _,
                    new_branch_name,
                    side: _,
                    switch: _,
                } => rejection::Target::NewBranch {
                    name: (new_branch_name.as_ref()).map(|name| name.shorten().to_string()),
                    placed: true,
                },
                CommitRelativeToTarget::DetachedWorktree {
                    new_branch_name, ..
                } => rejection::Target::NewBranch {
                    name: Some(new_branch_name.shorten().to_string()),
                    placed: true,
                },
            },
        }
    }

    fn execute(
        self,
        tx: &mut Transaction<'_, '_>,
        changes: Vec<DiffSpec>,
        source: ChangeSource<'_>,
    ) -> CliResult<(IntermediateCommitCreateResult, Option<BranchNameTarget>)> {
        let (relative_to, side, branch_name) = self.create_target(tx)?;
        let commit_create_result = tx.create_commit(
            relative_to,
            side,
            changes,
            String::new(),
            source,
            but_workspace::commit::Conflicts::Reject,
        )?;
        Ok((commit_create_result, branch_name))
    }
}

/// Fail if `HEAD` in `repo` is detached, as `--switch` has no branch to switch from then.
pub(crate) fn refuse_switch_with_detached_head(repo: &gix::Repository) -> anyhow::Result<()> {
    let on_branch = (repo.head()?.referent_name())
        .is_some_and(|name| name.category() == Some(gix::refs::Category::LocalBranch));
    anyhow::ensure!(
        on_branch,
        "--switch needs a branch checked out (HEAD is detached)"
    );
    Ok(())
}

#[derive(Debug)]
pub struct CommitToNewBranchOperation {
    pub branch_name: Option<FullName>,
    pub switch: bool,
}

#[derive(Debug)]
pub struct CommitAtOperation {
    pub target: CommitRelativeToTarget,
}

impl CommitAtOperation {
    pub fn switch(&self) -> bool {
        match &self.target {
            CommitRelativeToTarget::Commit { .. }
            | CommitRelativeToTarget::DetachedWorktree { .. } => false,
            CommitRelativeToTarget::BranchTip { switch, .. }
            | CommitRelativeToTarget::BranchBucket { switch, .. } => *switch,
        }
    }

    pub fn create_target(
        &self,
        tx: &mut Transaction<'_, '_>,
    ) -> anyhow::Result<(RelativeTo, InsertSide, Option<BranchNameTarget>)> {
        Ok(match &self.target {
            CommitRelativeToTarget::Commit { commit, side } => {
                (RelativeTo::Commit(commit.commit_id), (*side).into(), None)
            }
            CommitRelativeToTarget::BranchBucket {
                name,
                side,
                new_branch_name,
                switch: _,
            } => {
                let new_branch_name = if let Some(new_branch_name) = new_branch_name {
                    new_branch_name.clone()
                } else {
                    but_core::branch::unique_canned_refname(tx.repo())?
                };

                tx.create_reference(
                    new_branch_name.as_ref(),
                    Anchor::at_segment(name.as_ref(), (*side).into()),
                    None,
                )?;

                let where_to_create_commit = InsertSide::Below;
                (
                    RelativeTo::Reference(new_branch_name.clone()),
                    where_to_create_commit,
                    Some(BranchNameTarget::New(new_branch_name)),
                )
            }
            CommitRelativeToTarget::BranchTip { name, switch } => {
                if *switch {
                    tx.checkout(name.as_ref())?;
                }

                let where_to_create_commit = InsertSide::Below;
                (
                    RelativeTo::Reference(name.clone()),
                    where_to_create_commit,
                    Some(BranchNameTarget::Existing(name.clone())),
                )
            }
            CommitRelativeToTarget::DetachedWorktree {
                worktree,
                head,
                new_branch_name,
            } => {
                tx.name_segment(
                    &but_graph::WorktreeKind::LinkedId(worktree.clone()),
                    *head,
                    new_branch_name.as_ref(),
                )?;

                let where_to_create_commit = InsertSide::Below;
                (
                    RelativeTo::Reference(new_branch_name.clone()),
                    where_to_create_commit,
                    Some(BranchNameTarget::New(new_branch_name.clone())),
                )
            }
        })
    }
}

#[derive(Clone, Debug)]
pub enum CommitRelativeToTarget {
    /// Place the commit relative to this commit, within the same branch.
    Commit { commit: CommitId, side: Side },
    /// Place the commit at the tip of the branch denoted by this reference, moving the reference to
    /// the new commit. This is effectively the same as committing to a branch.
    BranchTip { name: FullName, switch: bool },
    /// Place the commit relative to this branch, treating the branch as a bucket.
    ///
    /// The commit is always inserted on a new branch. If `new_branch_name` is `None` a canned name
    /// will be generated.
    BranchBucket {
        name: FullName,
        new_branch_name: Option<FullName>,
        side: Side,
        switch: bool,
    },
    /// Place the commit on the new branch `new_branch_name` at `head`, the detached `HEAD` of the
    /// linked worktree `worktree`, which then has the new branch checked out.
    DetachedWorktree {
        worktree: BString,
        head: gix::ObjectId,
        new_branch_name: FullName,
    },
}

fn validate_branch_target_in_unborn_repo(
    repo: &gix::Repository,
    commit_op: &CommitOperation,
) -> CliResult<()> {
    let head = repo.head()?;
    let Some(head_ref) = head.referent_name() else {
        return Ok(());
    };
    match commit_op {
        CommitOperation::CommitToNewBranch(CommitToNewBranchOperation {
            branch_name,
            switch: _,
        }) => {
            if branch_name
                .as_ref()
                .is_none_or(|branch_name| head_ref == branch_name.as_ref())
            {
                return Ok(());
            }
        }
        CommitOperation::CommitAt(CommitAtOperation { target }) => match target {
            CommitRelativeToTarget::BranchTip { name, switch: _ } => {
                if head_ref == name.as_ref() {
                    return Ok(());
                }
            }
            CommitRelativeToTarget::Commit { .. } => {
                return Err(bad_input(
                    "Creating the first commit relative to another commit is not supported",
                )
                .hint("Run `but commit` without a branch target to commit on the current branch.")
                .into());
            }
            CommitRelativeToTarget::BranchBucket { .. } => {
                return Err(bad_input(
                    "Creating the first commit relative to another branch is not supported",
                )
                .hint("Run `but commit` without a branch target to commit on the current branch.")
                .into());
            }
            CommitRelativeToTarget::DetachedWorktree { .. } => {}
        },
    }

    Err(
        bad_input("Creating the first commit on a different branch is not supported")
            .hint("Run `but commit` without a branch target to commit on the current branch.")
            .into(),
    )
}

pub fn run_in_unborn_repo(
    ctx: &mut Context,
    perm: &mut RepoExclusive,
    commit_op: CommitOperation,
    changes: Vec<DiffSpec>,
    reword_op: CommitMessageSource,
    run_hooks: bool,
) -> anyhow::Result<(CommitOutcome, WorkspaceState)> {
    let name = match commit_op {
        CommitOperation::CommitToNewBranch(CommitToNewBranchOperation {
            branch_name,
            switch: _,
        }) => {
            let repo = ctx.repo.get()?;
            let head = repo.head()?;
            let head_ref = head
                .referent_name()
                .context("BUG: unborn HEAD must name a branch")?;
            match branch_name {
                None => head_ref.to_owned(),
                Some(branch_name) if head_ref == branch_name.as_ref() => branch_name,
                Some(_) => anyhow::bail!(
                    "BUG: creating the first commit on a different branch is not supported \
                    should have been caught during resolution"
                ),
            }
        }
        CommitOperation::CommitAt(CommitAtOperation { target }) => match target {
            CommitRelativeToTarget::BranchTip { name, switch: _ } => name,
            CommitRelativeToTarget::Commit { .. } => {
                anyhow::bail!(
                    "BUG: CommitRelativeToTarget::Commit isn't valid in unborn repos, \
                    should have been caught during resolution"
                )
            }
            CommitRelativeToTarget::BranchBucket { .. } => {
                anyhow::bail!(
                    "BUG: CommitRelativeToTarget::BranchBucket isn't valid in unborn repos, \
                    should have been caught during resolution"
                )
            }
            CommitRelativeToTarget::DetachedWorktree { .. } => {
                anyhow::bail!(
                    "BUG: CommitRelativeToTarget::DetachedWorktree isn't valid in unborn repos, \
                    should have been caught during resolution"
                )
            }
        },
    };

    let repo = ctx.repo.get()?;
    let context_lines = ctx.settings.context_lines;
    let changed_path_count = changes.len();

    let message = match &reword_op {
        CommitMessageSource::Keep
        | CommitMessageSource::Empty
        | CommitMessageSource::Editor { .. } => String::new(),
        CommitMessageSource::Provided(message) => message.clone(),
    };

    let but_workspace::commit_engine::CreateCommitOutcome {
        new_commit,
        rejected_specs,
        consumed: _,
        references: _,
        rebase_output: _,
        index: _,
    } = but_workspace::commit_engine::create_commit(
        &repo,
        but_workspace::commit_engine::Destination::NewCommit {
            parent_commit_id: None,
            stack_segment: None,
            message,
        },
        changes,
        context_lines,
        but_workspace::commit::Conflicts::Reject,
    )?;

    if !rejected_specs.is_empty() {
        return Err(rejection::RejectedChanges(rejected_specs).into());
    }

    let mut new_commit = new_commit.context("BUG: nothing was committed")?;

    if let CommitMessageSource::Editor { initial } = reword_op {
        let commit_details = but_core::diff::CommitDetails::from_commit_id(
            repo.find_commit(new_commit)?.id(),
            but_api::diff::ComputeLineStats::No.into(),
        )?;
        let message = crate::command::legacy::reword2::edit_commit_message(
            &repo,
            context_lines,
            commit_details,
            initial.as_deref().unwrap_or_default(),
            "",
        )?;
        if let Some(message) = message {
            new_commit = recreate_with_message(&repo, new_commit, message)?;
        }
    }
    let mut hook_time = Duration::ZERO;
    if run_hooks
        && let Some(message) = commit_msg_hook(
            ctx,
            repo.find_commit(new_commit)?.message_raw()?.to_string(),
            &mut hook_time,
        )
        .map_err(CliError::carry)?
    {
        new_commit = recreate_with_message(&repo, new_commit, message)?;
    }

    but_workspace::init::publish_first_commit(&repo, name.as_ref(), new_commit)?;

    drop(repo);
    ctx.invalidate_workspace_cache()?;

    let mut meta = ctx.meta()?;
    let (repo, ws, mut db) = ctx.workspace_and_db_mut_with_perm(perm.read_permission())?;
    let ws = WorkspaceState::from_workspace_with_db(
        &ws,
        &mut meta,
        &repo,
        Default::default(),
        Vec::new(),
        &mut db,
    )?;

    Ok((
        CommitOutcome {
            new_commit: CommitId::try_from_commit_id(new_commit, &repo)?,
            branch_name: Some(BranchNameTarget::Existing(name)),
            changed_path_count,
            post_commit_hook_failure: None,
            hook_time,
        },
        ws,
    ))
}

/// Create a copy of the unpublished `commit` with `message`.
fn recreate_with_message(
    repo: &gix::Repository,
    commit: gix::ObjectId,
    message: String,
) -> anyhow::Result<gix::ObjectId> {
    let mut commit = but_core::Commit::from_id(repo.find_commit(commit)?.id())?;
    commit.inner.message = message.into();
    but_rebase::commit::create(
        repo,
        commit.inner,
        but_rebase::commit::DateMode::CommitterKeepAuthorKeep,
        but_core::commit::SignCommit::IfSignCommitsEnabled,
        None,
    )
}

/// Run `hook` and add the time it took to `hook_time`, unless it returns `not_configured`.
fn timed_hook<T: PartialEq>(
    hook_time: &mut Duration,
    not_configured: T,
    hook: impl FnOnce() -> anyhow::Result<T>,
) -> anyhow::Result<T> {
    let start = Instant::now();
    let result = hook()?;
    if result != not_configured {
        *hook_time += start.elapsed();
    }
    Ok(result)
}

/// Run the `pre-commit` hook on the changes in `builder`, if there is a context to run it in, and
/// return what is to be committed then.
pub(super) fn specs_after_pre_commit_hook(
    hooks_ctx: Option<&Context>,
    mut builder: DiffSpecBuilder<'_>,
    hook_time: &mut Duration,
) -> CliResult<Vec<DiffSpec>> {
    let mut changes = builder.take_diff_specs();
    let Some(ctx) = hooks_ctx else {
        return Ok(changes);
    };
    // Finding the hunks costs time, so don't without a hook.
    if !gitbutler_repo::hooks::has_pre_commit(ctx)? {
        return Ok(changes);
    }
    let paths: HashSet<BString> = (changes.iter())
        .filter(|change| !change.hunk_headers.is_empty())
        .map(|change| change.path.clone())
        .collect();
    let all_hunks = |builder: &mut DiffSpecBuilder<'_>| -> anyhow::Result<Vec<DiffSpec>> {
        if !paths.is_empty() {
            builder.push_hunks_of_uncommitted_files(|path| paths.contains(path))?;
        }
        Ok(builder.take_diff_specs())
    };
    let before_hook = all_hunks(&mut builder)?;
    pre_commit_hook(ctx, changes.clone(), hook_time)?;
    builder.forget_worktree_changes();
    let after_hook = all_hunks(&mut builder)?;

    // A hook that formats a file moves its hunks.
    for change in &mut changes {
        let hunks_in = |specs: &[DiffSpec]| {
            let spec = specs.iter().find(|spec| spec.path == change.path);
            spec.map(|spec| spec.hunk_headers.clone())
                .unwrap_or_default()
        };
        let (mut left_out, mut hunks) = (hunks_in(&before_hook), hunks_in(&after_hook));
        left_out.retain(|hunk| !change.hunk_headers.contains(hunk));
        if !left_out.is_empty() {
            // What a hunk replaces stays the same, so it tells which hunks are the selected ones.
            // Those that touch each other would be one hunk.
            let touches = |hunk: &HunkHeader, others: &[HunkHeader]| {
                let range = hunk.old_range();
                (others.iter().map(HunkHeader::old_range))
                    .any(|other| range.start <= other.end() && other.start <= range.end())
            };
            hunks.retain(|hunk| touches(hunk, &change.hunk_headers));
            if hunks.is_empty() || hunks.iter().any(|hunk| touches(hunk, &left_out)) {
                return Err(bad_input(format!(
                    "The pre-commit hook changed '{}', and the selected hunks are now gone or part of larger ones",
                    change.path
                ))
                .hint("Run `but diff` for its current hunks, then select from those")
                .into());
            }
        }
        change.hunk_headers = hunks;
    }
    Ok(changes)
}

/// Run the `pre-commit` hook on `changes`, whose failure refuses the command.
fn pre_commit_hook(
    ctx: &Context,
    changes: Vec<DiffSpec>,
    hook_time: &mut Duration,
) -> CliResult<()> {
    match timed_hook(hook_time, HookResult::NotConfigured, || {
        but_api::legacy::repo::pre_commit_hook_diffspecs(ctx, changes)
    })? {
        HookResult::Success | HookResult::NotConfigured => Ok(()),
        HookResult::Failure(ErrorData { error }) => Err(hook_refusal("pre-commit", &error)),
    }
}

fn hook_refusal(hook: &str, output: &str) -> CliError {
    bad_input(format!("{hook} hook failed:\n{}", output.trim_end()))
        .code("PreconditionFailed")
        .hint("Fix what the hook reports, then retry, or skip the hook with `--no-hooks`")
        .into()
}

/// Run the `commit-msg` hook on `message`, returning the message if the hook changed it.
fn commit_msg_hook(
    ctx: &Context,
    mut message: String,
    hook_time: &mut Duration,
) -> CliResult<Option<String>> {
    // Git ends the message file with a newline, which hooks that append trailers rely on.
    if !message.ends_with('\n') {
        message.push('\n');
    }
    match timed_hook(hook_time, MessageHookResult::NotConfigured, || {
        but_api::legacy::repo::message_hook(ctx, message)
    })? {
        MessageHookResult::Success | MessageHookResult::NotConfigured => Ok(None),
        MessageHookResult::Message(MessageData { message }) => {
            Ok(Some(message.trim_end().to_owned()))
        }
        MessageHookResult::Failure(ErrorData { error }) => Err(hook_refusal("commit-msg", &error)),
    }
}

/// Run the `post-commit` hook, returning its output if it failed. The commit exists by then, so
/// like with Git, a failure doesn't fail the command.
pub(super) fn post_commit_hook(ctx: &Context, hook_time: &mut Duration) -> Option<String> {
    match timed_hook(hook_time, HookResult::NotConfigured, || {
        but_api::legacy::repo::post_commit_hook(ctx)
    }) {
        Ok(HookResult::Success | HookResult::NotConfigured) => None,
        Ok(HookResult::Failure(ErrorData { error })) => Some(error),
        Err(err) => Some(format!("{err:#}")),
    }
}

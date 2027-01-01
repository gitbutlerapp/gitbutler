//! Explain why a commit or amend was refused.
//!
//! GitButler allows several independent branches to be checked out at once, and
//! a change that depends on a commit in another branch cannot be committed
//! elsewhere on its own. When that happens the whole transaction rolls back,
//! but the raw outcome only carries a coarse [`RejectionReason`] per change —
//! it does not say which commit or branch a change depends on.
//!
//! This module joins the rejected changes with the workspace hunk dependencies
//! (the same data the desktop app uses to render its "commit failed" modal) so
//! the CLI can tell the user precisely which hunk depends on which branch, and
//! suggest stacking the branches to resolve it.

use bstr::ByteSlice;
use but_core::{
    DiffSpec, DryRun, HunkHeader, RepositoryExt as _,
    diff::worktree_changes_no_renames,
    sync::{RepoExclusive, RepoShared},
    tree::{create_tree, create_tree::RejectionReason},
};
use but_ctx::Context;
use but_graph::{
    Workspace,
    init::WorktreeTip,
    workspace::{StackCommitFlags, StackSegment},
};
use but_hunk_dependency::rejection::{
    Footing, RejectedChange, Stacking, branch_of_commit, dependency_branch, explain_rejections,
    stacking_under, stackings,
};
use but_rebase::graph_rebase::mutate::{InsertSide, RelativeTo};
use but_transaction::{DynamicOutcome, Transaction, TransactionOptions, with_transaction_options};
use but_workspace::{commit::Conflicts, worktrees::open_worktree_repo};
use gix::refs::FullName;

use crate::{
    CliError,
    args::atoms::AllowMergedArg,
    command::legacy::squash::newly_conflicted_commits,
    id::CommitId,
    theme::{self, Paint},
    utils::{
        change_source::{ChangeSourceId, ChangeSourceRepo},
        merged_upstream::MergedUpstream,
    },
};

/// Aborts a transaction because some of the selected changes could not be
/// applied.
///
/// Returned from inside the transaction closure so the whole operation rolls
/// back. The command catches it with [`explain_after_rollback`] to report which
/// change depends on which branch; the `Display` impl keeps the message
/// meaningful if it ever escapes unexplained.
#[derive(Debug)]
pub struct RejectedChanges(pub Vec<(RejectionReason, DiffSpec)>);

impl std::fmt::Display for RejectedChanges {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let noun = if self.0.len() == 1 {
            "change"
        } else {
            "changes"
        };
        write!(f, "{} {noun} could not be applied", self.0.len())
    }
}

impl std::error::Error for RejectedChanges {}

/// A rejected operation with its user-facing explanation attached.
#[derive(Debug)]
pub(crate) struct ExplainedRejection(pub(crate) String);

impl std::fmt::Display for ExplainedRejection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ExplainedRejection {}

/// What the aborted operation was targeting; determines the recovery hint.
pub enum Target {
    /// A commit already in the workspace.
    Amend(CommitId),
    /// The given side of a commit already in the workspace.
    Commit(CommitId, InsertSide),
    /// The tip of this existing branch.
    Branch(gix::refs::FullName),
    /// A branch that would have been created; the rollback removed it again.
    NewBranch {
        /// `None` when it would have been generated.
        name: Option<String>,
        /// Whether the command says where the branch goes, which fails once it exists.
        placed: bool,
    },
}

/// If `err` is a [`RejectedChanges`] abort, expand it into a report naming the
/// branch/commit each rejected change depends on, plus a recovery hint. Any
/// other error passes through untouched.
///
/// `retry` is all the operation was to commit, and `source` the checkout it's from, to try out a
/// hint before printing it.
///
/// Must be called after the transaction rolled back: the workspace is then
/// unchanged, which is exactly the state the dependencies are computed against.
#[track_caller]
pub fn explain_after_rollback(
    ctx: &mut Context,
    perm: &mut RepoExclusive,
    verb: &str,
    target: Target,
    retry: Vec<DiffSpec>,
    source: &ChangeSourceRepo,
    err: anyhow::Error,
) -> CliError {
    let (err, location) = match CliError::from(err) {
        CliError::Internal(err, location) => (err, location),
        refusal => return refusal,
    };
    let rejected = match err.downcast::<RejectedChanges>() {
        Ok(rejected) => rejected,
        Err(other) => return CliError::Internal(other, location),
    };
    let explained =
        |message| CliError::Internal(anyhow::Error::new(ExplainedRejection(message)), location);

    // Explaining a failure must never mask it: without a workspace projection,
    // fall back to the plain rejection count.

    // The failed operation may have consumed the workspace cache. Invalidate it so that we can
    // re-obtain it.
    if let Err(err) = ctx.invalidate_workspace_cache() {
        tracing::warn!(?err, "Failed to load workspace to explain rejections");
        return explained(format!("Cannot {verb}: {rejected}"));
    }

    // This borrows the database, so it has to come before the workspace does.
    let merged = MergedUpstream::from_ctx(
        ctx,
        AllowMergedArg {
            allow_merged: false,
        },
    )
    .map(MergedUpstream::into_branches)
    .unwrap_or_else(|err| {
        tracing::warn!(?err, "Failed to find merged branches to explain rejections");
        Vec::new()
    });

    let mut message = format!("Cannot {verb}: {rejected}:\n");
    let hints = {
        let (repo, ws, _db) = match ctx.workspace_and_db_with_perm(perm.read_permission()) {
            Ok(loaded) => loaded,
            Err(load_err) => {
                tracing::warn!(?load_err, "Failed to load workspace to explain rejections");
                return explained(format!("Cannot {verb}: {rejected}"));
            }
        };

        let target_branch = match &target {
            Target::Amend(commit) | Target::Commit(commit, _) => {
                branch_of_commit(&ws, commit.commit_id, None)
            }
            Target::Branch(name) => Some(name.clone()),
            Target::NewBranch { .. } => None,
        };

        let mut changes = explain_rejections(
            &repo,
            &ws,
            &rejected.0,
            target_branch.as_ref().map(|name| name.as_ref()),
        );
        // Writing to a String cannot fail.
        let _ = write_changes(&mut message, &repo, &changes);
        // Stacking doesn't move the target branch's own commits, so the hint only has to cover the
        // other branches.
        for dependency in changes
            .iter_mut()
            .filter(|_| target_branch.is_some())
            .flat_map(|change| &mut change.dependencies)
        {
            (dependency.commits).retain(|commit| commit.branch != target_branch);
        }
        match dependency_branch(&ws, &changes) {
            Some(dependency) => Vec::from_iter(stack_on_hint(&target, target_branch, dependency)),
            // Dependencies are read from the main checkout, too rough for this in a linked one.
            None if source.is_head() => (restackings(&ws, &changes, &merged, &target).into_iter())
                .map(|stacking| restack_hint(stacking, &target))
                .collect(),
            None => Vec::new(),
        }
    };
    // The best come first, and trying one takes a rebase, so not all are tried.
    let hint = hints.into_iter().take(3).find_map(|hint| {
        let pushed = try_out(ctx, perm, &hint, &target, &retry, source).unwrap_or_else(|err| {
            tracing::warn!(?err, "Failed to try out stacking the branches");
            None
        });
        Some((hint, pushed?))
    });

    if let Some((hint, pushed)) = hint {
        let _ = write_hint(&mut message, hint, &pushed);
    }
    explained(message.trim_end().to_string())
}

/// Say what each of `rejected` depends on, for an absorb that went ahead without them. What it
/// absorbed is no longer uncommitted, so the dependencies are only those of the rest.
pub(crate) fn explain_not_absorbed(
    ctx: &Context,
    perm: &RepoShared,
    rejected: &RejectedChanges,
) -> String {
    let mut message = format!("Cannot absorb: {rejected}");
    match ctx.workspace_and_db_with_perm(perm) {
        Ok((repo, ws, _db)) => {
            message.push_str(":\n");
            let changes = explain_rejections(&repo, &ws, &rejected.0, None);
            // Writing to a String cannot fail.
            let _ = write_changes(&mut message, &repo, &changes);
        }
        Err(err) => tracing::warn!(?err, "Failed to load workspace to explain rejections"),
    }
    message
}

/// How to get the changes applied, with the commands to run before trying again.
struct Hint {
    explanation: String,
    commands: Vec<String>,
    /// The commands move these branches, each above the one before it, the first above `onto`.
    branches: Vec<FullName>,
    onto: FullName,
}

/// What each of `changes` depends on.
fn write_changes<W: std::fmt::Write + ?Sized>(
    out: &mut W,
    repo: &gix::Repository,
    changes: &[RejectedChange],
) -> std::fmt::Result {
    let t = theme::get();
    for change in changes {
        writeln!(out, "  {}", change.path.to_str_lossy())?;
        if change.dependencies.is_empty() {
            if change.suspected_branches.is_empty() {
                writeln!(out, "    {}", reason_summary(change.reason))?;
            } else {
                let branches = change
                    .suspected_branches
                    .iter()
                    .map(|branch| {
                        t.local_branch
                            .paint(branch.shorten().to_string())
                            .to_string()
                    })
                    .collect::<Vec<_>>()
                    .join(", ");
                writeln!(
                    out,
                    "    conflicts with commits on {branches} (edits touch the same file)",
                )?;
            }
            continue;
        }
        for dependency in &change.dependencies {
            let range = hunk_range_label(&dependency.hunk);
            for commit in &dependency.commits {
                let id = match CommitId::try_from_commit_id(commit.commit_id, repo) {
                    Ok(id) => theme::Commit(&id).to_string(),
                    Err(_) => theme::Commit(commit.commit_id).to_string(),
                };
                match &commit.branch {
                    Some(branch) => writeln!(
                        out,
                        "    {range} depends on {} ({id})",
                        t.local_branch.paint(branch.shorten().to_string()),
                    )?,
                    None => writeln!(out, "    {range} depends on commit {id}")?,
                }
            }
        }
    }

    Ok(())
}

fn write_hint<W: std::fmt::Write + ?Sized>(
    out: &mut W,
    Hint {
        explanation,
        commands,
        ..
    }: Hint,
    pushed: &[FullName],
) -> std::fmt::Result {
    let t = theme::get();
    writeln!(out)?;
    write!(out, "{} {explanation}", t.hint.paint("Hint:"))?;
    if !pushed.is_empty() {
        let pushed = (pushed.iter())
            .map(|branch| {
                t.local_branch
                    .paint(branch.shorten().to_string())
                    .to_string()
            })
            .collect::<Vec<_>>()
            .join(", ");
        write!(out, ". This rewrites pushed commits on {pushed}")?;
    }
    writeln!(out, ":")?;
    for command in commands {
        writeln!(out, "  {}", t.command_suggestion.paint(command))?;
    }
    Ok(())
}

/// Stack the target on `dependency`, the one branch that has everything the changes depend on.
fn stack_on_hint(
    target: &Target,
    target_branch: Option<FullName>,
    dependency: FullName,
) -> Option<Hint> {
    let t = theme::get();
    let onto = dependency.shorten().to_string();
    let retry = try_again(target);
    match (target_branch, target) {
        (Some(branch), _) if branch != dependency => {
            let name = branch.shorten().to_string();
            Some(Hint {
                explanation: format!(
                    "to apply these changes, stack {} on top of {} and {retry} — commits already on the branch move with it",
                    t.local_branch.paint(&name),
                    t.local_branch.paint(&onto),
                ),
                commands: vec![move_command(&name, &onto)],
                branches: vec![branch],
                onto: dependency,
            })
        }
        (
            None,
            Target::NewBranch {
                name: Some(name), ..
            },
        ) => Some(Hint {
            explanation: format!(
                "to apply these changes, create {} stacked on top of {} and {retry}",
                t.local_branch.paint(name),
                t.local_branch.paint(&onto),
            ),
            commands: vec![new_branch_command(name, &onto)],
            branches: Vec::new(),
            onto: dependency,
        }),
        // No hint when the dependency is the target branch itself, or when the
        // target branch's name is unknown (a rolled-back generated name) — a
        // suggested command would silently retarget what the user asked for.
        _ => None,
    }
}

/// How to name `target` when trying again: stacking gives branches other IDs, and commits other
/// hashes.
fn try_again(target: &Target) -> String {
    match target {
        Target::NewBranch { placed: true, .. } => {
            "try again without --above or --below".to_string()
        }
        Target::NewBranch { .. } => "try again".to_string(),
        Target::Branch(_) => "try again with its full name".to_string(),
        Target::Amend(commit) | Target::Commit(commit, _) => {
            format!("try again with {}", theme::Commit(commit))
        }
    }
}

/// The ways to put the branches the changes depend on into one stack, with the target on top.
///
/// Empty if a branch is only suspected, as every branch touching the file is and most may have
/// nothing to do with the changes. Leaves out those moving a stack of several branches: `but move`
/// takes one branch at a time, and the ones left behind can conflict without it, which a dry run
/// moving them all at once doesn't show.
fn restackings(
    ws: &Workspace,
    changes: &[RejectedChange],
    merged: &[FullName],
    target: &Target,
) -> Vec<Stacking> {
    if (changes.iter()).any(|change| !change.suspected_branches.is_empty()) {
        return Vec::new();
    }
    let under = |footing| Vec::from_iter(stacking_under(ws, changes, merged, footing));
    let mut stackings = match target {
        Target::NewBranch { name: Some(_), .. } => stackings(ws, changes, merged),
        Target::NewBranch { name: None, .. } => Vec::new(),
        Target::Branch(name) => under(Footing::OnTop(name.as_ref())),
        Target::Amend(commit) | Target::Commit(commit, InsertSide::Above) => {
            under(Footing::Into(commit.commit_id))
        }
        Target::Commit(commit, InsertSide::Below) => under(Footing::Below(commit.commit_id)),
    };
    let is_alone_in_stack = |branch: &FullName| {
        ws.find_segment_and_stack_by_refname(branch.as_ref())
            .is_some_and(|(stack, _)| stack.segments.len() == 1)
    };
    stackings.retain(|stacking| stacking.branches.iter().all(is_alone_in_stack));
    stackings
}

/// Try out in a dry run, which changes nothing, whether `target` takes all of `specs` once the
/// branches are stacked as `hint` says. Returns the branches with pushed commits this rewrites.
///
/// `None` if it doesn't, if a commit ends up newly conflicted, or if it gets in the way of a linked
/// worktree, by moving the branch checked out there or conflicting with uncommitted changes.
fn try_out(
    ctx: &mut Context,
    perm: &mut RepoExclusive,
    hint: &Hint,
    target: &Target,
    specs: &[DiffSpec],
    source: &ChangeSourceRepo,
) -> anyhow::Result<Option<Vec<FullName>>> {
    let mut worktrees = {
        let (_repo, ws, _db) = ctx.workspace_and_db_with_perm(perm.read_permission())?;
        ws.graph.worktree_tips.clone()
    };
    if (worktrees.iter().filter_map(|tip| tip.ref_name.as_ref()))
        .any(|checked_out| hint.branches.contains(checked_out))
    {
        return Ok(None);
    }
    let options = TransactionOptions {
        dry_run: DryRun::Yes,
        ..Default::default()
    };
    let outcome = with_transaction_options(ctx, perm, options, |mut tx| {
        let mut below = RelativeTo::Reference(hint.onto.clone());
        for branch in &hint.branches {
            tx.move_branch(branch.as_ref(), below, InsertSide::Above)?;
            below = RelativeTo::Reference(branch.clone());
            // Each move is a command of its own, which updates the worktrees.
            if !uncommitted_changes_apply(&tx, &worktrees)? {
                return Ok(DynamicOutcome::Rollback(()));
            }
        }
        // What's committed from there is no longer uncommitted.
        worktrees.retain(|tip| source.source() != ChangeSourceId::Worktree(tip.name.clone()));
        let (specs, source) = (specs.to_vec(), source.as_change_source());
        let rejected = if let Target::Amend(into) = target {
            tx.amend_commit(into.commit_id, specs, source, Conflicts::Reject)?
        } else {
            let (at, side) = match target {
                Target::Commit(at, side) => (RelativeTo::Commit(at.commit_id), *side),
                _ => (below, InsertSide::Below),
            };
            tx.create_commit(at, side, specs, String::new(), source, Conflicts::Reject)?
        }
        .rejected_specs;
        let works = rejected.is_empty() && uncommitted_changes_apply(&tx, &worktrees)?;
        Ok(match works {
            true => DynamicOutcome::Commit(()),
            false => DynamicOutcome::Rollback(()),
        })
    })?;
    let DynamicOutcome::Commit(((), workspace)) = outcome else {
        return Ok(None);
    };
    if !newly_conflicted_commits(ctx, &workspace)?.is_empty() {
        return Ok(None);
    }
    let (_repo, ws, _db) = ctx.workspace_and_db_with_perm(perm.read_permission())?;
    let rewrites_pushed = |segment: &&StackSegment| {
        (segment.commits.iter()).any(|commit| {
            commit
                .flags
                .contains(StackCommitFlags::ReachableByMatchingRemote)
                && workspace.replaced_commits.contains_key(&commit.id)
        })
    };
    let in_worktrees = ws.worktrees.iter().flat_map(|worktree| &worktree.segments);
    let pushed = (ws.stacks.iter().flat_map(|stack| &stack.segments))
        .chain(in_worktrees)
        .filter(rewrites_pushed)
        .filter_map(|segment| segment.ref_name().map(ToOwned::to_owned))
        .collect();
    Ok(Some(pushed))
}

/// Whether the uncommitted changes in all of `worktrees` still apply to what `tx` did so far.
fn uncommitted_changes_apply(
    tx: &Transaction<'_, '_>,
    worktrees: &[WorktreeTip],
) -> anyhow::Result<bool> {
    for tip in worktrees {
        let now = tx.get_mapped_commit(tip.id)?;
        if now == tip.id {
            continue;
        }
        let mut worktree = open_worktree_repo(tx.repo(), tip.name.as_ref())?;
        // It has to see the new commits, which are only in memory.
        worktree.objects = tx.repo().objects.clone();
        let uncommitted = worktree_changes_no_renames(&worktree)?;
        if !uncommitted.index_conflicts.is_empty() {
            return Ok(false);
        }
        let changes = uncommitted.changes.into_iter().map(Into::into).collect();
        let Some(uncommitted) = create_tree(&worktree, changes, 0)?.changed_tree else {
            continue;
        };
        let before = worktree.head_tree_id_or_empty()?.detach();
        let after = worktree.find_commit(now)?.tree_id()?.detach();
        if !worktree.merges_cleanly(before, uncommitted, after)? {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Suggest the commands that stack the branches as `stacking` says.
fn restack_hint(stacking: Stacking, target: &Target) -> Hint {
    let mut below = stacking.onto.shorten().to_string();
    let mut commands = Vec::new();
    for branch in &stacking.branches {
        let branch = branch.shorten().to_string();
        commands.push(move_command(&branch, &below));
        below = branch;
    }
    if let Target::NewBranch {
        name: Some(name), ..
    } = target
    {
        commands.push(new_branch_command(name, &below));
        below = name.clone();
    }

    let t = theme::get();
    let explanation = format!(
        "to apply these changes, stack the branches they depend on, with {} on top, and {}",
        t.local_branch.paint(below),
        try_again(target),
    );
    Hint {
        explanation,
        commands,
        branches: stacking.branches,
        onto: stacking.onto,
    }
}

fn move_command(branch: &str, above: &str) -> String {
    format!(
        "but move {} --above {}",
        shell_quote(branch),
        shell_quote(above)
    )
}

fn new_branch_command(name: &str, above: &str) -> String {
    format!(
        "but branch new {} --above {}",
        shell_quote(name),
        shell_quote(above)
    )
}

/// Quote `name` for the suggested shell command if it contains anything a shell
/// would treat specially. Git permits characters like `;` and `&` in ref names,
/// so an unquoted name could otherwise break the copy-pasteable command.
pub(crate) fn shell_quote(name: &str) -> std::borrow::Cow<'_, str> {
    let safe = !name.is_empty()
        && name.bytes().all(|b| {
            b.is_ascii_alphanumeric()
                || matches!(
                    b,
                    b'-' | b'_' | b'/' | b'.' | b'@' | b'+' | b'=' | b':' | b','
                )
        });
    if safe {
        std::borrow::Cow::Borrowed(name)
    } else {
        std::borrow::Cow::Owned(format!("'{}'", name.replace('\'', r"'\''")))
    }
}

/// A short, new-side line-range label for a hunk, e.g. `line 5` or `lines 5–9`.
fn hunk_range_label(hunk: &HunkHeader) -> String {
    match hunk.new_lines {
        0 => format!("around line {}", hunk.new_start),
        1 => format!("line {}", hunk.new_start),
        lines => format!(
            "lines {}–{}",
            hunk.new_start,
            hunk.new_start.saturating_add(lines - 1)
        ),
    }
}

/// A plain-language summary for rejections that are not dependency-related.
fn reason_summary(reason: RejectionReason) -> &'static str {
    match reason {
        RejectionReason::NoEffectiveChanges => "no effective change to commit",
        RejectionReason::CherryPickMergeConflict | RejectionReason::WorkspaceMergeConflict => {
            "depends on changes in a later commit or another branch"
        }
        RejectionReason::WorkspaceMergeConflictOfUnrelatedFile => {
            "conflicts with another change in the workspace"
        }
        RejectionReason::WorktreeFileMissingForObjectConversion => "the file isn't on disk",
        RejectionReason::FileToLargeOrBinary => "the file is too large or binary",
        RejectionReason::PathNotFoundInBaseTree => "the change was not found in the base tree",
        RejectionReason::UnsupportedDirectoryEntry => {
            "it's a folder without a commit to record, like an empty repository"
        }
        RejectionReason::UnsupportedTreeEntry => "unsupported file type",
        RejectionReason::MissingDiffSpecAssociation => {
            "the selected hunks no longer match the worktree"
        }
    }
}

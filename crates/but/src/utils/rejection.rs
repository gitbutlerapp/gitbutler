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
    DiffSpec, DryRun, HunkHeader, sync::RepoExclusive, tree::create_tree::RejectionReason,
};
use but_ctx::Context;
use but_graph::Workspace;
use but_hunk_dependency::rejection::{
    Footing, RejectedChange, Stacking, branch_of_commit, dependency_branch, explain_rejections,
    stacking_under, stackings,
};
use but_rebase::graph_rebase::mutate::{InsertSide, RelativeTo};
use but_transaction::{DynamicOutcome, TransactionOptions, with_transaction_options};
use but_workspace::commit::{ChangeSource, Conflicts};
use gix::refs::FullName;

use crate::{
    CliError,
    args::atoms::AllowMergedArg,
    id::CommitId,
    theme::{self, Paint},
    utils::merged_upstream::MergedUpstream,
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
    /// `None` when the name would have been generated.
    NewBranch(Option<String>),
}

/// If `err` is a [`RejectedChanges`] abort, expand it into a report naming the
/// branch/commit each rejected change depends on, plus a recovery hint. Any
/// other error passes through untouched.
///
/// `retry` is all the operation was to commit, to try out stacking several branches before
/// suggesting it. `None` if the operation can't be repeated as it was once they are stacked, or if
/// the changes aren't the main checkout's, as only those have their dependencies read.
///
/// Must be called after the transaction rolled back: the workspace is then
/// unchanged, which is exactly the state the dependencies are computed against.
#[track_caller]
pub fn explain_after_rollback(
    ctx: &mut Context,
    perm: &mut RepoExclusive,
    verb: &str,
    target: Target,
    retry: Option<Vec<DiffSpec>>,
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
    let (hint, stackings) = {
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
            Target::NewBranch(_) => None,
        };

        let changes = explain_rejections(
            &repo,
            &ws,
            &rejected.0,
            target_branch.as_ref().map(|name| name.as_ref()),
        );
        // Writing to a String cannot fail.
        let _ = write_changes(&mut message, &repo, &changes);
        match dependency_branch(&ws, &changes) {
            Some(dependency) => {
                let hint = stack_on_hint(
                    &target,
                    target_branch.map(|name| name.shorten().to_string()),
                    dependency.shorten().to_string(),
                );
                (hint, Vec::new())
            }
            None => (None, restackings(&ws, &changes, &merged, &target)),
        }
    };
    let hint = hint.or_else(|| {
        let retry = retry?;
        // The best come first, and trying one takes a rebase, so not all are tried.
        let stacking = stackings.into_iter().take(3).find(|stacking| {
            unblocks(ctx, perm, stacking, &target, retry.clone()).unwrap_or_else(|err| {
                tracing::warn!(?err, "Failed to try out stacking the branches");
                false
            })
        })?;
        Some(restack_hint(&stacking, &target))
    });

    if let Some(hint) = hint {
        let _ = write_hint(&mut message, hint);
    }
    explained(message.trim_end().to_string())
}

/// How to get the changes applied, with the commands to run before trying again.
struct Hint {
    explanation: String,
    commands: Vec<String>,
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
    }: Hint,
) -> std::fmt::Result {
    let t = theme::get();
    writeln!(out)?;
    writeln!(out, "{} {explanation}", t.hint.paint("Hint:"))?;
    for command in commands {
        writeln!(out, "  {}", t.command_suggestion.paint(command))?;
    }
    Ok(())
}

/// Stack the target on `dependency`, the one branch that has everything the changes depend on.
fn stack_on_hint(
    target: &Target,
    target_branch: Option<String>,
    dependency: String,
) -> Option<Hint> {
    let t = theme::get();
    match (target_branch, target) {
        (Some(target_name), _) if target_name != dependency => Some(Hint {
            explanation: format!(
                "to apply these changes, stack {} on top of {} and try again — commits already on the branch move with it:",
                t.local_branch.paint(&target_name),
                t.local_branch.paint(&dependency),
            ),
            commands: vec![move_command(&target_name, &dependency)],
        }),
        (None, Target::NewBranch(Some(name))) => Some(Hint {
            explanation: format!(
                "to apply these changes, create {} stacked on top of {} and try again:",
                t.local_branch.paint(name),
                t.local_branch.paint(&dependency),
            ),
            commands: vec![new_branch_command(name, &dependency)],
        }),
        // No hint when the dependency is the target branch itself, or when the
        // target branch's name is unknown (a rolled-back generated name) — a
        // suggested command would silently retarget what the user asked for.
        _ => None,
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
        Target::NewBranch(Some(_)) => stackings(ws, changes, merged),
        Target::NewBranch(None) => Vec::new(),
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

/// Whether `target` takes all of `specs` once the branches are stacked as `stacking` says, with no
/// commit left conflicted, and none rewritten that a linked worktree has checked out, as its
/// uncommitted changes could conflict. Tried in a dry run, which changes nothing.
fn unblocks(
    ctx: &mut Context,
    perm: &mut RepoExclusive,
    stacking: &Stacking,
    target: &Target,
    specs: Vec<DiffSpec>,
) -> anyhow::Result<bool> {
    let checked_out: Vec<_> = {
        let (_repo, ws, _db) = ctx.workspace_and_db_with_perm(perm.read_permission())?;
        ws.graph.worktree_tips.iter().map(|tip| tip.id).collect()
    };
    let options = TransactionOptions {
        dry_run: DryRun::Yes,
        ..Default::default()
    };
    let outcome = with_transaction_options(ctx, perm, options, |mut tx| {
        let mut below = &stacking.onto;
        for branch in &stacking.branches {
            let onto = RelativeTo::Reference(below.clone());
            tx.move_branch(branch.as_ref(), onto, InsertSide::Above)?;
            below = branch;
        }
        let mut commit = |at, side, specs| {
            let (message, source) = (String::new(), ChangeSource::Head);
            tx.create_commit(at, side, specs, message, source, Conflicts::Reject)
        };
        let made = match target {
            Target::Amend(into) => {
                tx.amend_commit(into.commit_id, specs, ChangeSource::Head, Conflicts::Reject)?
            }
            Target::Commit(at, side) => commit(RelativeTo::Commit(at.commit_id), *side, specs)?,
            Target::Branch(_) | Target::NewBranch(_) => {
                let on_top = RelativeTo::Reference(stacking.top.clone());
                commit(on_top, InsertSide::Below, specs)?
            }
        };
        Ok(match made.rejected_specs.is_empty() {
            true => DynamicOutcome::Commit(()),
            false => DynamicOutcome::Rollback(()),
        })
    })?;
    Ok(match outcome {
        DynamicOutcome::Commit(((), workspace)) => {
            workspace.conflicted_commits.is_empty()
                && !(checked_out.iter()).any(|id| workspace.replaced_commits.contains_key(id))
        }
        DynamicOutcome::Rollback(()) => false,
    })
}

/// Suggest the commands that stack the branches as `stacking` says.
fn restack_hint(stacking: &Stacking, target: &Target) -> Hint {
    let mut below = stacking.onto.shorten().to_string();
    let mut commands = Vec::new();
    for branch in &stacking.branches {
        let branch = branch.shorten().to_string();
        commands.push(move_command(&branch, &below));
        below = branch;
    }
    if let Target::NewBranch(Some(name)) = target {
        commands.push(new_branch_command(name, &below));
        below = name.clone();
    }

    let t = theme::get();
    // Stacking gives branches other IDs, and commits other hashes.
    let retry = match target {
        Target::NewBranch(_) => "try again".to_string(),
        Target::Branch(_) => "try again with its full name".to_string(),
        Target::Amend(commit) | Target::Commit(commit, _) => {
            format!("try again with {}", theme::Commit(commit))
        }
    };
    let mut explanation = format!(
        "to apply these changes, stack the branches they depend on, with {} on top, and {retry}",
        t.local_branch.paint(below),
    );
    if !stacking.pushed.is_empty() {
        let pushed = (stacking.pushed.iter())
            .map(|branch| {
                t.local_branch
                    .paint(branch.shorten().to_string())
                    .to_string()
            })
            .collect::<Vec<_>>()
            .join(", ");
        explanation.push_str(&format!(" — this rewrites pushed commits on {pushed}"));
    }
    explanation.push(':');
    Hint {
        explanation,
        commands,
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
            "depends on changes in another branch"
        }
        RejectionReason::WorkspaceMergeConflictOfUnrelatedFile => {
            "conflicts with another change in the workspace"
        }
        RejectionReason::WorktreeFileMissingForObjectConversion => {
            "the file went missing while committing"
        }
        RejectionReason::FileToLargeOrBinary => "the file is too large or binary",
        RejectionReason::PathNotFoundInBaseTree => "the change was not found in the base tree",
        RejectionReason::UnsupportedDirectoryEntry => "unsupported directory entry",
        RejectionReason::UnsupportedTreeEntry => "unsupported file type",
        RejectionReason::MissingDiffSpecAssociation => {
            "the selected hunks no longer match the worktree"
        }
    }
}

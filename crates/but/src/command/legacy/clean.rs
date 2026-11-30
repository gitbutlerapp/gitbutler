use std::collections::HashSet;

use but_api::WorkspaceState;
use but_core::ref_metadata::StackId;
use nonempty::NonEmpty;

use crate::{
    command::legacy::discard::{self},
    theme::{Paint, Theme},
    utils::{CliOutput, CliOutputHuman, WriteWithUtils},
};

pub struct CleanOptions {
    pub dry_run: bool,
    pub include_upstream: bool,
}

pub fn handle(
    ctx: &mut but_ctx::Context,
    options: CleanOptions,
) -> anyhow::Result<(CleanOutcome, Option<WorkspaceState>)> {
    let empty_branches = find_empty_branches(ctx, options.include_upstream)?;

    let Some(empty_branches) = NonEmpty::from_vec(empty_branches) else {
        return Ok((
            CleanOutcome::NoEmptyBranches {
                dry_run: options.dry_run,
            },
            None,
        ));
    };

    if options.dry_run {
        let names = empty_branches.into_iter().map(|(_, name)| name).collect();
        return Ok((CleanOutcome::WouldDelete(names), None));
    }

    let mut guard = ctx.exclusive_worktree_access();
    let mut meta = ctx.meta()?;
    let (_outcome, ws) = discard::run(
        ctx,
        &mut meta,
        guard.write_permission(),
        discard::DiscardOperation::Branches(
            empty_branches
                .as_ref()
                .try_map(|b| gix::refs::FullName::try_from(format!("refs/heads/{}", b.1)))?,
        ),
        gitbutler_oplog::entry::OperationKind::CleanWorkspace,
    )?;

    let deleted = empty_branches.into_iter().map(|(_, name)| name).collect();
    Ok((CleanOutcome::Deleted(deleted), Some(ws)))
}

#[must_use]
pub enum CleanOutcome {
    NoEmptyBranches {
        dry_run: bool,
    },
    /// The names of the empty branches a dry run found.
    WouldDelete(Vec<String>),
    /// The names of the deleted empty branches.
    Deleted(Vec<String>),
}

impl CliOutputHuman for CleanOutcome {
    fn on_human(
        self,
        out: &mut dyn WriteWithUtils,
        _agent: bool,
        t: &'static Theme,
    ) -> anyhow::Result<()> {
        match self {
            CleanOutcome::NoEmptyBranches { .. } => {
                writeln!(out, "No empty branches found.")?;
            }
            CleanOutcome::WouldDelete(names) => {
                for name in &names {
                    writeln!(out, "Would delete branch: {}", t.attention.paint(name))?;
                }
                writeln!(
                    out,
                    "Found {} empty branch(es)",
                    t.important.paint(names.len().to_string())
                )?;
            }
            CleanOutcome::Deleted(names) => {
                for name in &names {
                    writeln!(out, "  Deleted branch: {}", t.local_branch.paint(name))?;
                }
                if !names.is_empty() {
                    writeln!(
                        out,
                        "{} Deleted {} empty branch(es)",
                        t.sym().success,
                        t.important.paint(names.len().to_string())
                    )?;
                }
            }
        }
        Ok(())
    }
}

/// An empty branch in the output of `but clean --json`.
#[derive(serde::Serialize, schemars::JsonSchema)]
pub(crate) struct CleanedBranchJson {
    /// The short name of the branch.
    name: String,
}

/// The output of `but clean --json`.
#[derive(serde::Serialize, schemars::JsonSchema)]
pub struct CleanJson {
    /// The empty branches that were deleted, or that would be deleted in a dry run.
    deleted: Vec<CleanedBranchJson>,
    /// Whether this was a dry run that deleted nothing.
    dry_run: bool,
}

impl CliOutput for CleanOutcome {
    type Json = CleanJson;

    fn on_json(self) -> CleanJson {
        let (names, dry_run) = match self {
            CleanOutcome::NoEmptyBranches { dry_run } => (Vec::new(), dry_run),
            CleanOutcome::WouldDelete(names) => (names, true),
            CleanOutcome::Deleted(names) => (names, false),
        };
        CleanJson {
            deleted: names
                .into_iter()
                .map(|name| CleanedBranchJson { name })
                .collect(),
            dry_run,
        }
    }
}

/// Returns a list of `(StackId, branch_name)` pairs for branches that are empty.
/// A branch is considered empty if:
/// - It has no local commits
/// - The stack has no assigned worktree changes
/// - It has no upstream-only commits (unless `include_upstream` is true)
fn find_empty_branches(
    ctx: &mut but_ctx::Context,
    include_upstream: bool,
) -> anyhow::Result<Vec<(StackId, String)>> {
    let stacks_with_changes = stacks_with_assigned_changes(ctx)?;

    let stacks = crate::legacy::workspace::applied_stacks_with_expensive_commit_info(ctx)?;

    let mut empty_branches = Vec::new();

    for stack_entry in &stacks {
        let Some(stack_id) = stack_entry.id else {
            continue;
        };

        // If the stack has assigned worktree changes, none of its branches are empty.
        if stacks_with_changes.contains(&stack_id) {
            continue;
        }

        for branch in &stack_entry.branches {
            let has_local_commits = !branch.commits.is_empty();
            let has_upstream_commits = !branch.upstream_commits.is_empty();

            if has_local_commits {
                continue;
            }

            if has_upstream_commits && !include_upstream {
                continue;
            }

            empty_branches.push((stack_id, branch.name.clone()));
        }
    }

    Ok(empty_branches)
}

fn stacks_with_assigned_changes(ctx: &but_ctx::Context) -> anyhow::Result<HashSet<StackId>> {
    let context_lines = ctx.settings.context_lines;
    let (_guard, repo, ws, mut db) = ctx.workspace_and_db_mut()?;
    let changes = but_core::diff::ui::worktree_changes(&repo)?.changes;
    let (assignments, _err) = but_hunk_assignment::assignments_with_fallback(
        db.hunk_assignments_mut()?,
        &repo,
        &ws,
        Some(changes),
        context_lines,
    )?;

    Ok(assignments.into_iter().filter_map(|a| a.stack_id).collect())
}

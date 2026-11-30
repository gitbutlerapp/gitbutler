use anyhow::Context as _;
use but_core::sync::RepoExclusive;
use but_ctx::Context;
use but_workspace::branch::apply::OutcomeStatus;
use gix::refs::{Category, FullName};
use serde::Serialize;

use crate::{
    CliResult,
    args::apply::Platform,
    bad_input,
    theme::{self, Paint as _, Theme},
    utils::{
        CliOutput, CliOutputHuman, IntermediateChannel, WriteWithUtils, rejection::shell_quote,
    },
};

pub enum ApplyOutcome {
    AlreadyApplied {
        requested_branch: FullName,
        outcome: but_workspace::branch::apply::Outcome,
    },
    Applied {
        requested_branch: FullName,
        outcome: but_workspace::branch::apply::Outcome,
    },
    ConflictAborted(ConflictAbortedOutcome),
}

impl CliOutputHuman for ApplyOutcome {
    fn is_rejection(&self) -> bool {
        match self {
            ApplyOutcome::ConflictAborted(..) => true,
            ApplyOutcome::AlreadyApplied { .. } | ApplyOutcome::Applied { .. } => false,
        }
    }

    fn on_human(
        self,
        out: &mut dyn WriteWithUtils,
        _agent: bool,
        theme: &'static Theme,
    ) -> anyhow::Result<()> {
        match self {
            ApplyOutcome::AlreadyApplied {
                requested_branch: branch,
                outcome: _,
            } => {
                writeln!(
                    out,
                    "Branch {} is already in the workspace; nothing changed",
                    theme::Branch(branch),
                )?;
            }
            ApplyOutcome::Applied {
                requested_branch,
                outcome,
            } => {
                fn write_applied_branch(
                    out: &mut dyn WriteWithUtils,
                    name: &gix::refs::FullNameRef,
                ) -> anyhow::Result<()> {
                    if name.category().is_some_and(|c| c == Category::RemoteBranch) {
                        writeln!(
                            out,
                            "Applied remote branch {} to workspace",
                            theme::Branch(name)
                        )?;
                    } else {
                        writeln!(out, "Applied branch {} to workspace", theme::Branch(name))?;
                    }

                    Ok(())
                }

                let applied_branches = outcome.applied_branches;

                if applied_branches.len() == 1 {
                    write_applied_branch(out, requested_branch.as_ref())?;
                } else {
                    for name in applied_branches {
                        write_applied_branch(out, name.as_ref())?;
                    }
                }
            }
            ApplyOutcome::ConflictAborted(outcome) => {
                writeln!(out, "Failed to apply branch: {outcome}")?;
                outcome.write_next_steps(out, theme)?;
            }
        }

        Ok(())
    }
}

/// The output of `but apply --json`.
#[derive(Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ApplyJson {
    status: OutcomeStatus,
    /// Whether the apply changed the workspace.
    workspace_changed: bool,
    /// The full ref names of the branches that were applied.
    applied_branches: Vec<String>,
    /// The full ref names of the stacks that conflict with the requested branch.
    conflicting_stacks: Vec<String>,
}

impl From<but_workspace::branch::apply::Outcome> for ApplyJson {
    fn from(value: but_workspace::branch::apply::Outcome) -> ApplyJson {
        ApplyJson {
            status: value.status,
            // `Outcome::workspace_changed()` is also true for the unpersisted
            // projection of a conflict-aborted apply.
            workspace_changed: value.status.persisted_mutation(),
            applied_branches: value
                .applied_branches
                .into_iter()
                .map(|branch| branch.to_string())
                .collect(),
            conflicting_stacks: value
                .conflicting_stacks
                .into_iter()
                .map(|stack| stack.ref_name.to_string())
                .collect(),
        }
    }
}

impl CliOutput for ApplyOutcome {
    type Json = ApplyJson;

    fn on_json(self) -> ApplyJson {
        let outcome = match self {
            ApplyOutcome::AlreadyApplied { outcome, .. }
            | ApplyOutcome::ConflictAborted(ConflictAbortedOutcome { outcome, .. })
            | ApplyOutcome::Applied { outcome, .. } => outcome,
        };

        ApplyJson::from(outcome)
    }
}

pub struct ConflictAbortedOutcome {
    pub requested_branch: FullName,
    pub outcome: but_workspace::branch::apply::Outcome,
}

impl ConflictAbortedOutcome {
    /// Name the commands that apply the requested branch anyway, as the refusal changed nothing.
    fn write_next_steps(&self, out: &mut dyn WriteWithUtils, t: &Theme) -> anyhow::Result<()> {
        let branch = self.requested_branch.shorten().to_string();
        let mut hints = Vec::new();
        if !self.outcome.conflicting_stacks.is_empty() {
            let unapply: String = self
                .outcome
                .conflicting_stacks
                .iter()
                .map(|stack| {
                    let name = stack.ref_name.shorten().to_string();
                    format!("but unapply {} && ", shell_quote(&name))
                })
                .collect();
            hints.push((
                format!(
                    "to apply {}, unapply what it conflicts with first:",
                    theme::Branch(&self.requested_branch)
                ),
                format!("{unapply}but apply {}", shell_quote(&branch)),
            ));
        }
        // A remote branch has no worktree command: `but worktree new origin/x` creates a new
        // local branch named `origin/x`.
        if self.requested_branch.category() == Some(Category::LocalBranch) {
            hints.push((
                format!(
                    "to leave the workspace as it is, check {} out in its own worktree:",
                    theme::Branch(&self.requested_branch)
                ),
                format!("but worktree new {}", shell_quote(&branch)),
            ));
        }
        if !hints.is_empty() {
            writeln!(out)?;
        }
        for (explanation, command) in hints {
            writeln!(out, "{} {explanation}", t.hint.paint("Hint:"))?;
            writeln!(out, "  {}", t.command_suggestion.paint(command))?;
        }
        Ok(())
    }
}

impl std::fmt::Display for ConflictAbortedOutcome {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if !self.outcome.conflicting_stacks.is_empty() {
            let short_name = self.requested_branch.shorten();
            let conflicting_stack_names = self
                .outcome
                .conflicting_stacks
                .iter()
                .map(|stack| theme::Branch(&stack.ref_name).to_string())
                .collect::<Vec<_>>()
                .join(", ");
            write!(
                f,
                "'{short_name}' conflicts with existing stack: {conflicting_stack_names}"
            )
        } else if matches!(self.outcome.status, OutcomeStatus::ConflictAborted) {
            let short_name = self.requested_branch.shorten();
            write!(
                f,
                "'{short_name}' could not be applied because it would cause conflicts"
            )
        } else {
            Ok(())
        }
    }
}

pub fn apply(
    ctx: &mut Context,
    _out: IntermediateChannel<'_>,
    args: Platform,
) -> CliResult<ApplyOutcome> {
    let mut guard = ctx.exclusive_worktree_access();

    let operation = {
        let (repo, ws, _) = ctx.workspace_and_db_with_perm(guard.read_permission())?;
        resolve(args, &repo, &ws)?
    };

    Ok(run(ctx, guard.write_permission(), operation).context("Failed to apply branch")?)
}

fn resolve(
    args: Platform,
    repo: &gix::Repository,
    ws: &but_graph::Workspace,
) -> CliResult<ApplyOperation> {
    let Platform { branch, json: _ } = args;

    let branch = branch
        .resolve_legacy_top_level_apply_branch_name(repo)
        .context("Failed to apply branch")?;
    let reference = repo
        .find_reference(&*branch)
        .context("Failed to apply branch")?;
    if ws.is_target_or_upstream(reference.name(), repo)? {
        return Err(bad_input(format!(
            "Cannot apply '{}': it is the workspace target branch.",
            reference.name().shorten()
        ))
        .hint("Apply a feature branch instead.")
        .into());
    }

    Ok(ApplyOperation { branch })
}

pub fn run(
    ctx: &mut Context,
    perm: &mut RepoExclusive,
    operation: ApplyOperation,
) -> anyhow::Result<ApplyOutcome> {
    let ApplyOperation { branch } = operation;

    let reference = {
        let repo = ctx.repo.get()?;
        repo.find_reference(&*branch)?.detach()
    };

    let outcome = but_api::branch::apply_with_perm(ctx, reference.name.as_ref(), perm)?;

    if !outcome.conflicting_stacks.is_empty() {
        return Ok(ApplyOutcome::ConflictAborted(ConflictAbortedOutcome {
            requested_branch: reference.name,
            outcome,
        }));
    }

    match outcome.status {
        OutcomeStatus::Applied => Ok(ApplyOutcome::Applied {
            requested_branch: reference.name,
            outcome,
        }),
        OutcomeStatus::AlreadyApplied => Ok(ApplyOutcome::AlreadyApplied {
            requested_branch: reference.name,
            outcome,
        }),
        OutcomeStatus::ConflictAborted => {
            Ok(ApplyOutcome::ConflictAborted(ConflictAbortedOutcome {
                requested_branch: reference.name,
                outcome,
            }))
        }
    }
}

pub struct ApplyOperation {
    pub branch: String,
}

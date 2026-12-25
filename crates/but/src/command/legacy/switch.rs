use std::time::SystemTime;

use anyhow::Context as _;
use bstr::ByteSlice as _;
use but_core::{
    WORKSPACE_REF_NAME,
    sync::{RepoExclusive, RepoShared},
};
use but_ctx::Context;
use gix::{
    refs::{Category, FullName},
    utils::AsBStr,
};
use itertools::Itertools as _;
use nonempty::NonEmpty;
use serde::Serialize;

use crate::{
    CliResult, IdMap,
    args::{
        atoms::{BranchArg, CliIdArg},
        switch::Platform,
    },
    bad_input,
    theme::{self, Theme},
    utils::{
        CliOutput, CliOutputHuman, IntermediateChannel, WriteWithUtils, change_source::InvokedFrom,
        rejection::shell_quote, time::format_relative_time,
    },
};

mod fuzzy_search_branch_picker_tui;

pub fn switch(
    ctx: &mut Context,
    mut out: IntermediateChannel<'_>,
    args: Platform,
    invoked_from: &InvokedFrom,
) -> CliResult<SwitchOutcome> {
    if let Some(worktree) = &invoked_from.linked_worktree {
        return Err(bad_input(format!("Cannot switch from worktree {worktree}"))
            .hint("Run `but switch` from the main worktree")
            .into());
    }
    let mut guard = ctx.exclusive_worktree_access();

    let operation = resolve(ctx, guard.read_permission(), &mut out, args, invoked_from)?;

    Ok(run(ctx, guard.write_permission(), operation)?)
}

fn resolve(
    ctx: &Context,
    perm: &RepoShared,
    out: &mut IntermediateChannel<'_>,
    args: Platform,
    invoked_from: &InvokedFrom,
) -> CliResult<SwitchOperation> {
    let Platform {
        target,
        workspace,
        json: _,
    } = args;

    if workspace {
        return Ok(SwitchOperation::Workspace);
    }

    if let Some(target) = target {
        let repo = ctx.repo.get()?;
        let id_map = IdMap::new_from_context(ctx, perm, Some(invoked_from))?;
        resolve_branch(&target, &repo, &id_map)
    } else {
        let Some(mut input) = out.prepare_for_terminal_input() else {
            return Err(bad_input(
                "Terminal input not available. Specify a branch or use `--workspace`",
            )
            .into());
        };

        let Some(items) = switch_branch_items(ctx, perm, None, true)? else {
            return Err(bad_input("Found no branches to switch to").into());
        };

        let Some(item) =
            fuzzy_search_branch_picker_tui::run_fuzzy_branch_picker(&mut input, items)?
        else {
            return Err(bad_input("No branch picked").into());
        };

        Ok(match item {
            SwitchBranchItem::Workspace => SwitchOperation::Workspace,
            SwitchBranchItem::Branch { name, .. } => {
                let branch = Category::LocalBranch.to_full_name(&*name)?;
                SwitchOperation::Branch { branch }
            }
        })
    }
}

/// Resolve `target` as a local branch's name, then as a CLI ID, then as the name of a remote's
/// branch that has no local one yet.
fn resolve_branch(
    target: &CliIdArg,
    repo: &gix::Repository,
    id_map: &IdMap,
) -> CliResult<SwitchOperation> {
    let named = BranchArg(target.0.clone()).resolve_local_or_remote_branch(repo);
    if let Ok(branch) = &named
        && branch.category() == Some(Category::LocalBranch)
    {
        let branch = branch.clone();
        return Ok(SwitchOperation::Branch { branch });
    }
    // `but status` shows CLI IDs, so they go before a remote's branch that has the same name.
    if let Some(applied) = target.try_resolve_branch(repo, id_map)? {
        let branch = applied.resolve_existing_local_branch(repo)?;
        return Ok(SwitchOperation::Branch { branch });
    }

    let remote = named?;
    let local = match repo.upstream_branch_and_remote_for_tracking_branch(remote.as_ref()) {
        Ok(Some((local, _))) if local.category() == Some(Category::LocalBranch) => local,
        // Such as the head of a pull request.
        _ => {
            return Err(bad_input(format!(
                "Cannot create a local branch for '{}'",
                remote.shorten()
            ))
            .hint(format!(
                "Run `but worktree new <branch> -A {}` to start a branch from it",
                shell_quote(&remote.to_string())
            ))
            .into());
        }
    };
    let name = local.shorten().to_string();
    if but_core::branch::is_technical_branch_name(local.shorten()) {
        return Err(bad_input(format!("The branch name '{name}' is reserved"))
            .hint("Run `but switch --workspace` to switch to your workspace")
            .into());
    }
    // Checkout would take the existing branch, which can have other commits than the remote's.
    if repo.try_find_reference(local.as_ref())?.is_some() {
        return Err(bad_input(format!("A local branch '{name}' already exists"))
            .hint(format!(
                "Run `but switch {}` to switch to it",
                shell_quote(&name)
            ))
            .into());
    }
    but_core::branch::refuse_colliding_refname(repo, local.as_ref(), None)?;
    Ok(SwitchOperation::RemoteBranch { remote, local })
}

pub fn run(
    ctx: &mut Context,
    perm: &mut RepoExclusive,
    operation: SwitchOperation,
) -> anyhow::Result<SwitchOutcome> {
    let old_head = ctx.repo.get()?.head_id()?.detach();
    let outcome: anyhow::Result<_> = match operation {
        SwitchOperation::Workspace => {
            let workspace_exists = {
                let repo = ctx.repo.get()?;
                repo.try_find_reference(WORKSPACE_REF_NAME)?.is_some()
            };
            if workspace_exists {
                let result = but_api::workspace::workspace_recreate_with_perm(ctx, perm)?;
                if result.already_on_workspace {
                    Ok(SwitchOutcome::AlreadyOnWorkspace)
                } else {
                    Ok(SwitchOutcome::Workspace {
                        conflicting_stacks: result.conflicting_stacks,
                    })
                }
            } else {
                but_api::legacy::virtual_branches::switch_back_to_workspace_with_perm(ctx, perm)?;
                Ok(SwitchOutcome::Workspace {
                    conflicting_stacks: Default::default(),
                })
            }
        }
        SwitchOperation::Branch { branch } => {
            but_api::branch::branch_checkout_with_perm(ctx, branch.clone(), perm)?;

            Ok(SwitchOutcome::Branch { branch })
        }
        SwitchOperation::RemoteBranch { remote, local } => {
            but_api::branch::branch_checkout_with_perm(ctx, remote, perm)?;

            Ok(SwitchOutcome::Branch { branch: local })
        }
    };
    let outcome = outcome?;
    if !matches!(outcome, SwitchOutcome::AlreadyOnWorkspace) {
        // Checkout is already complete: hook failure must not roll it back.
        let hook_result = {
            let repo = ctx.repo.get()?;
            but_core::hooks::post_checkout(
                repo.workdir().context("Checkout requires a worktree")?,
                old_head,
                repo.head_id()?.detach(),
            )
        };
        // Hooks can modify repository state, including when they fail.
        ctx.reload_repo_and_invalidate_workspace(perm)?;
        hook_result?;
    }
    Ok(outcome)
}

pub enum SwitchOperation {
    Workspace,
    Branch {
        branch: FullName,
    },
    /// Create `local`, which tracks `remote`, and switch to it.
    RemoteBranch {
        remote: FullName,
        local: FullName,
    },
}

#[must_use]
pub enum SwitchOutcome {
    Workspace { conflicting_stacks: Vec<FullName> },
    AlreadyOnWorkspace,
    Branch { branch: FullName },
}

impl CliOutputHuman for SwitchOutcome {
    fn on_human(
        self,
        out: &mut dyn WriteWithUtils,
        _agent: bool,
        theme: &'static Theme,
    ) -> anyhow::Result<()> {
        match self {
            SwitchOutcome::Workspace { conflicting_stacks } => {
                writeln!(out, "Switched to workspace")?;

                if !conflicting_stacks.is_empty() {
                    writeln!(out)?;
                    writeln!(
                        out,
                        "{} Failed to apply {} due to conflicts with existing {}",
                        theme.sym().warning,
                        conflicting_stacks.iter().map(theme::Branch).join(", "),
                        if conflicting_stacks.len() == 1 {
                            "stack"
                        } else {
                            "stacks"
                        },
                    )?;
                }
            }
            SwitchOutcome::AlreadyOnWorkspace => {
                writeln!(out, "Already on workspace")?;
            }
            SwitchOutcome::Branch { branch } => {
                writeln!(out, "Switched to branch {}", theme::Branch(branch))?
            }
        }

        Ok(())
    }
}

/// The output of `but switch --json`, null when switching to a branch.
#[derive(Serialize, schemars::JsonSchema)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum SwitchJson {
    /// The workspace is now checked out.
    SwitchedToWorkspace {
        /// Short names of the branches that could not be applied because they conflict with other branches.
        conflicting_branches: Vec<String>,
    },
}

impl CliOutput for SwitchOutcome {
    type Json = Option<SwitchJson>;

    fn on_json(self) -> Option<SwitchJson> {
        match self {
            SwitchOutcome::Workspace { conflicting_stacks } => {
                Some(SwitchJson::SwitchedToWorkspace {
                    conflicting_branches: conflicting_stacks
                        .into_iter()
                        .map(|b| b.shorten().to_string())
                        .collect(),
                })
            }
            SwitchOutcome::AlreadyOnWorkspace => Some(SwitchJson::SwitchedToWorkspace {
                conflicting_branches: Default::default(),
            }),
            SwitchOutcome::Branch { .. } => None,
        }
    }
}

#[derive(Debug, Clone)]
pub enum SwitchBranchItem {
    Workspace,
    Branch {
        name: String,
        updated_at: Option<i64>,
        updated_at_display: String,
    },
}

pub fn switch_branch_items(
    ctx: &Context,
    perm: &RepoShared,
    priority_branch: Option<&str>,
    include_workspace: bool,
) -> anyhow::Result<Option<NonEmpty<SwitchBranchItem>>> {
    let current_branch = {
        let repo = ctx.repo.get()?;
        repo.head_ref()?
            .map(|head_ref| head_ref.name().shorten().to_owned())
    };

    let branch_listings = but_api::branch::branch_list_with_perm(ctx, perm)
        .context("Failed to list branches available to switch to")?
        .into_iter()
        .flat_map(|stack| stack.branches)
        .map(|listed_branch| listed_branch.branch)
        .filter(|branch| branch.has_local)
        .filter(|branch| {
            current_branch
                .as_ref()
                .is_none_or(|current_branch| current_branch.as_bstr() != *branch.display_name)
        });

    let now = SystemTime::now();
    let mut branches = branch_listings
        .map(|listing| SwitchBranchItem::Branch {
            name: listing.display_name.to_str_lossy().into_owned(),
            updated_at: listing.updated_at_ms,
            updated_at_display: listing
                .updated_at_ms
                .map(|updated_at| format_relative_time(now, updated_at / 1000))
                .unwrap_or_default(),
        })
        .collect::<Vec<_>>();

    branches.sort_by(|a, b| match (a, b) {
        (SwitchBranchItem::Workspace, _) | (_, SwitchBranchItem::Workspace) => {
            std::cmp::Ordering::Less
        }
        (
            SwitchBranchItem::Branch {
                name: a_name,
                updated_at: a_updated_at,
                ..
            },
            SwitchBranchItem::Branch {
                name: b_name,
                updated_at: b_updated_at,
                ..
            },
        ) => (priority_branch == Some(b_name.as_str()))
            .cmp(&(priority_branch == Some(a_name.as_str())))
            .then_with(|| b_updated_at.cmp(a_updated_at))
            .then_with(|| a_name.cmp(b_name)),
    });

    let items = if crate::utils::in_single_branch_mode_with_perm(ctx, perm)? && include_workspace {
        NonEmpty {
            head: SwitchBranchItem::Workspace,
            tail: branches,
        }
    } else {
        let Some(items) = NonEmpty::from_vec(branches) else {
            return Ok(None);
        };
        items
    };

    Ok(Some(items))
}

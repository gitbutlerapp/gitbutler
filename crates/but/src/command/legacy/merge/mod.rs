//! `but merge <branch>...`: land one or more branches directly onto the target ref (the "avoid
//! pull requests" workflow).
//!
//! The landing itself — fetch, fast-forward or signed merge, push or local ref move, retry on a
//! moved target, and reconcile of the remaining branches — lives in `but_api::land::branch_land` so
//! every client shares it. This module only resolves the branch identifiers, derives the display
//! strings for the confirmation prompt, calls the API, and renders the result.
//!
//! A target without an upstream is landed locally: nothing is published and `but undo` reverts
//! it, so there is no confirmation.

pub(crate) mod messaging;

use std::fmt::Write;

use but_core::ChangeId;
use but_ctx::Context;

use crate::{
    CliResult, IdMap,
    args::atoms::CliIdArg,
    theme::{self, Paint},
    utils::{OutputChannel, rejection::shell_quote},
};

pub fn handle(
    ctx: &mut Context,
    out: &mut OutputChannel,
    branch_ids: &[CliIdArg],
    yes: bool,
    no_ff: bool,
    ff_only: bool,
    whole_stack: bool,
) -> CliResult<Vec<(gix::ObjectId, ChangeId)>> {
    // Resolve the branch identifiers and read the target configuration. The checkout guard runs
    // here so the user is never asked to confirm a land that can't happen; the API enforces it
    // again, along with the bottom-segment, conflicted-commit, and triangular-remote guards, before
    // mutating anything.
    let (branch_names, tips) = {
        let guard = ctx.exclusive_worktree_access();

        {
            let (_, ws, _db) = ctx.workspace_and_db_with_perm(guard.read_permission())?;
            but_api::land::ensure_landable_checkout(&ws)?;
        }

        let id_map = IdMap::new_from_context(ctx, guard.read_permission(), None)?;
        let mut branch_names: Vec<String> = Vec::new();
        for branch_id in branch_ids {
            let branch_name = branch_id
                .resolve_branch_in_workspace(&*ctx.repo.get()?, &id_map)?
                .0;
            // The same branch may be named twice, e.g. by its CLI ID and its name.
            if !branch_names.contains(&branch_name) {
                branch_names.push(branch_name);
            }
        }
        // The tips the user is asked about: the land refuses if a branch moves before it's
        // decided, as when an agent commits during the prompt or the fetch.
        let tips = {
            let repo = ctx.repo.get()?;
            branch_names
                .iter()
                .map(|branch_name| {
                    let mut reference = repo
                        .try_find_reference(&format!("refs/heads/{branch_name}"))?
                        .ok_or_else(|| anyhow::anyhow!("Branch {branch_name} not found"))?;
                    anyhow::Ok(reference.peel_to_id()?.detach())
                })
                .collect::<anyhow::Result<Vec<_>>>()?
        };

        (branch_names, tips)
    };
    let target = but_api::land::landing_target(ctx)?;
    let target_display = target.display_name();

    let landings = messaging::landings(ctx, &branch_names, whole_stack)?;
    // Publishing to a remote is hard to reverse, so it is confirmed. A local land is undoable.
    if target.remote().is_some() {
        // The command the refusal hints at quotes the names and repeats the flags, so it lands
        // what was asked for.
        let flags = [
            (no_ff, " --no-ff"),
            (ff_only, " --ff-only"),
            (whole_stack, " --whole-stack"),
        ]
        .into_iter()
        .filter_map(|(set, flag)| set.then_some(flag))
        .collect::<String>();
        let names = branch_names
            .iter()
            .map(|name| shell_quote(name))
            .collect::<Vec<_>>()
            .join(" ");

        target.verify_disclosure(ctx)?;
        messaging::confirm_direct_target_update(
            out,
            ctx,
            &landings,
            &target_display,
            yes,
            &format!("but merge {names}{flags} --yes"),
        )?;
    }

    // A local land is instant, so only the headline reports it.
    if target.remote().is_some() {
        let mut progress = out.progress_channel();
        writeln!(
            progress,
            "Landing {} onto {target_display}...",
            branch_names.join(", ")
        )?;
    }

    let head_before = ctx.repo.get()?.head_name()?;
    let roots = landings
        .into_iter()
        .map(|landing| (landing.branch, landing.lower))
        .collect::<Vec<_>>();
    let result = but_api::land::land_confirmed_branches(
        ctx,
        &roots,
        no_ff,
        ff_only,
        whole_stack,
        tips,
        &target,
    )?;

    messaging::report_land_result(
        out,
        ctx,
        &result,
        &branch_names,
        &target_display,
        target.remote(),
        target.branch(),
    )?;

    // In single-branch mode the reconcile checks out the target (or a generated branch) once the
    // checked-out branch has landed.
    let head_after = ctx.repo.get()?.head_name()?;
    if let Some(out) = out.for_human()
        && let Some(head) = head_after.filter(|head| Some(head) != head_before.as_ref())
    {
        writeln!(
            out,
            "Checked out {}.",
            theme::get().local_branch.paint(head.shorten().to_string())
        )?;
    }
    Ok(result.workspace.conflicted_commits)
}

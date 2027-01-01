use std::fmt::Write;

use anyhow::Context as _;
use but_api::legacy::workspace::WorkspaceBranchAndAncestorsPushOutcome;
use but_core::{RepositoryExt, extract_remote_name_and_short_name, sync::RepoShared};
use but_ctx::Context;
use but_workspace::legacy::push::{Force, RemoteCommits, UnpublishedTarget, is_only_behind};
use gitbutler_git::PushResult;
use gix::prelude::ObjectIdExt as _;
use serde::Serialize;

use crate::{
    CliError, CliId, CliResult, IdMap,
    args::push::{self, Command},
    bad_input,
    command::legacy::workspace_target,
    theme::{self, Paint, Theme},
    tui::text::strip_ansi_codes,
    utils::{
        CliOutput, CliOutputHuman, OutputChannel, WriteWithUtils, merged_upstream::MergedUpstream,
        shorten_hex_object_id, shorten_object_id,
    },
};

/// The hint for an identifier that doesn't name exactly one branch.
const USE_BRANCH_NAME_HINT: &str = "Use a branch name from `but status`";

/// The branches to push, resolved from the argument or interactive selection
enum BranchSelection {
    /// Push these branches (explicit argument or picker selection)
    Selected(Vec<String>),
    /// Push everything with unpushed commits (non-interactive default)
    All,
    /// Nothing to push, or the user declined
    None,
}

/// A branch that failed to push, in the output of `but push --json`.
#[derive(Debug, Clone, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub(crate) struct FailedBranch {
    /// The name of the branch.
    branch_name: String,
    /// Why the push failed, as plain text.
    error: String,
}

/// In a clone of a GitButler Code organization project with no push remote yet, make the
/// user's copy of it the push remote, so branches go there: the organization's project only
/// takes `main`.
#[cfg(feature = "nightly")]
async fn set_up_gitbutler_code_copy(ctx: &mut Context, out: &mut OutputChannel) -> CliResult<()> {
    match but_api::gitbutler_code::ensure_copy(ctx).await {
        Ok(Some(copy)) => {
            if let Some(out) = out.for_human() {
                writeln!(
                    out,
                    "Pushing to your copy {} from now on (remote {})",
                    copy.space.project, copy.remote
                )?;
            }
            Ok(())
        }
        Ok(None) => Ok(()),
        Err(err) if err.is::<but_api::gitbutler_code::NotSignedIn>() => {
            Err(crate::command::legacy::forge::move_repo::not_signed_in().into())
        }
        Err(err) => Err(err.into()),
    }
}

pub async fn handle(
    args: push::Command,
    ctx: &mut Context,
    out: &mut OutputChannel,
) -> CliResult<()> {
    #[cfg(feature = "nightly")]
    if !args.dry_run {
        set_up_gitbutler_code_copy(ctx, out).await?;
    }

    let push_remote = {
        let guard = ctx.shared_worktree_access();
        let (repo, ws, _) = ctx.workspace_and_db_with_perm(guard.read_permission())?;
        ws.push_remote_name(&repo)?
    };
    if push_remote.is_none() {
        return Err(bad_input("No push remote configured").into());
    }

    let gerrit_mode = {
        let repo = ctx.repo.get()?;
        repo.git_settings()?.gitbutler_gerrit_mode.unwrap_or(false)
    };

    if args.dry_run {
        return handle_dry_run(ctx, &args, out);
    }

    let id_map = {
        let guard = ctx.shared_worktree_access();
        IdMap::new_from_context(ctx, guard.read_permission(), None)?
    };

    let branch_selection = if let Some(ref branch_id) = args.branch_id {
        let branch_name = resolve_branch_name(ctx, &id_map, branch_id)?;
        BranchSelection::Selected(vec![branch_name])
    } else {
        handle_no_branch_specified(ctx, out)?
    };

    // Everything between here and the actual push (merged-upstream check,
    // conflict check, the push's own workspace computation) is silent and can
    // take a while; print feedback first so it doesn't look like a hang. The
    // All path prints its own progress and may turn out to be a no-op.
    if matches!(branch_selection, BranchSelection::Selected(_)) {
        let mut progress = out.progress_channel();
        writeln!(progress)?;
        writeln!(
            progress,
            "{}",
            theme::get().progress.paint("Preparing push...")
        )?;
    }

    // Pushing a branch that already landed in the target recreates or rewrites
    // remote state for work that is finished. The lower push layer silently
    // skips branches with an integrated push status, but that misses branches
    // that never had a remote; refuse explicitly-selected merged branches here.
    if let BranchSelection::Selected(names) = &branch_selection {
        let merged = MergedUpstream::from_ctx(ctx, args.allow_merged)?;
        for name in names {
            let full_name = gix::refs::FullName::try_from(format!("refs/heads/{name}"))?;
            merged.ensure_branch_not_merged(full_name.as_ref())?;
        }
    }

    match branch_selection {
        BranchSelection::All => {
            push_all_branches(ctx, &args, gerrit_mode, out).await?;
        }
        BranchSelection::Selected(branch_names) => {
            for branch_name in branch_names {
                let outcome =
                    push_single_branch(ctx, &branch_name, &args, gerrit_mode, out.is_json())
                        .await?;
                out.print_cli_output(outcome)?;
            }
        }
        BranchSelection::None => {}
    }

    Ok(())
}

/// A branch in the output of `but push --dry-run --json`.
#[derive(Debug, Clone, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DryRunBranchInfo {
    /// The name of the branch.
    branch_name: String,
    /// The name of the stack the branch is in.
    stack_name: String,
    /// The number of commits that would be pushed.
    unpushed_commits: usize,
    /// The name of the remote the branch would be pushed to.
    remote: String,
    /// The full name of the remote-tracking branch, as the bytes of the name.
    #[schemars(schema_with = "but_schemars::fullname_bytes")]
    remote_ref: gix::refs::FullName,
    /// The commits that would be pushed.
    commits: Vec<DryRunCommit>,
    /// Upstream commits that would be overwritten (requires force push)
    #[serde(skip_serializing_if = "Vec::is_empty")]
    upstream_commits: Vec<DryRunCommit>,
    requires_force: bool,
    /// Warning message if push cannot proceed safely
    #[serde(skip_serializing_if = "Option::is_none")]
    warning: Option<String>,
    /// Name of the branch this is stacked on top of (if any)
    #[serde(skip_serializing_if = "Option::is_none")]
    stacked_on: Option<String>,
    /// The remote branch as `<remote>/<branch>`, for display.
    #[serde(skip)]
    remote_branch: String,
    /// Whether the push of this branch would be refused.
    #[serde(skip)]
    refused: bool,
}

/// A commit in the output of `but push --dry-run --json`.
#[derive(Debug, Clone, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DryRunCommit {
    /// The shortened hash of the commit.
    sha_short: String,
    /// The full hash of the commit.
    sha: String,
    /// Commit message (first line)
    message: String,
}

fn handle_dry_run(ctx: &mut Context, args: &Command, out: &mut OutputChannel) -> CliResult<()> {
    let mut progress = out.progress_channel();

    writeln!(progress, "Fetching from remote...")?;

    but_api::legacy::virtual_branches::fetch_from_remotes(ctx, Some("dry_run_push".into()))?;

    let branches_with_info = get_branches_with_unpushed_info(ctx)?;

    let target;
    let mut refusals = std::collections::HashMap::new();
    let mut outcome: CliResult<()> = Ok(());

    let branches_to_show: Vec<_> = if let Some(branch_id) = &args.branch_id {
        let id_map = IdMap::legacy_new_from_context(ctx)?;
        let branch_name = resolve_branch_name(ctx, &id_map, branch_id)?;
        let branch = gix::refs::Category::LocalBranch.to_full_name(branch_name.as_str())?;
        // A refused push sends nothing, so there is nothing to preview.
        MergedUpstream::from_ctx(ctx, args.allow_merged)?
            .ensure_branch_not_merged(branch.as_ref())?;
        check_for_refusals(ctx, &branch_name, args)?;
        target = unpublished_target(ctx, Some(&branch_name))?;
        let to_push = if target.is_some() {
            Vec::new()
        } else {
            crate::legacy::workspace::branches_to_push(ctx, branch.as_ref())?
        };

        branches_with_info
            .into_iter()
            .filter(|(name, _, _)| to_push.contains(name))
            .collect()
    } else {
        // A non-interactive bare push makes one push per lane and reports each refusal, while the
        // other lanes still go out. A refused push also leaves behind the branches it would have
        // taken along. Like that push, report everything first and then exit non-zero.
        let candidates = get_push_candidates(ctx)?;
        target = unpublished_target(ctx, None)?;
        let attempted = candidates.len();
        let mut refused = 0;
        let mut clean = Vec::new();
        let mut refused_target = None;
        for candidate in candidates {
            let is_target = |target: &&UnpublishedTarget| {
                target.branch.shorten() == candidate.branch_name.as_str()
            };
            let target = target.as_ref().filter(is_target);
            let check = match refused_target {
                Some(refused) => Err(waits_for_target(refused)),
                None => check_for_refusals(ctx, &candidate.branch_name, args),
            };
            match check {
                // The target is pushed alone.
                Ok(()) if target.is_some() => {}
                Ok(()) => clean.push(candidate.branch_name),
                Err(refusal @ CliError::BadInput(_)) => {
                    refused += 1;
                    refused_target = refused_target.or(target);
                    for beneath in candidate.includes {
                        let note = format!(
                            "Would not be pushed, because the push of '{}' would be refused.",
                            candidate.branch_name
                        );
                        refusals.insert(beneath, note);
                    }
                    refusals.insert(candidate.branch_name, plain_text_error(&refusal));
                }
                Err(err) => return Err(err),
            }
        }
        if refused > 0 {
            // A worktree resting on a branch beneath a refused push still sends that branch.
            for name in clean {
                let branch = gix::refs::Category::LocalBranch.to_full_name(name.as_str())?;
                for pushed in crate::legacy::workspace::branches_to_push(ctx, branch.as_ref())? {
                    refusals.remove(&pushed);
                }
            }
            outcome = Err(bad_input(format!(
                "would refuse to push {refused} of {attempted} branch{}",
                if attempted == 1 { "" } else { "es" }
            ))
            .into());
        }

        branches_with_info
            .into_iter()
            .filter(|(_, count, _)| *count > 0)
            .collect()
    };

    let target = target
        .map(|target| dry_run_target(ctx, target, &refusals))
        .transpose()?;
    let mut dry_run_infos = Vec::from_iter(target);

    if branches_to_show.is_empty() && dry_run_infos.is_empty() {
        return out.print_cli_output(DryRunOutcome {
            branches: Vec::new(),
            refused: false,
        });
    }

    let lanes = crate::legacy::workspace::applied_lanes_with_expensive_commit_info(ctx)?;

    // Limit the shared lock to target resolution before continuing with dry-run analysis.
    let fallback_remote = {
        let guard = ctx.shared_worktree_access();
        workspace_target::ResolvedTarget::resolve_with_perm(ctx, guard.read_permission())?
            .push_remote_name()
            .map(str::to_owned)
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "Failed to determine push remote for dry-run push: workspace target has no push remote."
                )
            })?
    };
    let repo = ctx.repo.get()?.clone().for_commit_shortening();
    let remote_names = repo.remote_names();
    for (branch_name, unpushed_count, stack_name) in &branches_to_show {
        for stack_entry in &lanes {
            if let Some(branch_detail) = stack_entry.branch(branch_name) {
                let remote_ref = match &branch_detail.remote_tracking_ref_name {
                    Some(remote_ref) => remote_ref.clone(),
                    None => dry_run_remote_ref(&branch_detail.name, &fallback_remote)?,
                };
                let (remote, _) =
                    extract_remote_name_and_short_name(remote_ref.as_ref(), &remote_names)
                        .with_context(|| {
                            format!("Failed to determine remote for dry-run ref `{remote_ref}`")
                        })?;

                let commits: Vec<DryRunCommit> = branch_detail
                    .commits
                    .iter()
                    .filter(|c| matches!(c.state, but_workspace::ui::CommitState::LocalOnly))
                    .take(10) // Limit to first 10 commits for display
                    .map(|c| dry_run_commit(&repo, c.id, &c.message))
                    .collect();

                // Collect upstream commits (commits on remote but not local)
                let upstream_commits: Vec<DryRunCommit> = branch_detail
                    .upstream_commits
                    .iter()
                    .take(10) // Limit to first 10 commits for display
                    .map(|c| dry_run_commit(&repo, c.id, &c.message))
                    .collect();

                let requires_force = matches!(
                    branch_detail.push_status,
                    but_workspace::ui::PushStatus::UnpushedCommitsRequiringForce
                );

                let warning = if !upstream_commits.is_empty() && !requires_force {
                    Some(format!(
                        "Cannot push: {} upstream commit{} would be overwritten. Use force push to proceed.",
                        upstream_commits.len(),
                        if upstream_commits.len() == 1 { "" } else { "s" }
                    ))
                } else if !upstream_commits.is_empty() && requires_force {
                    Some(format!(
                        "Force push required: {} upstream commit{} will be overwritten.",
                        upstream_commits.len(),
                        if upstream_commits.len() == 1 { "" } else { "s" }
                    ))
                } else {
                    None
                };
                let refused = refusals.contains_key(branch_name);
                let warning = refusals.get(branch_name).cloned().or(warning);

                // Determine if this branch is stacked on another branch
                // by finding a branch whose tip matches this branch's base_commit
                let stacked_on = stack_entry
                    .branches
                    .iter()
                    .find(|b| b.tip == branch_detail.base_commit && b.name != branch_detail.name)
                    .map(|b| b.name.clone());

                // Extract branch name from remote_ref (e.g., refs/remotes/origin/branch -> branch)
                let remote_short_name =
                    extract_remote_name_and_short_name(remote_ref.as_ref(), &remote_names)
                        .map(|(_, short_name)| short_name.to_string())
                        .unwrap_or_else(|| remote_ref.shorten().to_string());
                let remote_branch = format!("{remote}/{remote_short_name}");

                dry_run_infos.push(DryRunBranchInfo {
                    branch_name: branch_name.clone(),
                    stack_name: stack_name.clone(),
                    unpushed_commits: *unpushed_count,
                    remote,
                    remote_ref,
                    commits,
                    upstream_commits,
                    requires_force,
                    warning,
                    stacked_on,
                    remote_branch,
                    refused,
                });

                break;
            }
        }
    }

    let refused = outcome.is_err();
    out.print_cli_output(DryRunOutcome {
        branches: dry_run_infos,
        refused,
    })?;
    outcome
}

#[must_use]
pub(crate) struct DryRunOutcome {
    branches: Vec<DryRunBranchInfo>,
    /// Whether some push would be refused, which leaves out the summary.
    refused: bool,
}

impl CliOutputHuman for DryRunOutcome {
    fn on_human(
        self,
        human: &mut dyn WriteWithUtils,
        _agent: bool,
        t: &'static Theme,
    ) -> anyhow::Result<()> {
        let Self { branches, refused } = self;
        if branches.is_empty() {
            writeln!(
                human,
                "{}",
                t.hint.paint("No branches have unpushed commits.")
            )?;
            return Ok(());
        }

        writeln!(human)?;
        writeln!(
            human,
            "{} {}",
            t.important.paint("Dry run:"),
            t.hint.paint("Showing what would be pushed")
        )?;
        writeln!(human)?;

        let mut branches_by_stack: std::collections::HashMap<String, Vec<&DryRunBranchInfo>> =
            std::collections::HashMap::new();
        for info in &branches {
            branches_by_stack
                .entry(info.stack_name.clone())
                .or_default()
                .push(info);
        }

        let mut stack_names: Vec<_> = branches_by_stack.keys().collect();
        stack_names.sort();

        for stack_name in stack_names {
            let branches = branches_by_stack.get(stack_name).unwrap();

            // Highlight stacked branches (multiple branches in same stack)
            if branches.len() > 1 {
                writeln!(
                    human,
                    "{} {} {}",
                    t.attention.paint("Stack:"),
                    t.local_branch.paint(stack_name),
                    t.hint.paint(format!("({} branches)", branches.len()))
                )?;
            }

            // Sort branches to show stacking order (top to bottom)
            let mut sorted_branches: Vec<_> = branches.to_vec();
            sorted_branches.sort_by(|a, b| {
                // If a is stacked on b, then a should come first (reverse of before)
                if a.stacked_on.as_ref() == Some(&b.branch_name) {
                    std::cmp::Ordering::Less
                } else if b.stacked_on.as_ref() == Some(&a.branch_name) {
                    std::cmp::Ordering::Greater
                } else {
                    a.branch_name.cmp(&b.branch_name)
                }
            });

            for info in sorted_branches.iter() {
                let has_stacked_on = info.stacked_on.is_some();
                let is_stacked_on = sorted_branches
                    .iter()
                    .any(|b| b.stacked_on.as_ref() == Some(&info.branch_name));

                let is_in_stack = has_stacked_on || is_stacked_on;
                let is_first = has_stacked_on && !is_stacked_on;
                let is_last = !has_stacked_on && is_stacked_on;
                let has_next = is_in_stack && !is_last;

                if is_in_stack && !is_first {
                    writeln!(human, "{}", t.hint.paint("│"))?;
                } else {
                    writeln!(human)?;
                }

                let gutter = if is_in_stack {
                    if is_first {
                        "┌─" // Top branch in stack
                    } else if is_last {
                        "└─" // Bottom branch in stack
                    } else {
                        "├─" // Middle branch
                    }
                } else {
                    "  " // Base branch (no parent)
                };

                if let Some(stacked_on) = &info.stacked_on {
                    writeln!(
                        human,
                        "{} {} {} {} {}",
                        t.hint.paint(gutter),
                        t.important.paint("Branch:"),
                        t.local_branch.paint(&info.branch_name),
                        t.hint.paint("↑"),
                        t.info.paint(format!("(on top of {stacked_on})"))
                    )?;
                } else {
                    writeln!(
                        human,
                        "{} {} {}",
                        t.hint.paint(gutter),
                        t.important.paint("Branch:"),
                        t.local_branch.paint(&info.branch_name)
                    )?;
                }

                let line_prefix = if has_next { "│ " } else { "  " };

                writeln!(
                    human,
                    "{}  {} {} {}",
                    t.hint.paint(line_prefix),
                    t.success.paint("→"),
                    t.hint.paint(if info.refused {
                        "Would not push to:"
                    } else {
                        "Would push to:"
                    }),
                    t.remote_branch.paint(&info.remote_branch)
                )?;
                writeln!(
                    human,
                    "{}  {} {} unpushed commit{}",
                    t.hint.paint(line_prefix),
                    t.hint.paint("Commits:"),
                    info.unpushed_commits,
                    if info.unpushed_commits == 1 { "" } else { "s" }
                )?;

                if !info.commits.is_empty() {
                    if is_in_stack {
                        writeln!(human, "{}", t.hint.paint(line_prefix))?;
                    } else {
                        writeln!(human)?;
                    }
                    for commit in &info.commits {
                        writeln!(
                            human,
                            "{}    {} {}",
                            t.hint.paint(line_prefix),
                            t.commit_id.paint(&commit.sha_short),
                            t.hint.paint(&commit.message)
                        )?;
                    }

                    if info.unpushed_commits > info.commits.len() {
                        writeln!(
                            human,
                            "{}    ... and {} more",
                            t.hint.paint(line_prefix),
                            info.unpushed_commits - info.commits.len()
                        )?;
                    }
                }

                if !info.upstream_commits.is_empty() {
                    writeln!(human)?;
                    writeln!(
                        human,
                        "{}  {} {} {} commit{}",
                        t.hint.paint(line_prefix),
                        t.sym().warning,
                        t.attention.paint("Upstream commits (on remote):"),
                        info.upstream_commits.len(),
                        if info.upstream_commits.len() == 1 {
                            ""
                        } else {
                            "s"
                        }
                    )?;
                    writeln!(human)?;
                    for commit in &info.upstream_commits {
                        writeln!(
                            human,
                            "{}    {} {}",
                            t.hint.paint(line_prefix),
                            t.error.paint(&commit.sha_short),
                            t.hint.paint(&commit.message)
                        )?;
                    }
                }

                if let Some(warning) = &info.warning {
                    writeln!(human)?;
                    // A refusal spans several lines, which all belong inside the gutter.
                    let warning = warning.replace('\n', &format!("\n{line_prefix}    "));
                    writeln!(
                        human,
                        "{}  {} {}",
                        t.hint.paint(line_prefix),
                        t.sym().warning.error(),
                        t.error.paint(&warning)
                    )?;
                }

                if info.requires_force {
                    writeln!(human)?;
                    writeln!(
                        human,
                        "{}  {} {}",
                        t.hint.paint(line_prefix),
                        t.sym().lightning,
                        t.attention.paint("Force push required")
                    )?;
                }
            }

            writeln!(human)?;
        }

        // The summary below counts every branch and invites the push, so a refusal ends the output.
        if refused {
            return Ok(());
        }

        let total_commits: usize = branches.iter().map(|i| i.unpushed_commits).sum();
        let total_branches = branches.len();

        writeln!(human)?;
        writeln!(
            human,
            "{} Would push {} {} across {} {}",
            t.important.paint("Summary:"),
            t.attention.paint(total_commits.to_string()),
            if total_commits == 1 {
                "commit"
            } else {
                "commits"
            },
            t.info.paint(total_branches.to_string()),
            if total_branches == 1 {
                "branch"
            } else {
                "branches"
            }
        )?;
        writeln!(human)?;
        writeln!(
            human,
            "{}",
            t.hint.paint("Run without --dry-run to push these changes.")
        )?;

        Ok(())
    }
}

/// The output of `but push --dry-run --json`.
#[derive(Serialize, schemars::JsonSchema)]
pub(crate) struct DryRunJson {
    /// The branches that have commits to push.
    branches: Vec<DryRunBranchInfo>,
}

impl CliOutput for DryRunOutcome {
    type Json = DryRunJson;

    fn on_json(self) -> DryRunJson {
        DryRunJson {
            branches: self.branches,
        }
    }
}

fn dry_run_commit(
    repo: &gix::Repository,
    id: gix::ObjectId,
    message: &bstr::BString,
) -> DryRunCommit {
    DryRunCommit {
        sha_short: shorten_object_id(repo, id),
        sha: id.to_string(),
        message: message.to_string().lines().next().unwrap_or("").to_string(),
    }
}

fn dry_run_target(
    ctx: &Context,
    target: UnpublishedTarget,
    refusals: &std::collections::HashMap<String, String>,
) -> anyhow::Result<DryRunBranchInfo> {
    let repo = ctx.repo.get()?.clone().for_commit_shortening();
    let ids = target.commits(&repo)?;
    let mut commits = Vec::new();
    // Limit to first 10 commits for display
    for &id in ids.iter().take(10) {
        let message = repo.find_commit(id)?.message_raw()?.to_owned();
        commits.push(dry_run_commit(&repo, id, &message));
    }
    let branch_name = target.branch.shorten().to_string();
    let warning = refusals.get(&branch_name).cloned();
    Ok(DryRunBranchInfo {
        stack_name: branch_name.clone(),
        branch_name,
        unpushed_commits: ids.len(),
        commits,
        upstream_commits: Vec::new(),
        requires_force: false,
        refused: warning.is_some(),
        warning,
        stacked_on: None,
        remote_branch: target.upstream.shorten().to_string(),
        remote: target.remote,
        remote_ref: target.upstream,
    })
}

fn dry_run_remote_ref(branch_name: &str, remote: &str) -> anyhow::Result<gix::refs::FullName> {
    Ok(format!("refs/remotes/{remote}/{branch_name}").try_into()?)
}

async fn push_single_branch(
    ctx: &mut Context,
    branch_name: &str,
    args: &Command,
    gerrit_mode: bool,
    is_json: bool,
) -> CliResult<SinglePushOutcome> {
    let result = push_single_branch_impl(ctx, branch_name, args, gerrit_mode).await?;
    // Only the human output shows the updated refs.
    let updates = if is_json || result.push.branch_sha_updates.is_empty() {
        Vec::new()
    } else {
        pushed_ref_updates(&PushDisplay::new(ctx, gerrit_mode)?, &result)
    };
    Ok(SinglePushOutcome { result, updates })
}

/// A ref the push updated on the remote, ready for display.
struct PushedRefUpdate {
    branch: String,
    remote_ref: String,
    before: String,
    after: String,
}

/// What displaying the refs a push updated needs, built once per push.
struct PushDisplay {
    repo: gix::Repository,
    gerrit_review_ref: Option<String>,
}

impl PushDisplay {
    fn new(ctx: &Context, gerrit_mode: bool) -> anyhow::Result<Self> {
        let repo = ctx.repo.get()?.clone().for_commit_shortening();
        let gerrit_review_ref = if gerrit_mode {
            let guard = ctx.shared_worktree_access();
            Some(gerrit_review_ref(ctx, guard.read_permission(), &repo)?)
        } else {
            None
        };
        Ok(PushDisplay {
            repo,
            gerrit_review_ref,
        })
    }
}

fn pushed_ref_updates(
    display: &PushDisplay,
    result: &but_api::legacy::workspace::WorkspaceBranchAndAncestorsPushOutcome,
) -> Vec<PushedRefUpdate> {
    result
        .push
        .branch_sha_updates
        .iter()
        .map(|(branch, before_sha, after_sha)| PushedRefUpdate {
            branch: branch.clone(),
            remote_ref: branch_remote_ref_for_display(
                &result.push,
                branch,
                display.gerrit_review_ref.as_deref(),
            ),
            before: previous_remote_tip_for_display(&display.repo, before_sha),
            after: shorten_hex_object_id(&display.repo, after_sha),
        })
        .collect()
}

fn write_pushed_ref_updates(
    out: &mut dyn WriteWithUtils,
    t: &Theme,
    updates: &[PushedRefUpdate],
) -> std::fmt::Result {
    for update in updates {
        writeln!(
            out,
            "  {} -> {} ({} -> {})",
            t.local_branch.paint(&update.branch),
            t.hint.paint(&update.remote_ref),
            t.hint.paint(&update.before),
            t.commit_id.paint(&update.after)
        )?;
    }
    Ok(())
}

#[must_use]
pub(crate) struct SinglePushOutcome {
    result: but_api::legacy::workspace::WorkspaceBranchAndAncestorsPushOutcome,
    updates: Vec<PushedRefUpdate>,
}

impl CliOutputHuman for SinglePushOutcome {
    fn on_human(
        self,
        human: &mut dyn WriteWithUtils,
        _agent: bool,
        t: &'static Theme,
    ) -> anyhow::Result<()> {
        writeln!(human)?;
        writeln!(human, "{} Push completed successfully", t.sym().success)?;
        writeln!(human)?;
        write_pushed_ref_updates(human, t, &self.updates)?;
        write_review_sync_warning(human, &self.result.review_sync)?;
        Ok(())
    }
}

/// The output of `but push <branch> --json`, and a pushed branch in the output of `but push --json`.
///
/// This serializes like [`WorkspaceBranchAndAncestorsPushOutcome`], which has no JSON schema of
/// its own.
#[derive(Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PushJson {
    /// The name of the remote the push defaulted to. A branch may track a different remote.
    remote: String,
    /// The pushed branches, each as `[branchName, remoteRefName, remoteBranchName]`.
    /// `remoteBranchName` is `remoteRefName` without `refs/remotes/<remote>/`.
    branch_to_remote: Vec<(String, String, String)>,
    /// The pushed branches with the commits the remote had before and has now, each as
    /// `[branchName, beforeSha, afterSha]`.
    branch_sha_updates: Vec<(String, String, String)>,
    /// The result of updating the descriptions and target branches of the related reviews.
    review_sync: but_forge::ReviewSyncOutcome,
}

impl From<WorkspaceBranchAndAncestorsPushOutcome> for PushJson {
    fn from(outcome: WorkspaceBranchAndAncestorsPushOutcome) -> PushJson {
        let WorkspaceBranchAndAncestorsPushOutcome {
            push:
                PushResult {
                    remote,
                    branch_to_remote,
                    branch_sha_updates,
                },
            review_sync,
        } = outcome;
        PushJson {
            remote,
            branch_to_remote: branch_to_remote
                .into_iter()
                .map(|(branch_name, remote_ref, remote_branch_name)| {
                    (branch_name, remote_ref.to_string(), remote_branch_name)
                })
                .collect(),
            branch_sha_updates,
            review_sync,
        }
    }
}

impl CliOutput for SinglePushOutcome {
    type Json = PushJson;

    fn on_json(self) -> PushJson {
        self.result.into()
    }
}

async fn push_single_branch_impl(
    ctx: &mut Context,
    branch_name: &str,
    args: &Command,
    gerrit_mode: bool,
) -> CliResult<but_api::legacy::workspace::WorkspaceBranchAndAncestorsPushOutcome> {
    check_for_conflicted_commits(ctx, branch_name)?;

    let gerrit_flags = get_gerrit_flags(args, branch_name, gerrit_mode)?;

    let branch = gix::refs::Category::LocalBranch.to_full_name(branch_name)?;
    let result = if unpublished_target(ctx, Some(branch_name))?.is_some() {
        // The target is in no lane and has no review to sync.
        but_api::legacy::workspace::workspace_branch_and_ancestors_push_only(
            ctx,
            Force::KeepTheirs,
            args.skip_force_push_protection,
            branch.as_ref(),
            !args.no_hooks,
            gerrit_flags,
        )
        .map(|push| WorkspaceBranchAndAncestorsPushOutcome {
            push,
            review_sync: but_forge::ReviewSyncOutcome::NotNeeded,
        })
    } else {
        but_api::legacy::workspace::workspace_branch_and_ancestors_push_with(
            ctx.to_sync(),
            Force::KeepTheirs,
            args.skip_force_push_protection,
            branch,
            !args.no_hooks,
            gerrit_flags,
        )
        .await
    };
    result.map_err(|err| explain_refusal(ctx, branch_name, err))
}

/// Say what to do if `err` is about commits on the remote that pushing `branch_name` would replace.
pub(crate) fn explain_refusal(ctx: &Context, branch_name: &str, err: anyhow::Error) -> CliError {
    let refusal = if let Some(remote) = err.downcast_ref() {
        refused_branch(ctx, remote)
    } else if err.downcast_ref() == Some(&but_error::Code::GitNonFastForward) {
        // Only pushes to the target fail like this.
        refused_target(ctx, branch_name)
    } else if err.downcast_ref() == Some(&but_error::Code::GitForcePushProtection) {
        Ok(bad_input(
            "Git refused to replace what is on the remote, as it may have commits that you don't.",
        )
        .hint("Someone may have pushed just now, so try again")
        .into())
    } else {
        return err.into();
    };
    refusal.unwrap_or_else(|_| err.into())
}

fn refused_branch(ctx: &Context, remote: &RemoteCommits) -> anyhow::Result<CliError> {
    let repo = ctx.repo.get()?.clone().for_commit_shortening();
    let branch = remote.branch.shorten();
    if ctx.project_meta()?.remote_target_ref(&repo)?.as_ref() == Some(&remote.upstream) {
        return refused_target(ctx, &branch.to_string());
    }
    let mut message = format!("{remote}:");
    let mut picks = String::new();
    for id in &remote.commits {
        let commit = dry_run_commit(
            &repo,
            *id,
            &repo.find_commit(*id)?.message_raw()?.to_owned(),
        );
        write!(message, "\n  {} {}", commit.sha_short, commit.message)?;
        write!(picks, " {}", commit.sha_short)?;
    }
    let branch = branch.to_string();
    let branch = crate::utils::rejection::shell_quote(&branch);
    let hint = format!(
        "To keep them, run `but pick{picks} -b {branch}`, then try again. If you don't want them, \
         run `but push {branch} -s`"
    );
    Ok(bad_input(message).hint(hint).into())
}

fn refused_target(ctx: &Context, branch_name: &str) -> anyhow::Result<CliError> {
    let project_meta = ctx.project_meta()?;
    let repo = ctx.repo.get()?;
    let upstream = project_meta
        .remote_target_ref(&repo)?
        .context("the target has no upstream")?;
    // An unpublished target can be in no lane, and pull then doesn't move it. It's never forced.
    let hint = match UnpublishedTarget::find(&repo, &project_meta)? {
        Some(target) => format!(
            "To put your commits on top of them, run `but switch {}`, then `but pull`, then push \
             again",
            target.branch.shorten()
        ),
        None => "To put your commits on top of them, run `but pull`, then push again. To replace \
                 them, push with `-s`"
            .into(),
    };
    Ok(bad_input(format!(
        "'{}' has commits that '{branch_name}' doesn't.",
        upstream.shorten()
    ))
    .hint(hint)
    .into())
}

/// Errors if any attempted branch failed to push, so the process exits
/// non-zero; per-branch failures are still printed and reported via JSON
/// first. An up-to-date workspace with nothing to push is not an error.
async fn push_all_branches(
    ctx: &mut Context,
    args: &Command,
    gerrit_mode: bool,
    out: &mut OutputChannel,
) -> CliResult<()> {
    let t = theme::get();
    let mut progress = out.progress_channel();
    let branches_to_push = get_push_candidates(ctx)?;

    if branches_to_push.is_empty() {
        return out.print_cli_output(BatchPushOutcome {
            pushed: Vec::new(),
            failed: Vec::new(),
            total_commits_pushed: 0,
        });
    }

    writeln!(progress)?;
    writeln!(progress, "{}", t.progress.paint("Pushing branches..."))?;
    writeln!(progress)?;

    let mut total_commits_pushed = 0;
    let mut pushed_results = Vec::new();
    let mut failed_branches = Vec::new();
    let mut only_refusals = true;
    let mut failed_target = None;

    for candidate in branches_to_push {
        let branch_name = candidate.branch_name;
        let unpushed_count = candidate.unpushed_commits;
        write!(
            progress,
            "  {} {}... ",
            t.info.paint("→"),
            t.important.paint(&branch_name)
        )?;

        let result = match &failed_target {
            Some(target) => Err(waits_for_target(target)),
            None => push_single_branch_impl(ctx, &branch_name, args, gerrit_mode).await,
        };
        match result {
            Ok(result) => {
                total_commits_pushed += unpushed_count;
                writeln!(
                    progress,
                    "{} ({} commit{})",
                    t.sym().success,
                    t.attention.paint(unpushed_count.to_string()),
                    if unpushed_count == 1 { "" } else { "s" }
                )?;
                pushed_results.push(result);
            }
            Err(e) => {
                failed_target = unpublished_target(ctx, None)?;
                only_refusals &= matches!(e, CliError::BadInput(_));
                let error = plain_text_error(&e);
                writeln!(progress, "{} {}", t.sym().error, t.error.paint(&error))?;
                failed_branches.push(FailedBranch {
                    branch_name: branch_name.clone(),
                    error,
                });
            }
        }
    }

    let attempted = failed_branches.len() + pushed_results.len();
    let failed_count = failed_branches.len();
    // Only the human output shows the updated refs.
    let display = (!out.is_json() && !pushed_results.is_empty())
        .then(|| PushDisplay::new(ctx, gerrit_mode))
        .transpose()?;
    let pushed = pushed_results
        .into_iter()
        .map(|result| {
            let updates = display
                .as_ref()
                .map(|display| pushed_ref_updates(display, &result))
                .unwrap_or_default();
            (result, updates)
        })
        .collect();
    out.print_cli_output(BatchPushOutcome {
        pushed,
        failed: failed_branches,
        total_commits_pushed,
    })?;

    if failed_count > 0 {
        let summary = format!(
            "failed to push {} of {} branch{}",
            failed_count,
            attempted,
            if attempted == 1 { "" } else { "es" }
        );
        return Err(if only_refusals {
            bad_input(summary).into()
        } else {
            anyhow::Error::msg(summary).into()
        });
    }

    Ok(())
}

#[must_use]
pub(crate) struct BatchPushOutcome {
    pushed: Vec<(
        but_api::legacy::workspace::WorkspaceBranchAndAncestorsPushOutcome,
        Vec<PushedRefUpdate>,
    )>,
    failed: Vec<FailedBranch>,
    total_commits_pushed: usize,
}

impl CliOutputHuman for BatchPushOutcome {
    fn on_human(
        self,
        human: &mut dyn WriteWithUtils,
        _agent: bool,
        t: &'static Theme,
    ) -> anyhow::Result<()> {
        let Self {
            pushed,
            failed,
            total_commits_pushed,
        } = self;
        if pushed.is_empty() && failed.is_empty() {
            writeln!(
                human,
                "{}",
                t.hint.paint("No branches have unpushed commits.")
            )?;
            return Ok(());
        }

        writeln!(human)?;

        if !pushed.is_empty() {
            writeln!(
                human,
                "{} {} {} {}",
                t.sym().success,
                t.success.paint("Successfully pushed"),
                t.attention.paint(total_commits_pushed.to_string()),
                if total_commits_pushed == 1 {
                    "commit"
                } else {
                    "commits"
                }
            )?;
            writeln!(human)?;

            for (result, updates) in &pushed {
                write_pushed_ref_updates(human, t, updates)?;
                write_review_sync_warning(human, &result.review_sync)?;
            }
        }

        if !failed.is_empty() {
            writeln!(human)?;
            writeln!(
                human,
                "{} Failed to push {} {}:",
                t.sym().error,
                t.error.paint(failed.len().to_string()),
                if failed.len() == 1 {
                    "branch"
                } else {
                    "branches"
                }
            )?;
            for failed in &failed {
                writeln!(
                    human,
                    "    {} - {}",
                    t.error.paint(&failed.branch_name),
                    t.hint.paint(&failed.error)
                )?;
            }
        }
        Ok(())
    }
}

/// The output of `but push --json` without a branch, which pushes every branch with unpushed
/// commits.
#[derive(Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub(crate) struct BatchPushJson {
    /// The branches that were pushed.
    pushed: Vec<PushJson>,
    /// The branches that failed to push.
    failed: Vec<FailedBranch>,
}

impl CliOutput for BatchPushOutcome {
    type Json = BatchPushJson;

    fn on_json(self) -> BatchPushJson {
        BatchPushJson {
            pushed: self
                .pushed
                .into_iter()
                .map(|(result, _)| result.into())
                .collect(),
            failed: self.failed,
        }
    }
}

/// An error as plain text. A refusal renders with its hint, which also has to reach JSON.
fn plain_text_error(error: &CliError) -> String {
    strip_ansi_codes(error.to_string().trim_end()).into_owned()
}

fn handle_no_branch_specified(
    ctx: &Context,
    out: &mut OutputChannel,
) -> anyhow::Result<BranchSelection> {
    let t = theme::get();

    // Check if we're in an interactive terminal with human output format.
    // This comes first: push_all_branches computes its own candidates, so
    // computing them here just to return All would be wasted work.
    if !out.can_prompt() {
        tracing::info!(
            "Non-interactive mode detected. Pushing all branches with unpushed commits..."
        );
        return Ok(BranchSelection::All);
    }

    let candidates = get_push_candidates(ctx)?;

    let mut progress = out.progress_channel();

    // Covers the empty workspace too, where this is vacuously true; either
    // way `but push` is a safe no-op rather than an error.
    if candidates.is_empty() {
        writeln!(progress)?;
        writeln!(
            progress,
            "{}",
            t.success
                .paint("✓ All branches are up to date with the remote.")
        )?;
        return Ok(BranchSelection::None);
    }

    // A single candidate that covers only itself is unambiguous; push it
    // without prompting. If it would fold in stack ancestors, still show the
    // picker so the user sees what else the push covers.
    if candidates.len() == 1 && candidates[0].includes.is_empty() {
        return Ok(BranchSelection::Selected(vec![
            candidates[0].branch_name.clone(),
        ]));
    }

    writeln!(progress)?;

    let options = candidates
        .iter()
        .map(|candidate| {
            let mut label = format!(
                "{} - {} unpushed commit{}",
                candidate.branch_name,
                candidate.unpushed_commits,
                if candidate.unpushed_commits == 1 {
                    ""
                } else {
                    "s"
                }
            );
            if !candidate.includes.is_empty() {
                label.push_str(&format!(" (also pushes {})", candidate.includes.join(", ")));
            }
            (label, candidate.branch_name.clone())
        })
        .collect::<Vec<_>>();
    let options = nonempty::NonEmpty::from_vec(options).context("No branches available to push")?;
    let mut input = out
        .prepare_for_terminal_input()
        .context("Human input required - run this in a terminal")?;

    // Preselect everything so plain Enter pushes all candidates; the picker
    // starts empty otherwise, making Enter a silent no-op.
    let selected_branches = input
        .prompt_multi_select_with_help(
            "Which branch(es) would you like to push?",
            &options,
            (0..options.len()).collect(),
            Vec::new(),
            |_| None,
        )?
        .ok_or_else(|| anyhow::anyhow!("Selection aborted"))?
        .into_iter()
        .cloned()
        .collect::<Vec<_>>();

    if selected_branches.is_empty() {
        Ok(BranchSelection::None)
    } else {
        Ok(BranchSelection::Selected(selected_branches))
    }
}

/// A branch worth offering for push: the topmost branch with unpushed commits
/// in its stack. Pushing a branch always pushes its stack ancestors too, so
/// lower branches of the same stack are folded into one candidate instead of
/// being offered (and pushed) separately.
struct PushCandidate {
    branch_name: String,
    /// Unpushed commits across this branch and its ancestors.
    unpushed_commits: usize,
    /// Ancestor branches with unpushed commits that this push also covers.
    includes: Vec<String>,
}

/// Why a bare push stops once the target branch can't be published: a forge makes the first branch it
/// gets the default one, and with another branch on the remote, the next push leaves out the target.
fn waits_for_target(target: &UnpublishedTarget) -> CliError {
    bad_input(format!(
        "'{}' has to be published first.",
        target.branch.shorten()
    ))
    .into()
}

/// Returns one push candidate per lane that has unpushed commits. Lanes come stacks first,
/// then worktrees in tip order, so whatever a worktree rests on is pushed before it.
///
/// While the remote is empty, a target branch in no lane comes before them, as a forge makes the
/// first branch it gets the default one.
fn get_push_candidates(ctx: &Context) -> anyhow::Result<Vec<PushCandidate>> {
    let lanes = crate::legacy::workspace::applied_lanes_with_expensive_commit_info(ctx)?;

    let mut candidates = Vec::new();
    if let Some(target) = unpublished_target(ctx, None)? {
        candidates.push(PushCandidate {
            branch_name: target.branch.shorten().to_string(),
            unpushed_commits: target.commits(&*ctx.repo.get()?)?.len(),
            includes: Vec::new(),
        });
    }
    for stack in &lanes {
        // Branches are ordered topmost-first; the first one with unpushed
        // commits is the candidate, everything below it comes along.
        let mut unpushed = Vec::new();
        for branch in &stack.branches {
            let count = branch_unpushed_count(ctx, branch)?;
            if count > 0 {
                unpushed.push((branch.name.clone(), count));
            }
        }
        let mut unpushed = unpushed.into_iter();
        if let Some((branch_name, count)) = unpushed.next() {
            let mut unpushed_commits = count;
            let mut includes = Vec::new();
            for (name, count) in unpushed {
                unpushed_commits += count;
                includes.push(name);
            }
            candidates.push(PushCandidate {
                branch_name,
                unpushed_commits,
                includes,
            });
        }
    }
    Ok(candidates)
}

/// The target branch if pushing `branch_name`, or everything for `None`, publishes it to a remote
/// that doesn't have it. A lane with commits of the target pushes it like any other branch.
fn unpublished_target(
    ctx: &Context,
    branch_name: Option<&str>,
) -> anyhow::Result<Option<UnpublishedTarget>> {
    let Some(target) = UnpublishedTarget::find(&*ctx.repo.get()?, &ctx.project_meta()?)? else {
        return Ok(None);
    };
    let is_pushed = match branch_name {
        Some(name) => target.branch.shorten() == name,
        // On a remote with other branches, someone may have renamed or deleted it.
        None => target.remote_tips.is_empty(),
    };
    if !is_pushed {
        return Ok(None);
    }
    let is_in_lane = crate::legacy::workspace::applied_lanes(ctx)?
        .iter()
        .flat_map(|lane| &lane.branches)
        .any(|branch| branch.reference == target.branch && !branch.commits.is_empty());
    Ok((!is_in_lane).then_some(target))
}

fn branch_unpushed_count(
    ctx: &Context,
    branch: &crate::legacy::workspace::HeadInfoBranch,
) -> anyhow::Result<usize> {
    // Count only commits that are LocalOnly (not pushed to remote).
    // LocalAndRemote means it exists on both, Integrated means it's already in base.
    let local_only_count = branch
        .commits
        .iter()
        .filter(|c| matches!(c.state, but_workspace::ui::CommitState::LocalOnly))
        .count();

    // Additionally check if push_status indicates there are unpushed commits
    // even if we don't find any LocalOnly commits (e.g., for new branches).
    let count = match branch.push_status {
        but_workspace::ui::PushStatus::CompletelyUnpushed => {
            branch.commits.len().max(local_only_count)
        }
        but_workspace::ui::PushStatus::UnpushedCommits
        | but_workspace::ui::PushStatus::UnpushedCommitsRequiringForce => {
            local_only_count.max(1) // At least 1 if push_status says so
        }
        _ => local_only_count,
    };
    // A branch that is only behind its remote has nothing to push, though its status asks for force.
    if count > 0
        && let Some(upstream) = &branch.remote_tracking_ref_name
        && is_only_behind(
            &*ctx.repo.get()?,
            branch.reference.as_ref(),
            upstream.as_ref(),
        )?
    {
        return Ok(0);
    }
    Ok(count)
}

fn get_branches_with_unpushed_info(ctx: &Context) -> anyhow::Result<Vec<(String, usize, String)>> {
    let lanes = crate::legacy::workspace::applied_lanes_with_expensive_commit_info(ctx)?;

    let mut branches_info = Vec::new();

    for stack in lanes {
        let stack_name = stack
            .top_branch_name()
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| "unnamed".to_string());

        for branch in &stack.branches {
            branches_info.push((
                branch.name.clone(),
                branch_unpushed_count(ctx, branch)?,
                stack_name.clone(),
            ));
        }
    }

    // Sort by stack name and then by branch name for consistent ordering
    branches_info.sort_by(|a, b| a.2.cmp(&b.2).then(a.0.cmp(&b.0)));

    Ok(branches_info)
}

pub fn get_gerrit_flags(
    args: &Command,
    branch_name: &str,
    gerrit_mode: bool,
) -> anyhow::Result<Vec<but_gerrit::PushFlag>> {
    let has_gerrit_flag = args.wip
        || args.ready
        || !args.hashtag.is_empty()
        || args.topic.is_some()
        || args.topic_from_branch
        || args.private;

    if has_gerrit_flag && !gerrit_mode {
        return Err(anyhow::anyhow!(
            "Gerrit push flags (--wip, --ready, --hashtag/--tag, --topic, --topic-from-branch, --private) can only be used when gerrit_mode is enabled for this repository"
        ));
    }

    if !gerrit_mode {
        return Ok(vec![]);
    }

    let mut flags = Vec::new();

    // Handle Wip/Ready - Ready is default if neither is specified
    if args.wip {
        flags.push(but_gerrit::PushFlag::Wip);
    } else {
        flags.push(but_gerrit::PushFlag::Ready);
    }

    for hashtag in &args.hashtag {
        if hashtag.trim().is_empty() {
            return Err(anyhow::anyhow!("Hashtag cannot be empty"));
        }
        flags.push(but_gerrit::PushFlag::Hashtag(hashtag.clone()));
    }

    if let Some(topic) = &args.topic {
        if topic.trim().is_empty() {
            return Err(anyhow::anyhow!("Topic cannot be empty"));
        }
        flags.push(but_gerrit::PushFlag::Topic(topic.clone()));
    } else if args.topic_from_branch {
        flags.push(but_gerrit::PushFlag::Topic(branch_name.to_string()));
    }

    if args.private {
        flags.push(but_gerrit::PushFlag::Private);
    }

    Ok(flags)
}

fn resolve_branch_name(ctx: &mut Context, id_map: &IdMap, branch_id: &str) -> CliResult<String> {
    let cli_ids = id_map.parse_using_context(branch_id, ctx)?;

    if cli_ids.is_empty() {
        // If no CliId matches, treat as literal branch name but validate it exists
        let available_branches = get_available_branch_names(ctx)?;
        if !available_branches.contains(&branch_id.to_string())
            && unpublished_target(ctx, Some(branch_id))?.is_none()
        {
            if ctx
                .project_meta()?
                .target_ref
                .is_some_and(|target| target.shorten() == branch_id)
            {
                return Err(bad_input(format!(
                    "Cannot push '{branch_id}': it is the workspace target branch."
                ))
                .hint(format!(
                    "Push a feature branch instead, or merge one into '{branch_id}' with `but merge <branch>`"
                ))
                .into());
            }
            return Err(bad_input(format!(
                "Branch '{}' not found. Available branches:\n{}",
                branch_id,
                format_branch_suggestions(&available_branches)
            ))
            .hint(format!(
                "If '{branch_id}' exists but isn't applied, run `but apply {branch_id}` first"
            ))
            .into());
        }
        return Ok(branch_id.to_string());
    }

    if cli_ids.len() > 1 {
        let branch_names: Vec<String> = cli_ids
            .iter()
            .filter_map(|id| match id {
                CliId::Branch(branch) => Some(branch.name.clone()),
                _ => None,
            })
            .collect();

        if !branch_names.is_empty() {
            return Err(bad_input(format!(
                "Ambiguous branch identifier '{}'. Did you mean one of:\n{}",
                branch_id,
                format_branch_suggestions(&branch_names)
            ))
            .hint(USE_BRANCH_NAME_HINT)
            .into());
        } else {
            return Err(bad_input(format!(
                "Identifier '{branch_id}' matches multiple non-branch items."
            ))
            .hint(USE_BRANCH_NAME_HINT)
            .into());
        }
    }

    match &cli_ids[0] {
        CliId::Branch(branch) => Ok(branch.name.clone()),
        _ => Err(bad_input(format!(
            "Expected branch identifier, got {}.",
            cli_ids[0].kind_for_humans()
        ))
        .hint(USE_BRANCH_NAME_HINT)
        .into()),
    }
}

fn get_available_branch_names(ctx: &Context) -> anyhow::Result<Vec<String>> {
    let lanes = crate::legacy::workspace::applied_lanes_with_expensive_commit_info(ctx)?;
    let mut branch_names = Vec::new();

    for stack in lanes {
        for branch in &stack.branches {
            branch_names.push(branch.name.clone());
        }
    }

    branch_names.sort();
    branch_names.dedup();
    Ok(branch_names)
}

fn format_branch_suggestions(branches: &[String]) -> String {
    if branches.is_empty() {
        return "  (no branches available)".to_string();
    }

    branches
        .iter()
        .map(|name| format!("  - {name}"))
        .collect::<Vec<_>>()
        .join("\n")
}

fn previous_remote_tip_for_display(repo: &gix::Repository, before_sha: &str) -> String {
    match gix::ObjectId::from_hex(before_sha.as_bytes()) {
        Ok(id) if id.is_null() => "(new branch)".to_string(),
        _ => shorten_hex_object_id(repo, before_sha),
    }
}

fn branch_remote_ref_for_display(
    result: &PushResult,
    branch: &str,
    gerrit_review_ref: Option<&str>,
) -> String {
    if let Some(review_ref) = gerrit_review_ref {
        return review_ref.to_string();
    }

    result
        .branch_to_remote
        .iter()
        .find(|(pushed_branch, _, _)| pushed_branch == branch)
        .map(|(_, remote_ref, _)| remote_ref.shorten().to_string())
        .unwrap_or_else(|| format!("{}/{}", result.remote, branch))
}

fn write_review_sync_warning(
    out: &mut dyn std::fmt::Write,
    outcome: &but_forge::ReviewSyncOutcome,
) -> std::fmt::Result {
    if let but_forge::ReviewSyncOutcome::Failed { message } = outcome {
        let t = theme::get();
        writeln!(
            out,
            "{} Push succeeded, but review synchronization failed: {}",
            t.sym().warning,
            t.hint.paint(message)
        )?;
    }
    Ok(())
}

fn gerrit_review_ref(
    ctx: &Context,
    perm: &RepoShared,
    repo: &gix::Repository,
) -> anyhow::Result<String> {
    let target_ref_name = workspace_target::ResolvedTarget::resolve_with_perm(ctx, perm)?
        .ref_name()
        .map(ToOwned::to_owned)
        .ok_or_else(|| anyhow::anyhow!("Failed to determine Gerrit target branch"))?;
    let remote_names = repo.remote_names();
    let target_branch =
        but_core::extract_remote_name_and_short_name(target_ref_name.as_ref(), &remote_names)
            .map(|(_, short_name)| short_name.to_string())
            .unwrap_or_else(|| target_ref_name.shorten().to_string());

    Ok(format!("refs/for/{target_branch}"))
}

/// Fail like a push of `branch_name` would, as far as the last fetch tells.
fn check_for_refusals(ctx: &Context, branch_name: &str, args: &Command) -> CliResult<()> {
    check_for_conflicted_commits(ctx, branch_name)?;
    if args.skip_force_push_protection {
        return Ok(());
    }
    let branch = gix::refs::Category::LocalBranch.to_full_name(branch_name)?;
    match crate::legacy::workspace::remote_commits_in_push(ctx, branch.as_ref())? {
        Some(remote) => Err(refused_branch(ctx, &remote)?),
        None => Ok(()),
    }
}

/// The push covers the branch and everything beneath it, named by a branch
/// or not, so all of that is checked. Refuses as bad input if conflicted
/// commits are found.
fn check_for_conflicted_commits(ctx: &Context, branch_name: &str) -> CliResult<()> {
    let branch = gix::refs::Category::LocalBranch.to_full_name(branch_name)?;
    let mut conflicted = Vec::new();
    let mut switch = String::new();
    if let Some(target) = unpublished_target(ctx, Some(branch_name))? {
        let repo = ctx.repo.get()?;
        for id in target.commits(&repo)? {
            if but_core::Commit::from_id(id.attach(&repo))?.is_conflicted() {
                conflicted.push(id);
            }
        }
        // Only the commits of lanes can be resolved.
        switch = format!("`but switch {branch_name}`, then ");
    } else {
        let commits =
            crate::legacy::workspace::push_scope_with_expensive_commit_info(ctx, branch.as_ref())?
                .with_context(|| {
                    format!("Branch '{branch_name}' not found when checking for conflicts")
                })?;
        conflicted.extend(commits.iter().filter(|c| c.has_conflicts).map(|c| c.id));
    }
    if conflicted.is_empty() {
        return Ok(());
    }
    let repo = ctx.repo.get()?.clone().for_commit_shortening();
    // Only pay for the map when the error actually prints.
    let id_map = crate::IdMap::legacy_new_from_context(ctx).ok();
    let conflicted_commits: Vec<String> = conflicted
        .iter()
        .map(|id| {
            id_map
                .as_ref()
                .and_then(|id_map| id_map.change_id_ref(*id))
                .map(|change_id| change_id.padded_short_id())
                .unwrap_or_else(|| shorten_object_id(&repo, *id))
        })
        .collect();
    // The push scope lists commits top to base, and conflicts resolve oldest first.
    let oldest = &conflicted_commits[conflicted_commits.len() - 1];
    Err(bad_input(format!(
        "Cannot push branch '{}': the push would include {} conflicted commit{}.\n\
             Conflicted commits: {}",
        branch_name,
        conflicted_commits.len(),
        if conflicted_commits.len() == 1 {
            ""
        } else {
            "s"
        },
        conflicted_commits.join(", ")
    ))
    // Unlike `but resolve <commit>`, this works with a branch checked out and on a worktree's
    // branch too.
    .hint(format!(
        "Start resolving with {switch}`but resolve conflicts {oldest}`, then push again"
    ))
    .into())
}

#[cfg(test)]
mod tests {
    use super::branch_remote_ref_for_display;
    use gitbutler_git::PushResult;

    #[test]
    fn branch_remote_ref_display_uses_recorded_remote_ref() -> anyhow::Result<()> {
        let result = PushResult {
            remote: "origin".to_string(),
            branch_to_remote: vec![(
                "feature".to_string(),
                "refs/remotes/upstream/feature".try_into()?,
                "feature".to_string(),
            )],
            branch_sha_updates: vec![],
        };

        assert_eq!(
            branch_remote_ref_for_display(&result, "feature", None),
            "upstream/feature"
        );
        Ok(())
    }

    #[test]
    fn branch_remote_ref_display_uses_gerrit_review_ref() {
        let result = PushResult {
            remote: "origin".to_string(),
            branch_to_remote: vec![],
            branch_sha_updates: vec![],
        };

        assert_eq!(
            branch_remote_ref_for_display(&result, "feature", Some("refs/for/main")),
            "refs/for/main"
        );
    }
}

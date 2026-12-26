mod json;

use std::fmt::Write;

use anyhow::Context as _;
use bstr::ByteSlice as _;

use but_api::WorkspaceState;
use but_core::{DryRun, RepositoryExt};
use but_ctx::Context;
use but_workspace::{legacy::push::UnpublishedTarget, ref_info::SegmentIdentity};
use json::{BaseBranchInfo, BranchStatusInfo, PullCheckOutput, UpstreamCommit, UpstreamInfo};
use serde::{Deserialize, Serialize};

use crate::{
    CliResult,
    args::PullUpdate,
    bad_input,
    command::legacy::resolve::ConflictedCommit,
    command::legacy::upstream::{
        self, BranchStatus as PullBranchStatus, BranchStatusInfo as PullBranchStatusInfo,
    },
    theme::{self, Paint, Theme},
    utils::{CliOutput, CliOutputHuman, OutputChannel, WriteWithUtils, shorten_hex_object_id},
};

/// The output of `but pull --json`.
#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PullResult {
    /// How the pull went: `up_to_date`, `completed`, `completed_with_conflicts` or `error`.
    status: String,
    /// The URL of the target branch on its remote, null when it has no upstream.
    upstream_url: Option<String>,
    /// The number of incoming commits on the target branch.
    upstream_commits_found: usize,
    /// The first few incoming commits.
    recent_commits: Vec<CommitInfo>,
    /// The branches the pull updated or tried to update.
    branches_to_update: Vec<BranchUpdateInfo>,
    /// The names of the branches that were integrated into the target.
    integrated_branches: Vec<String>,
    /// The branches that ended up conflicted.
    conflicts: Vec<ConflictInfo>,
    /// Counts of what happened to the branches.
    summary: PullSummary,
    /// The command that undoes the pull, null when nothing changed.
    undo_command: Option<String>,
}

/// An incoming commit in the output of `but pull --json`.
#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
struct CommitInfo {
    /// The full hash of the commit.
    id: String,
    /// The full commit message.
    message: String,
}

/// A branch the pull updated in the output of `but pull --json`.
#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
struct BranchUpdateInfo {
    /// The name of the branch.
    name: String,
    /// What the pull does to the branch: `updatable`, `integrated` or `conflicted_rebasable`.
    status: String,
    /// Not filled in yet, always 0.
    commit_count: usize,
    /// Not filled in yet, always empty.
    conflicts: Vec<String>,
}

/// A conflicted branch in the output of `but pull --json`.
#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
struct ConflictInfo {
    /// The name of the branch.
    branch: String,
    /// Not filled in yet, always empty.
    files: Vec<String>,
    /// Not filled in yet, always null.
    upstream_commit: Option<String>,
    /// The conflicted commits on the branch.
    #[serde(default)]
    commits: Vec<ConflictedCommitInfo>,
}

/// A conflicted commit in the output of `but pull --json`.
#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
struct ConflictedCommitInfo {
    /// The short ID of the commit.
    id: String,
    /// The commit message.
    message: String,
}

/// Counts of what `but pull` did to the branches.
#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
struct PullSummary {
    /// The number of branches that were rebased without conflicts.
    branches_updated: usize,
    /// The number of branches that ended up conflicted.
    branches_conflicted: usize,
    /// The number of branches that were integrated into the target.
    branches_integrated: usize,
    /// Not filled in yet, always 0.
    branches_unchanged: usize,
}

pub async fn handle(
    ctx: &mut Context,
    out: &mut OutputChannel,
    check_only: bool,
    update: &[PullUpdate],
) -> CliResult<Option<WorkspaceState>> {
    if check_only {
        handle_check(ctx, out, update).await?;
        Ok(None)
    } else {
        handle_pull(ctx, out, update).await
    }
}

/// Whether updating the lanes `update` selects would change anything, as
/// [`but_api::workspace::is_behind_target()`] tells.
fn is_behind(
    ctx: &Context,
    head_info: &but_workspace::RefInfo,
    update: &[PullUpdate],
    base_branch: &gitbutler_branch_actions::BaseBranch,
) -> anyhow::Result<bool> {
    let tip = base_branch
        .current_sha
        .context("The configured target upstream ref is unavailable")?;
    but_api::workspace::is_behind_target(
        &*ctx.repo.get()?,
        head_info,
        upstream::scope(update),
        tip,
        base_branch.base_sha,
    )
}

/// Whether the target branch has an upstream. Without one, for example in a repository without a
/// remote, a pull needs nothing but the local target branch.
fn target_has_upstream(ctx: &Context) -> anyhow::Result<bool> {
    let repo = ctx.repo.get()?;
    Ok(ctx.project_meta()?.remote_target_ref(&repo)?.is_some())
}

/// A hint for a target that tracks nothing although the remote has its branch, like a `main`
/// pushed without `-u`. A pull doesn't fetch for such a target, and choosing it as the target
/// again makes it track that branch.
fn untracked_target_hint(ctx: &Context, has_upstream: bool) -> anyhow::Result<Option<String>> {
    if has_upstream {
        return Ok(None);
    }
    let Some(target_ref) = ctx.project_meta()?.target_ref else {
        return Ok(None);
    };
    let repo = ctx.repo.get()?;
    let Some(mut target) = repo.try_find_reference(target_ref.as_local_full_name_ref())? else {
        return Ok(None);
    };
    let target_head = target.peel_to_id()?.detach();
    let Some((remote, merge, _)) =
        but_workspace::init::upstream_to_track(&repo, &target_ref, target_head)?
    else {
        return Ok(None);
    };
    let name = target_ref.as_local_full_name_ref().shorten();
    let upstream = format!("{remote}/{}", merge.shorten());
    Ok(Some(format!(
        "Hint: {name} tracks no remote branch, so `but pull` doesn't fetch {upstream}; run `but config target {name}` to make it track {upstream}"
    )))
}

/// Read the target branch, after fetching from the remotes if it has an upstream. Without one,
/// nothing is fetched, so an unreachable remote can't stop the pull. An upstream that the remote
/// doesn't have is an error, as in a clone of an empty repository.
fn fetch_base_branch(
    ctx: &Context,
    has_upstream: bool,
    action: &str,
) -> CliResult<gitbutler_branch_actions::BaseBranch> {
    if !has_upstream {
        let guard = ctx.shared_worktree_access();
        let base =
            gitbutler_branch_actions::base::get_base_branch_data(ctx, guard.read_permission())?;
        return Ok(base);
    }
    let base = but_api::legacy::virtual_branches::fetch_from_remotes(ctx, Some(action.to_owned()))?;
    if let Some(target) = UnpublishedTarget::find(&*ctx.repo.get()?, &ctx.project_meta()?)? {
        let branch = target.branch.shorten();
        let hint = if target.remote_tips.is_empty() {
            "Run `but push` to publish your commits".into()
        } else {
            format!(
                "Run `but config target <remote>/<branch>` to choose a branch that the remote has, \
                 or `but push {branch}` to publish '{branch}'"
            )
        };
        return Err(bad_input(format!(
            "There is nothing to pull, as '{}' doesn't exist.",
            target.upstream.shorten()
        ))
        .hint(hint)
        .into());
    }
    Ok(base)
}

/// The commits on the target that the workspace doesn't have yet, newest first.
///
/// Usually these are the commits on the target's upstream. When the target has no upstream, for
/// example in a repository without a remote, the target is the local branch itself, and these are
/// the commits it gained that the workspace's branches don't have, for example by a `git merge`.
/// Both are counted by [`gitbutler_branch_actions::base::incoming_commit_ids`].
fn incoming_commits(
    ctx: &Context,
    base_branch: &gitbutler_branch_actions::BaseBranch,
) -> anyhow::Result<Vec<UpstreamCommit>> {
    if base_branch.remote_name.is_some() {
        return Ok(base_branch
            .upstream_commits
            .iter()
            .map(|commit| UpstreamCommit {
                id: commit.id.clone(),
                description: commit.description.to_string(),
                author_name: commit.author.name.clone(),
            })
            .collect());
    }
    let Some(tip) = base_branch.current_sha else {
        return Ok(Vec::new());
    };
    let guard = ctx.shared_worktree_access();
    let (repo, ws, _db) = ctx.workspace_and_db_with_perm(guard.read_permission())?;
    let commit_ids =
        gitbutler_branch_actions::base::incoming_commit_ids(&ws, &repo, tip, base_branch.base_sha)?;
    commit_ids
        .into_iter()
        .map(|id| {
            let commit = repo.find_commit(id)?;
            Ok(UpstreamCommit {
                id: id.to_string(),
                description: commit.message_raw()?.to_str_lossy().into_owned(),
                author_name: commit.author()?.name.to_str_lossy().into_owned(),
            })
        })
        .collect()
}

async fn handle_check(
    ctx: &Context,
    out: &mut OutputChannel,
    update: &[PullUpdate],
) -> CliResult<()> {
    let t = theme::get();
    let mut progress = out.progress_channel();

    let has_upstream = target_has_upstream(ctx)?;
    if has_upstream {
        writeln!(progress, "Fetching from upstream remotes...")?;
    }

    let base_branch = fetch_base_branch(ctx, has_upstream, "pull")?;
    let incoming = incoming_commits(ctx, &base_branch)?;

    let current_head_info = but_api::legacy::workspace::head_info(ctx)?;
    let behind = is_behind(ctx, &current_head_info, update, &base_branch)?;
    let should_check_integration =
        behind || upstream::has_cleanup_candidate(&current_head_info, update);
    let (has_worktree_conflicts, statuses) = if should_check_integration {
        let preview = upstream::dry_run_integration(ctx, update)?;
        (
            !preview.outcome.worktree_conflicts.is_empty(),
            preview.statuses,
        )
    } else {
        (false, Vec::new())
    };
    let up_to_date = !behind && !statuses_need_update(&statuses);
    if !up_to_date {
        writeln!(progress, "Checking integration statuses...")?;
    }

    writeln!(
        progress,
        "{}",
        t.important.paint("Checking base branch status...")
    )?;
    let current_sha = base_branch.current_sha.map(|sha| sha.to_string());
    if out.is_json() && current_sha.is_none() {
        return Err(anyhow::anyhow!("The configured target upstream ref is unavailable").into());
    }
    // The shortened ids and the hint only appear in human output.
    let (incoming_short_ids, untracked_hint) = if out.is_json() {
        (Vec::new(), None)
    } else {
        let repo = ctx.repo.get()?.clone().for_commit_shortening();
        let short_ids = incoming
            .iter()
            .take(3)
            .map(|commit| shorten_hex_object_id(&repo, &commit.id))
            .collect();
        (short_ids, untracked_target_hint(ctx, has_upstream)?)
    };
    out.print_cli_output(CheckOutcome {
        base_branch_name: base_branch.branch_name,
        remote_name: base_branch.remote_name,
        base_sha: base_branch.base_sha.to_string(),
        current_sha: current_sha.unwrap_or_default(),
        incoming,
        incoming_short_ids,
        untracked_hint,
        up_to_date,
        has_worktree_conflicts,
        statuses,
    })
}

#[must_use]
pub(crate) struct CheckOutcome {
    base_branch_name: String,
    remote_name: Option<String>,
    base_sha: String,
    current_sha: String,
    incoming: Vec<UpstreamCommit>,
    /// The shortened IDs of the first incoming commits, for display.
    incoming_short_ids: Vec<String>,
    untracked_hint: Option<String>,
    up_to_date: bool,
    has_worktree_conflicts: bool,
    statuses: Vec<PullBranchStatusInfo>,
}

impl CliOutputHuman for CheckOutcome {
    fn on_human(
        self,
        out: &mut dyn WriteWithUtils,
        _agent: bool,
        t: &'static Theme,
    ) -> anyhow::Result<()> {
        let Self {
            base_branch_name,
            remote_name,
            base_sha: _,
            current_sha: _,
            incoming,
            incoming_short_ids,
            untracked_hint,
            up_to_date,
            has_worktree_conflicts,
            statuses,
        } = self;
        writeln!(
            out,
            "\n{}\t{}",
            t.hint.paint("Base branch:"),
            t.remote_branch.paint(&base_branch_name)
        )?;
        let upstream_label = format!("{} new commits on {}", incoming.len(), base_branch_name);
        writeln!(
            out,
            "{}\t{}",
            // Without an upstream, the new commits are on the target branch itself.
            t.hint.paint(if remote_name.is_some() {
                "Upstream:"
            } else {
                "Incoming:"
            }),
            if incoming.is_empty() {
                t.success.paint(&upstream_label)
            } else {
                t.attention.paint(&upstream_label)
            }
        )?;

        if !incoming.is_empty() {
            writeln!(out)?;
            let commits = incoming.iter().zip(&incoming_short_ids);
            for (commit, commit_short) in commits {
                let msg: String = commit
                    .description
                    .replace('\n', " ")
                    .chars()
                    .take(72)
                    .collect();
                writeln!(
                    out,
                    "  {} {}",
                    t.commit_id.paint(commit_short),
                    t.hint.paint(&msg)
                )?;
            }
            let hidden_commits = incoming.len().saturating_sub(3);
            if hidden_commits > 0 {
                writeln!(
                    out,
                    "  {}",
                    t.hint.paint(format!("... ({hidden_commits} more)"))
                )?;
            }
        }
        if let Some(hint) = untracked_hint {
            writeln!(out, "{}", t.hint.paint(hint))?;
        }

        if up_to_date {
            writeln!(out, "\n{}", t.success.paint("Up to date"))?;
        } else {
            if has_worktree_conflicts {
                writeln!(
                    out,
                    "\n{}",
                    t.attention
                        .paint("Warning: uncommitted changes may conflict with updates.")
                )?;
            }
            if !statuses.is_empty() {
                writeln!(out, "\n{}", t.important.paint("Branch Status"))?;
                for branch_status in statuses {
                    let status_text = match branch_status.status {
                        PullBranchStatus::Clear | PullBranchStatus::Empty => {
                            t.success.paint("[ok]")
                        }
                        PullBranchStatus::Integrated => t.info.paint("[integrated]"),
                        PullBranchStatus::Conflicted => t.attention.paint("[conflict - rebasable]"),
                    };
                    writeln!(out, "  {} {}", status_text, branch_status.name)?;
                }
            }
            writeln!(
                out,
                "\n{}",
                t.hint.paint("Run `but pull` to update your branches")
            )?;
        }
        Ok(())
    }
}

impl CliOutput for CheckOutcome {
    type Json = PullCheckOutput;

    fn on_json(self) -> PullCheckOutput {
        PullCheckOutput {
            base_branch: BaseBranchInfo {
                name: self.base_branch_name,
                remote_name: self.remote_name,
                base_sha: self.base_sha,
                current_sha: self.current_sha,
            },
            upstream_commits: UpstreamInfo {
                count: self.incoming.len(),
                commits: self.incoming,
            },
            branch_statuses: check_branch_statuses(&self.statuses),
            up_to_date: self.up_to_date,
            has_worktree_conflicts: self.has_worktree_conflicts,
        }
    }
}

async fn handle_pull(
    ctx: &mut Context,
    out: &mut OutputChannel,
    update: &[PullUpdate],
) -> CliResult<Option<WorkspaceState>> {
    let t = theme::get();
    let mut pull_result = PullResult {
        status: String::new(),
        upstream_url: None,
        upstream_commits_found: 0,
        recent_commits: vec![],
        branches_to_update: vec![],
        integrated_branches: vec![],
        conflicts: vec![],
        summary: PullSummary {
            branches_updated: 0,
            branches_conflicted: 0,
            branches_integrated: 0,
            branches_unchanged: 0,
        },
        undo_command: None,
    };

    let mut progress = out.progress_channel();

    let has_upstream = target_has_upstream(ctx)?;
    if has_upstream {
        writeln!(
            progress,
            "{}",
            t.progress.paint("Fetching newest data from remotes...")
        )?;
    }

    let base_branch = fetch_base_branch(ctx, has_upstream, "pull")?;
    let incoming = incoming_commits(ctx, &base_branch)?;
    // Without an upstream, the new commits are on the target branch itself.
    let local_target = base_branch.remote_name.is_none();

    let upstream_url = base_branch.remote_url.as_ref().map(|remote_url| {
        format!(
            "{}/{}",
            remote_url.trim_end_matches(".git"),
            base_branch.branch_name
        )
    });
    pull_result.upstream_url = upstream_url.clone();
    pull_result.upstream_commits_found = incoming.len();

    let commits_to_show = 5.min(incoming.len());
    for commit in incoming.iter().take(commits_to_show) {
        pull_result.recent_commits.push(CommitInfo {
            id: commit.id.clone(),
            message: commit.description.clone(),
        });
    }

    if let Some(out) = out.for_human() {
        if let Some(upstream_url) = &upstream_url {
            writeln!(progress, "   Checking: {}", t.link.paint(upstream_url))?;
        }

        if !incoming.is_empty() {
            writeln!(
                out,
                "\n{} {} {} commits on {}",
                t.important.paint("Found"),
                t.attention.paint(incoming.len().to_string()),
                if local_target { "new" } else { "upstream" },
                t.remote_branch.paint(&base_branch.branch_name)
            )?;

            let repo = ctx.repo.get()?.clone().for_commit_shortening();
            for commit_info in &pull_result.recent_commits {
                let msg = commit_info
                    .message
                    .lines()
                    .next()
                    .unwrap_or("")
                    .chars()
                    .take(65)
                    .collect::<String>();
                let commit_short = shorten_hex_object_id(&repo, &commit_info.id);
                writeln!(out, "   {} {}", t.hint.paint(&commit_short), msg)?;
            }

            let hidden = incoming.len().saturating_sub(commits_to_show);
            if hidden > 0 {
                writeln!(out, "   ... and {} more", t.hint.paint(hidden.to_string()))?;
            }
        } else {
            writeln!(
                out,
                "\n{}",
                t.success.paint(if local_target {
                    "No new commits found"
                } else {
                    "No new upstream commits found"
                })
            )?;
        }
        if has_upstream
            && let Some(tip) = base_branch.current_sha
            && !ctx.repo.get()?.is_ancestor(base_branch.base_sha, tip)?
        {
            writeln!(
                out,
                "{} doesn't have all commits you were based on, as after a force push",
                t.remote_branch.paint(&base_branch.branch_name)
            )?;
        }
        if let Some(hint) = untracked_target_hint(ctx, has_upstream)? {
            writeln!(out, "{}", t.hint.paint(hint))?;
        }

        if !incoming.is_empty() {
            writeln!(progress, "   Checking integration statuses...")?;
        }
    }

    let current_head_info = but_api::legacy::workspace::head_info(ctx)?;
    let behind = is_behind(ctx, &current_head_info, update, &base_branch)?;
    if !behind && !upstream::has_cleanup_candidate(&current_head_info, update) {
        pull_result.status = "up_to_date".to_string();
        out.print_cli_output(PullOutcome {
            result: pull_result,
            report: PullReport::UpToDate,
        })?;
        return Ok(None);
    }

    // Dry-run integration and derive statuses from the preview, like the desktop app.
    let upstream::IntegrationPreview {
        current: current_head_info,
        outcome: _preview,
        statuses,
    } = upstream::dry_run_integration(ctx, update)?;

    if !behind && !statuses_need_update(&statuses) {
        pull_result.status = "up_to_date".to_string();
        out.print_cli_output(PullOutcome {
            result: pull_result,
            report: PullReport::UpToDate,
        })?;
        return Ok(None);
    }

    let statuses_to_apply = {
        pull_result.status = "updating".to_string();

        let mut branches_to_update = 0;
        let mut integrated_branches = vec![];
        for branch_status in &statuses {
            branches_to_update += 1;

            let branch_info = BranchUpdateInfo {
                name: branch_status.name.clone(),
                status: branch_status.status.as_str().to_string(),
                commit_count: 0, // TODO: Get actual commit count
                conflicts: vec![],
            };

            match branch_status.status {
                PullBranchStatus::Integrated => {
                    integrated_branches.push(branch_status.name.clone());
                    pull_result.summary.branches_integrated += 1;
                }
                PullBranchStatus::Conflicted => {
                    pull_result.summary.branches_conflicted += 1;
                }
                PullBranchStatus::Clear | PullBranchStatus::Empty => {
                    pull_result.summary.branches_updated += 1;
                }
            }

            pull_result.branches_to_update.push(branch_info);
        }

        if let Some(out) = out.for_human()
            && branches_to_update > 0
        {
            writeln!(
                out,
                "\n{} {} active branches...",
                t.progress.paint("Updating"),
                t.attention.paint(branches_to_update.to_string())
            )?;
        }

        pull_result.integrated_branches = integrated_branches;

        Some(statuses)
    };

    if let Some(statuses) = statuses_to_apply {
        let integration_result = {
            let mut ctx = ctx.to_sync().into_thread_local();
            let mut guard = ctx.exclusive_worktree_access();
            but_api::workspace::workspace_integrate_upstream_scoped_with_perm(
                &mut ctx,
                &current_head_info,
                upstream::scope(update),
                DryRun::No,
                guard.write_permission(),
            )
        };
        if integration_result.is_ok()
            && let Err(err) = but_api::workspace::workspace_prune_remotes(
                &mut ctx.to_sync().into_thread_local(),
                Some("pull".into()),
            )
        {
            tracing::warn!(
                ?err,
                "could not prune remote-tracking branches after pulling"
            );
        }

        match integration_result {
            Ok(outcome) => {
                let target_branch = ctx.project_meta()?.target_ref;
                let post_statuses = upstream::classify(
                    &current_head_info,
                    update,
                    &outcome.workspace_state,
                    target_branch
                        .as_ref()
                        .map(|name| name.as_local_full_name_ref()),
                );
                let mut successful_rebases: Vec<String> = Vec::new();
                let mut conflicted_rebases: Vec<String> = Vec::new();
                collect_materialized_rebase_results(
                    &statuses,
                    &post_statuses,
                    &mut successful_rebases,
                    &mut conflicted_rebases,
                );

                let has_conflicts = !conflicted_rebases.is_empty()
                    || post_statuses
                        .iter()
                        .any(|status| matches!(status.status, PullBranchStatus::Conflicted));

                pull_result.status = if has_conflicts {
                    "completed_with_conflicts".to_string()
                } else {
                    "completed".to_string()
                };

                pull_result.summary.branches_updated = successful_rebases.len();
                pull_result.summary.branches_conflicted = conflicted_rebases.len();
                pull_result.summary.branches_integrated = pull_result.integrated_branches.len();

                pull_result.undo_command = Some("but undo".to_string());

                // The integration ran on its own thread-local context, so this
                // context's cached repository and workspace still predate the
                // rebase. Reload before rendering, or the conflicted commits
                // fall back to sha refs that don't match what status shows.
                if has_conflicts {
                    let mut guard = ctx.exclusive_worktree_access();
                    if let Err(err) =
                        ctx.reload_repo_and_invalidate_workspace(guard.write_permission())
                    {
                        tracing::warn!(?err, "could not reload the workspace after integration");
                    }
                }

                // Look up the conflicted commits so the output can name them
                // directly instead of sending callers through `but status`.
                let conflicted_commits = if has_conflicts {
                    crate::command::legacy::resolve::find_conflicted_commits(ctx).unwrap_or_else(
                        |err| {
                            tracing::warn!(?err, "could not look up conflicted commits");
                            Default::default()
                        },
                    )
                } else {
                    Default::default()
                };
                let single_branch_mode = has_conflicts
                    && crate::utils::in_single_branch_mode(ctx).unwrap_or_else(|err| {
                        tracing::warn!(?err, "could not tell whether a branch is checked out");
                        false
                    });
                // Resolution mode can't check out a linked worktree's commit, so those
                // branches get the `conflicts` and `apply` route instead of the steps below.
                let worktree_conflicts: Vec<String> = conflicted_rebases
                    .iter()
                    .filter(|branch| {
                        conflicted_commits.get(*branch).is_some_and(|commits| {
                            commits.iter().any(|c| c.worktree_lane.is_some())
                        })
                    })
                    .cloned()
                    .collect();
                let workspace_conflicts = conflicted_rebases.is_empty()
                    || worktree_conflicts.len() < conflicted_rebases.len();

                for branch_name in &conflicted_rebases {
                    pull_result.conflicts.push(ConflictInfo {
                        branch: branch_name.clone(),
                        files: vec![], // TODO: Get actual conflicted files
                        upstream_commit: None,
                        commits: conflicted_commits
                            .get(branch_name)
                            .map(|commits| {
                                commits
                                    .iter()
                                    .map(|commit| ConflictedCommitInfo {
                                        id: commit.commit_short_id.clone(),
                                        message: commit.commit_message.clone(),
                                    })
                                    .collect()
                            })
                            .unwrap_or_default(),
                    });
                }

                out.print_cli_output(PullOutcome {
                    result: pull_result,
                    report: PullReport::Integrated(IntegrationReport {
                        has_conflicts,
                        local_target,
                        target_branch_name: base_branch.branch_name,
                        successful_rebases,
                        conflicted_rebases,
                        conflicted_commits,
                        worktree_conflicts,
                        workspace_conflicts,
                        single_branch_mode,
                    }),
                })?;
                return Ok(Some(outcome.workspace_state));
            }
            Err(e) => {
                pull_result.status = "error".to_string();
                out.print_cli_output(PullOutcome {
                    result: pull_result,
                    report: PullReport::Failed(e.to_string()),
                })?;
                return Err(e.into());
            }
        }
    }

    Ok(None)
}

#[must_use]
pub(crate) struct PullOutcome {
    result: PullResult,
    report: PullReport,
}

enum PullReport {
    UpToDate,
    Integrated(IntegrationReport),
    /// Updating the branches failed with this error.
    Failed(String),
}

struct IntegrationReport {
    has_conflicts: bool,
    /// Whether the target has no upstream, so new commits are on the target branch itself.
    local_target: bool,
    target_branch_name: String,
    successful_rebases: Vec<String>,
    conflicted_rebases: Vec<String>,
    conflicted_commits: std::collections::BTreeMap<String, Vec<ConflictedCommit>>,
    /// Conflicted branches in a linked worktree, which resolution mode can't check out.
    worktree_conflicts: Vec<String>,
    /// Whether some conflicted branch is in the workspace.
    workspace_conflicts: bool,
    single_branch_mode: bool,
}

impl CliOutputHuman for PullOutcome {
    fn on_human(
        self,
        out: &mut dyn WriteWithUtils,
        _agent: bool,
        t: &'static Theme,
    ) -> anyhow::Result<()> {
        let PullOutcome { result, report } = self;
        let report = match report {
            PullReport::UpToDate => {
                writeln!(out, "\n{}", t.success.paint("Everything is up to date"))?;
                return Ok(());
            }
            PullReport::Failed(error) => {
                writeln!(out, "\n{}", t.error.paint("Failed to update branches"))?;
                writeln!(out, "   {error}")?;
                return Ok(());
            }
            PullReport::Integrated(report) => report,
        };
        let IntegrationReport {
            has_conflicts,
            local_target,
            target_branch_name,
            successful_rebases,
            conflicted_rebases,
            conflicted_commits,
            worktree_conflicts,
            workspace_conflicts,
            single_branch_mode,
        } = report;
        let integrated_branches = result.integrated_branches;
        writeln!(out)?;

        if has_conflicts {
            writeln!(
                out,
                "{}",
                t.attention.paint("Rebase resulted in some conflicts")
            )?;
        } else {
            writeln!(out, "{}", t.success.paint("Rebase successful"))?;
        }

        if !integrated_branches.is_empty() {
            writeln!(out)?;
            for branch in &integrated_branches {
                if local_target {
                    writeln!(
                        out,
                        "{} {} has been merged into {} and removed",
                        t.important.paint("Branch"),
                        t.local_branch.paint(branch),
                        t.local_branch.paint(&target_branch_name)
                    )?;
                } else {
                    writeln!(
                        out,
                        "{} {} has been integrated upstream and removed locally",
                        t.important.paint("Branch"),
                        t.local_branch.paint(branch)
                    )?;
                }
            }
        }

        writeln!(out, "\n{}", t.important.paint("Summary"))?;
        writeln!(out, "────────")?;

        for branch in &successful_rebases {
            writeln!(
                out,
                "  {} - {}",
                t.local_branch.paint(branch),
                t.success.paint("rebased")
            )?;
        }

        for branch in &integrated_branches {
            writeln!(
                out,
                "  {} - {}",
                t.local_branch.paint(branch),
                t.info.paint("integrated")
            )?;
        }

        for branch in &conflicted_rebases {
            writeln!(
                out,
                "  {} - {}",
                t.local_branch.paint(branch),
                t.error.paint("conflicted")
            )?;
            for commit in conflicted_commits.get(branch).into_iter().flatten() {
                writeln!(
                    out,
                    "      {} {}",
                    t.change_id.paint(&commit.commit_short_id),
                    t.hint.paint(&commit.commit_message)
                )?;
            }
        }

        if has_conflicts {
            writeln!(out)?;
            writeln!(out, "{}", t.important.paint("To resolve conflicts:"))?;
            for branch in &worktree_conflicts {
                let arg = shell_words::quote(branch);
                writeln!(
                    out,
                    "  `{branch}` is in a worktree. Run `but resolve conflicts {arg}`, then `but resolve apply <path>:<N> --commit {arg}`"
                )?;
            }
            if workspace_conflicts {
                if single_branch_mode {
                    // `but resolve <commit>` refuses while a branch is checked
                    // out; these resolve without changing HEAD.
                    writeln!(
                        out,
                        "  1. Run {} to show the conflicts of the oldest conflicted commit",
                        t.command_suggestion.paint("`but resolve conflicts`")
                    )?;
                    writeln!(
                        out,
                        "  2. Resolve each conflict with {}, as that output describes",
                        t.command_suggestion.paint("`but resolve apply`")
                    )?;
                } else if let Some(next_commit) = conflicted_rebases
                    .iter()
                    .find_map(|branch| conflicted_commits.get(branch)?.first())
                {
                    writeln!(
                        out,
                        "  1. Start with: {}. Worktree files show no conflict markers until this checks the commit out",
                        t.command_suggestion
                            .paint(format!("`but resolve {}`", next_commit.commit_short_id))
                    )?;
                } else {
                    writeln!(
                        out,
                        "  1. Run {} to inspect the conflicted commits, then {}. Worktree files show no conflict markers until resolve checks the commit out",
                        t.command_suggestion.paint("`but status`"),
                        t.command_suggestion.paint("`but resolve <commit>`")
                    )?;
                }
                if !single_branch_mode {
                    writeln!(out, "  2. Edit files to resolve the conflicts")?;
                    writeln!(
                        out,
                        "  3. Run {} to finalize the resolution",
                        t.command_suggestion.paint("`but resolve finish`")
                    )?;
                }
            }
        }

        writeln!(out)?;
        writeln!(out, "{}", t.important.paint("To undo this operation:"))?;
        writeln!(out, "  Run `but undo`")?;
        Ok(())
    }
}

impl CliOutput for PullOutcome {
    type Json = PullResult;

    fn on_json(self) -> PullResult {
        self.result
    }
}

fn check_branch_statuses(statuses: &[PullBranchStatusInfo]) -> Vec<BranchStatusInfo> {
    statuses
        .iter()
        .map(|branch_status| {
            let (status, rebasable) = match branch_status.status {
                PullBranchStatus::Clear | PullBranchStatus::Empty => ("updatable", None),
                PullBranchStatus::Integrated => ("integrated", None),
                PullBranchStatus::Conflicted => ("conflicted", Some(true)),
            };
            BranchStatusInfo {
                name: branch_status.name.clone(),
                status: status.to_string(),
                rebasable,
            }
        })
        .collect()
}

fn collect_materialized_rebase_results(
    pre_integration_statuses: &[PullBranchStatusInfo],
    post_integration_statuses: &[PullBranchStatusInfo],
    successful_rebases: &mut Vec<String>,
    conflicted_rebases: &mut Vec<String>,
) {
    for branch_status in pre_integration_statuses {
        if matches!(branch_status.status, PullBranchStatus::Integrated) {
            continue;
        }

        match post_branch_status(post_integration_statuses, &branch_status.identity) {
            Some(PullBranchStatus::Conflicted) => {
                conflicted_rebases.push(branch_status.name.clone());
            }
            Some(
                PullBranchStatus::Clear | PullBranchStatus::Integrated | PullBranchStatus::Empty,
            )
            | None => {
                successful_rebases.push(branch_status.name.clone());
            }
        }
    }
}

fn post_branch_status(
    post_integration_statuses: &[PullBranchStatusInfo],
    identity: &Option<SegmentIdentity>,
) -> Option<PullBranchStatus> {
    post_integration_statuses
        .iter()
        .find(|branch_status| branch_status.identity == *identity)
        .map(|branch_status| branch_status.status)
}

fn statuses_need_update(statuses: &[PullBranchStatusInfo]) -> bool {
    statuses
        .iter()
        .any(|branch_status| branch_status.status.needs_update())
}

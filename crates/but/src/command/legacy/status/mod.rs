use std::collections::{BTreeMap, BTreeSet, HashMap};

use anyhow::Context as _;
use bstr::{BStr, BString, ByteSlice};
use but_api::diff::ComputeLineStats;
use but_core::{
    ChangeId, IgnoredWorktreeTreeChangeStatus, RepositoryExt,
    ref_metadata::StackId,
    sync::{RepoExclusive, RepoExclusiveGuard},
    ui,
};
use but_ctx::Context;
use but_forge::ForgeReview;
use but_graph::SegmentIndex;
use but_workspace::{
    ref_info::{Commit, LocalCommit, LocalCommitRelation, Segment},
    ui::PushStatus,
    worktrees::WorktreeBase,
};
use gitbutler_operating_modes::OperatingMode;
use gix::date::time::CustomFormat;
use ratatui::{style::Modifier, text::Span};
use serde::Serialize;

use crate::{
    CLI_DATE, ChangeSourceId, CliId, CliResult, IdMap,
    args::{
        self, OutputFormat,
        atoms::{CliIdArg, Purpose, ResolvedCliIdArg},
    },
    command::legacy::{
        forge::review,
        status::{
            output::{
                BranchLineContent, CommitLineContent, FileLineContent, StatusOutput,
                StatusOutputLine, UncommittedLineContent,
            },
            uncommitted_file::UncommittedFileWithId,
        },
        upstream::{self, BranchStatus as UpstreamBranchStatus},
        workspace_target,
    },
    id::{
        ChangeIdWithShortId, CommittedFileId, LaneId, LaneWithId, SegmentWithId, ShortId,
        TreeChangeWithId,
    },
    theme::Theme,
    tui::text::truncate_text,
    utils::{
        CliOutput, CliOutputHuman, InputOutputChannel, OutputChannel, WriteWithUtils,
        shorten_hex_object_id, shorten_object_id, status_letter, status_letter_ui,
        time::format_relative_time_verbose,
    },
};

pub mod json;
pub(crate) mod uncommitted_file;

mod output;
mod render_oneshot;
mod tui;

pub use tui::{Selectable, fuzzy_picker};

/// The workspace status that `but status --json` prints, for in-process callers.
///
/// Acquires exclusive repository access, so callers must not hold a repository guard.
/// Fails while the repository is in edit mode (conflict resolution).
pub fn workspace_status(
    ctx: &mut Context,
    flags: StatusFlags,
) -> anyhow::Result<json::WorkspaceStatus> {
    let mut guard = ctx.exclusive_worktree_access();
    let mode = but_api::legacy::modes::operating_mode_with_perm(ctx, guard.read_permission())?
        .operating_mode;
    if matches!(mode, OperatingMode::Edit(_)) {
        anyhow::bail!("workspace status is unavailable during conflict resolution");
    }
    let status_ctx = build_status_context(
        ctx,
        guard.write_permission(),
        &mut OutputChannel::new(OutputFormat::Json),
        OutputFormat::Json,
        flags,
        StatusRenderMode::Oneshot(None),
    )?;
    json::build_workspace_status_json(&status_ctx, &*ctx.repo.get()?)
}

const DATE_ONLY: CustomFormat = CustomFormat::new("%Y-%m-%d");

#[derive(Debug, Copy, Clone)]
pub struct StatusFlags {
    pub show_files: FilesStatusFlag,
    pub verbose: bool,
    pub refresh_prs: bool,
    pub show_upstream: bool,
    pub hint: bool,
}

impl StatusFlags {
    pub fn all_false() -> Self {
        Self {
            show_files: FilesStatusFlag::None,
            verbose: false,
            refresh_prs: false,
            show_upstream: false,
            hint: false,
        }
    }

    pub fn for_tui() -> Self {
        Self {
            show_files: FilesStatusFlag::None,
            verbose: false,
            refresh_prs: false,
            show_upstream: false,
            hint: false,
        }
    }
}

#[derive(Debug, Copy, Clone)]
pub enum FilesStatusFlag {
    /// Don't show files for any commits.
    None,
    /// Show files changed for all commits.
    All,
    /// Only show files for this specific commit.
    Commit(gix::ObjectId),
}

impl FilesStatusFlag {
    pub fn show_files_for(self, commit: gix::ObjectId) -> bool {
        match self {
            FilesStatusFlag::None => false,
            FilesStatusFlag::All => true,
            FilesStatusFlag::Commit(object_id) => commit == object_id,
        }
    }

    pub fn is_none(self) -> bool {
        matches!(self, Self::None)
    }
}

#[derive(Debug, Clone)]
pub enum StatusRenderMode {
    Oneshot(Option<crate::utils::change_source::InvokedFrom>),
    Tui(TuiLaunchOptions),
}

#[derive(Debug, Default, Clone)]
pub struct TuiLaunchOptions {
    /// The checkout to mark as HEAD, retained across TUI refreshes.
    pub invoked_from: Option<crate::utils::change_source::InvokedFrom>,
    pub remember_selection: bool,
    pub target: Option<CliIdArg>,
    pub debug: bool,
    pub quit_after: Option<u64>,
    pub headless: bool,
    pub skip_status_after: bool,
    pub show_diff: bool,
    /// Branches, by name, whose commits are hidden behind a summary on the branch line.
    pub collapsed_branches: BTreeSet<String>,
}

impl TuiLaunchOptions {
    pub fn resolve(args: args::tui::Platform) -> Self {
        let args::tui::Platform {
            remember_selection,
            target,
            dev_flags,
            diff,
        } = args;

        let mut args = Self {
            invoked_from: None,
            remember_selection,
            target,
            show_diff: diff,
            debug: false,
            quit_after: None,
            headless: false,
            skip_status_after: false,
            collapsed_branches: BTreeSet::new(),
        };

        args.resolve_dev_flags(dev_flags);

        args
    }

    #[cfg(any(feature = "nightly", feature = "tui-profiling"))]
    fn resolve_dev_flags(&mut self, flags: args::tui::DevFlags) {
        self.quit_after = flags.quit_after;
        #[cfg(feature = "tui-profiling")]
        {
            self.debug = flags.debug;
            self.headless = flags.headless;
            self.skip_status_after = flags.skip_status_after;
        }
    }

    #[cfg(not(any(feature = "nightly", feature = "tui-profiling")))]
    fn resolve_dev_flags(&mut self, _: args::tui::DevFlags) {}
}

#[derive(Debug, Default, Copy, Clone)]
pub enum TuiRunOptions {
    #[default]
    Normal,
    PickChanges,
}

/// Under normal circumstances this will be [`TuiOutcome::None`] but if the TUI is launched via
/// [`tui_with_options`] it might be something else.
///
/// Will also be [`TuiOutcome::None`] if the user quits by pressing `q`.
#[derive(Debug)]
#[must_use]
pub enum TuiOutcome {
    None,
    Selection(Vec<Selectable>),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum CommitClassification {
    Upstream,
    LocalOnly,
    Pushed,
    Modified,
    Integrated,
}

type StackDetail = (Option<LaneWithId>, Vec<UncommittedFileWithId>);
type StackEntry = (Option<StackId>, StackDetail);

#[derive(Serialize)]
struct CommonMergeBase {
    target_name: String,
    common_merge_base: String,
    message: String,
    commit_date: String,
    commit_id: gix::ObjectId,
    authored_at: i128,
    committed_at: i128,
    author_name: String,
    author_email: String,
}

#[derive(Serialize, Clone)]
struct UpstreamState {
    target_name: String,
    behind_count: usize,
    latest_commit: String,
    message: String,
    commit_date: String,
    last_fetched_ms: Option<u128>,
    commit_id: gix::ObjectId,
    authored_at: i128,
    committed_at: i128,
    author_name: String,
    author_email: String,
}

struct StatusContext {
    flags: StatusFlags,
    stack_details: Vec<StackEntry>,
    worktree_changes: Vec<ui::TreeChange>,
    /// The changed files of every checkout with CLI IDs, main worktree first.
    /// Only needed for the tree status letters, which hunks do not carry.
    changes_by_source: Vec<(ChangeSourceId, Vec<ui::TreeChange>)>,
    /// The active linked worktrees with the commits they own.
    worktrees: Vec<but_workspace::worktrees::WorktreeInfo>,
    /// How many commits of the target tip each worktree resting outside the workspace lacks,
    /// by worktree name.
    worktrees_behind_target: HashMap<BString, usize>,
    /// Symbolic HEAD of the checkout where status was invoked.
    head_ref: Option<gix::refs::FullName>,
    /// Uncommitted files with unresolved merge conflicts in the index; not committable until resolved.
    conflicted_paths: Vec<String>,
    common_merge_base_data: Option<CommonMergeBase>,
    /// Selected history cutoff, independent of the displayed common base.
    target_cutoff_id: Option<gix::ObjectId>,
    target_tip_id: Option<gix::ObjectId>,
    /// The workspace target ref, including local targets without legacy base-branch data.
    target_ref: Option<gix::refs::FullName>,
    upstream_state: Option<UpstreamState>,
    last_fetched_ms: Option<u128>,
    review_map: std::collections::HashMap<String, Vec<but_forge::ForgeReview>>,
    ci_map: BTreeMap<String, Vec<but_forge::CiCheck>>,
    branch_merge_statuses: BTreeMap<String, UpstreamBranchStatus>,
    has_branches: bool,
    is_agent_invocation: bool,
    render_mode: StatusRenderMode,
    is_paged: bool,
    should_truncate_for_terminal: bool,
    id_map: IdMap,
    push_statuses_by_segment_id: HashMap<SegmentIndex, but_workspace::ui::PushStatus>,
    local_commits_by_id: HashMap<gix::ObjectId, LocalCommit>,
    remote_commits_by_id: HashMap<gix::ObjectId, Commit>,
    base_branch: Option<gitbutler_branch_actions::BaseBranch>,
}

impl StatusContext {
    /// The changed files of `source`, which carry the tree status letters that
    /// hunks do not. Empty for a checkout this status was not built from.
    fn changes_in_source(&self, source: &ChangeSourceId) -> &[ui::TreeChange] {
        self.changes_by_source
            .iter()
            .find(|(candidate, _)| candidate == source)
            .map(|(_, changes)| changes.as_slice())
            .unwrap_or_default()
    }
}

fn show_edit_mode_status(ctx: &mut Context, out: &mut OutputChannel) -> CliResult<()> {
    crate::command::legacy::resolve::show_resolve_status(ctx, out)
}

pub(crate) fn worktree(
    ctx: &mut Context,
    out: &mut OutputChannel,
    flags: StatusFlags,
    render_mode: StatusRenderMode,
) -> CliResult<()> {
    // Check if we're in edit mode first, before doing any expensive operations
    let mode = but_api::legacy::modes::operating_mode(ctx)?.operating_mode;
    if let gitbutler_operating_modes::OperatingMode::Edit(_metadata) = mode {
        return show_edit_mode_status(ctx, out);
    }

    if out.is_json() {
        return out.print_cli_output(StatusOutcome::Json(Box::new(workspace_status(ctx, flags)?)));
    }

    let mut status_ctx = {
        let mut guard = ctx.exclusive_worktree_access();
        let format = out.format();
        build_status_context(
            ctx,
            guard.write_permission(),
            out,
            format,
            flags,
            render_mode.clone(),
        )?
    };

    match render_mode {
        StatusRenderMode::Oneshot(_) => {
            let mut lines = Vec::new();
            let mut output = StatusOutput { lines: &mut lines };
            build_status_output(ctx, &status_ctx, &mut output)?;
            out.print_cli_output(StatusOutcome::Human(lines))?;
        }
        StatusRenderMode::Tui(launch_options) => {
            let initial_target =
                resolve_tui_target(&*ctx.repo.get()?, &status_ctx.id_map, &launch_options)?;
            status_ctx.flags =
                status_flags_for_tui_target(status_ctx.flags, initial_target.as_ref());

            let mut inout = out
                .prepare_for_terminal_input()
                .context("input required, run this in a terminal")?;

            let run_options = TuiRunOptions::Normal;

            let mut lines = Vec::new();
            let mut output = StatusOutput { lines: &mut lines };
            build_status_output(ctx, &status_ctx, &mut output)?;
            let (final_lines, _outcome) = tui::render_tui(
                ctx,
                &mut inout,
                status_ctx.flags,
                lines,
                launch_options.clone(),
                initial_target,
                run_options,
            )?;

            drop(inout);

            if !launch_options.skip_status_after {
                out.print_cli_output(StatusOutcome::Human(final_lines))?;
            }
        }
    }

    Ok(())
}

/// The workspace status in the form of the output format, as human and JSON status are built
/// separately.
#[must_use]
pub(crate) enum StatusOutcome {
    Human(Vec<StatusOutputLine>),
    Json(Box<json::WorkspaceStatus>),
}

impl CliOutputHuman for StatusOutcome {
    fn on_human(
        self,
        out: &mut dyn WriteWithUtils,
        _agent: bool,
        _theme: &'static Theme,
    ) -> anyhow::Result<()> {
        match self {
            StatusOutcome::Human(lines) => {
                for line in lines {
                    render_oneshot::render_oneshot(line, out)?;
                }
            }
            StatusOutcome::Json(_) => {
                unreachable!("JSON status is only built for JSON output")
            }
        }
        Ok(())
    }
}

impl CliOutput for StatusOutcome {
    type Json = json::WorkspaceStatus;

    fn on_json(self) -> json::WorkspaceStatus {
        match self {
            StatusOutcome::Json(status) => *status,
            StatusOutcome::Human(_) => unreachable!("human status is only built for human output"),
        }
    }
}

pub(crate) fn tui_with_options(
    ctx: &mut Context,
    mut guard: RepoExclusiveGuard,
    out: &mut InputOutputChannel<'_>,
    run_options: TuiRunOptions,
    invoked_from: &crate::utils::change_source::InvokedFrom,
) -> CliResult<(RepoExclusiveGuard, TuiOutcome)> {
    let flags = StatusFlags::for_tui();
    let launch_options = TuiLaunchOptions {
        invoked_from: Some(invoked_from.clone()),
        ..Default::default()
    };
    let render_mode = StatusRenderMode::Tui(launch_options.clone());

    let status_ctx = build_status_context(
        ctx,
        guard.write_permission(),
        out,
        OutputFormat::Human { agent: false },
        flags,
        render_mode,
    )?;

    // Drop the guard while the tui runs, since it might require its own guard momentarily to
    // perform certain operations such as reloading
    //
    // We don't want to hold a lock for the entire duration the tui runs since that'll block
    // running other `but` commands.
    drop(guard);

    let mut lines = Vec::new();
    let mut output = StatusOutput { lines: &mut lines };
    build_status_output(ctx, &status_ctx, &mut output)?;
    let (_final_lines, outcome) =
        tui::render_tui(ctx, out, flags, lines, launch_options, None, run_options)?;

    let guard = ctx.exclusive_worktree_access();

    Ok((guard, outcome))
}

pub(crate) fn resolve_tui_target(
    repo: &gix::Repository,
    id_map: &IdMap,
    launch_options: &TuiLaunchOptions,
) -> CliResult<Option<ResolvedCliIdArg>> {
    let Some(target) = &launch_options.target else {
        return Ok(None);
    };

    target
        .resolve_in_workspace(repo, id_map, Purpose::Target, None)
        .map(Some)
}

pub(crate) fn status_flags_for_tui_target(
    mut flags: StatusFlags,
    target: Option<&ResolvedCliIdArg>,
) -> StatusFlags {
    if let Some(ResolvedCliIdArg::CommittedFile(committed_file)) = target {
        flags.show_files = FilesStatusFlag::Commit(committed_file.commit_id);
    }
    flags
}

fn build_status_context(
    ctx: &mut Context,
    perm: &mut RepoExclusive,
    out: &mut dyn WriteWithUtils,
    format: OutputFormat,
    flags: StatusFlags,
    render_mode: StatusRenderMode,
) -> anyhow::Result<StatusContext> {
    use crate::utils::change_source::InvokedFrom;

    let invoked_from = match &render_mode {
        StatusRenderMode::Oneshot(invoked_from) => invoked_from.clone(),
        StatusRenderMode::Tui(options) => options.invoked_from.clone(),
    };
    let head_ref = {
        let repo = ctx.repo.get()?;
        match invoked_from
            .as_ref()
            .and_then(|from| from.linked_worktree.as_ref())
        {
            Some(name) => {
                but_workspace::worktrees::open_worktree_repo(&repo, name.as_ref())?.head_name()?
            }
            None => repo.head_name()?,
        }
    };
    let (
        push_statuses_by_segment_id,
        local_commits_by_id,
        remote_commits_by_id,
        stacks,
        resolved_target,
        lower_bound,
        commit_id_to_change_id,
        worktrees,
        worktree_stacks,
    ) = {
        let (repo, ws, _db) = ctx.workspace_and_db_with_perm(perm.read_permission())?;
        let head_info = but_workspace::graph_to_ref_info(
            &ws,
            &repo,
            but_workspace::ref_info::Options {
                project_meta: ws.graph.project_meta.clone(),
                expensive_commit_info: true,
                ..Default::default()
            },
        )?;
        let (stacks, worktree_stacks) =
            crate::id::without_padding_commits(&repo, ws.stacks.clone(), ws.worktrees.clone());
        let mut push_statuses_by_segment_id = HashMap::<SegmentIndex, PushStatus>::new();
        let mut local_commits_by_id = HashMap::<gix::ObjectId, LocalCommit>::new();
        let mut remote_commits_by_id = HashMap::<gix::ObjectId, Commit>::new();
        let mut commit_id_to_change_id =
            gix::hashtable::HashMap::<gix::ObjectId, ChangeId>::default();
        // Commits owned by a linked worktree print like workspace commits, so they need the
        // same content and change-ID lookups - or the same change ID could print with a
        // different disambiguation length here than everywhere else.
        let mut worktrees = head_info.worktrees.clone();
        for worktree in &mut worktrees {
            // The target has its base too, so it stands on the target, not in the lane holding it.
            if head_info.publishes_onto(worktree.lane()).is_none() {
                worktree.base = (worktree.base).map(|base| WorktreeBase::Outside(base.commit_id()));
            }
        }
        for worktree in &worktrees {
            for local_commit in worktree.commits() {
                commit_id_to_change_id
                    .insert(local_commit.id, local_commit.change_id().into_owned());
                local_commits_by_id.insert(local_commit.id, local_commit.clone());
            }
            for segment in &worktree.segments {
                push_statuses_by_segment_id.insert(segment.id, segment.push_status);
            }
        }
        for stack in head_info.stacks {
            for segment in stack.segments {
                let Segment {
                    commits,
                    commits_on_remote,
                    push_status,
                    ..
                } = segment;
                for local_commit in commits {
                    commit_id_to_change_id
                        .insert(local_commit.id, local_commit.change_id().into_owned());
                    local_commits_by_id.insert(local_commit.id, local_commit);
                }
                for remote_commit in commits_on_remote {
                    remote_commits_by_id.insert(remote_commit.id, remote_commit);
                }
                push_statuses_by_segment_id.insert(segment.id, push_status);
            }
        }

        let resolved_target = if repo.head()?.is_unborn() {
            None
        } else {
            Some(workspace_target::ResolvedTarget::from_workspace(
                &ws, &repo,
            )?)
        };
        (
            push_statuses_by_segment_id,
            local_commits_by_id,
            remote_commits_by_id,
            stacks,
            resolved_target,
            ws.lower_bound,
            commit_id_to_change_id,
            worktrees,
            worktree_stacks,
        )
    };

    let cache_config = if flags.refresh_prs {
        but_forge::CacheConfig::NoCache
    } else {
        but_forge::CacheConfig::CacheOnly
    };
    let review_map = review::get_review_map(ctx, Some(cache_config.clone()))?;

    let worktree_changes = but_api::diff::changes_in_worktree_with_perm(
        ctx,
        but_api::commit::json::ChangesSource::Head,
        false,
        perm.read_permission(),
    )?;

    let mut conflicted_paths: Vec<String> = worktree_changes
        .worktree_changes
        .ignored_changes
        .iter()
        .filter(|change| matches!(change.status, IgnoredWorktreeTreeChangeStatus::Conflict))
        .map(|change| change.path.to_string())
        .collect();
    conflicted_paths.sort();

    // Worktree state needs the database, so it is read before the repo handle below.
    let worktree_names = crate::utils::change_source::active_worktree_sources(ctx)?;
    let sources = {
        let repo = ctx.repo.get()?;
        crate::utils::change_source::changes_by_source(
            &repo,
            ctx.settings.context_lines,
            worktree_names,
            worktree_changes.worktree_changes.changes.clone(),
        )?
    };
    // Kept for the tree status letters; the changes move into the ID map.
    let changes_by_source = sources
        .iter()
        .map(|source| {
            (
                source.source.clone(),
                source
                    .changes
                    .iter()
                    .map(|change| change.clone().into())
                    .collect(),
            )
        })
        .collect();
    let id_map = IdMap::new(
        stacks,
        sources,
        commit_id_to_change_id,
        worktree_stacks,
        ctx.settings.context_lines,
        invoked_from.as_ref().map(InvokedFrom::checkout),
    )?;
    if let StatusRenderMode::Tui(_) = render_mode {
        // A file or hunk picked in the TUI is what was on screen, not what the file has by then.
        id_map.diff_uncommitted_files();
    }

    let stacks = id_map.stacks();
    let has_branches = resolved_target.is_some() && !stacks.is_empty();

    let mut stack_details: Vec<StackEntry> = Vec::new();

    stack_details.push((
        None,
        (
            None,
            UncommittedFileWithId::in_source(&id_map, &ChangeSourceId::Head),
        ),
    ));

    // The unborn branch is shown in the footer, not as an empty stack.
    if resolved_target.is_some() {
        for stack in stacks {
            stack_details.push((stack.lane.stack_id(), (Some(stack.clone()), Vec::new())));
        }
    }

    let ci_map = ci_map(
        ctx,
        &cache_config,
        id_map.stacks().iter().chain(id_map.worktree_lanes()),
        &push_statuses_by_segment_id,
        &review_map,
    )?;

    // Calculate common_merge_base data and upstream state in a scope
    // to ensure repo reference is dropped before any async operations
    let (common_merge_base_data, upstream_state, last_fetched_ms, base_branch) =
        if let Some(resolved_target) = &resolved_target {
            let base_branch = {
                but_api::legacy::virtual_branches::get_base_branch_data(ctx, perm)
                    .ok()
                    .flatten()
            };
            let status_target = resolved_target.for_status(base_branch.as_ref(), lower_bound);
            let repo = ctx.repo.get()?;
            let target_commit_id = status_target.commit_id;
            let base_commit = repo.find_commit(target_commit_id)?;
            let base_commit_decoded = base_commit.decode()?;
            let full_message = base_commit_decoded.message.to_string();
            let formatted_date = base_commit_decoded
                .committer()?
                .time()?
                .format_or_unix(DATE_ONLY);
            let author = base_commit_decoded.author()?;
            let common_merge_base_data = CommonMergeBase {
                target_name: status_target.display_name,
                common_merge_base: shorten_object_id(&repo, target_commit_id),
                message: full_message,
                commit_date: formatted_date,
                commit_id: target_commit_id,
                authored_at: base_commit_decoded.author()?.time()?.seconds as i128 * 1000,
                committed_at: base_commit_decoded.committer()?.time()?.seconds as i128 * 1000,
                author_name: author.name.to_string(),
                author_email: author.email.to_string(),
            };

            let (upstream_state, last_fetched_ms) = base_branch
                .as_ref()
                .map(|base_branch| {
                    let last_fetched = base_branch.last_fetched_ms;
                    let state = if base_branch.behind > 0
                        && let Some(commit_id) = base_branch.current_sha
                    {
                        // The current SHA is the resolved upstream tip.
                        repo.find_commit(commit_id).ok().and_then(|commit_obj| {
                            let commit = commit_obj.decode().ok()?;
                            let message = out.truncate_if_unpaged(
                                &commit.message.to_string().replace('\n', " "),
                                30,
                            );

                            let formatted_date = commit
                                .committer()
                                .ok()?
                                .time()
                                .ok()?
                                .format_or_unix(DATE_ONLY);

                            let author = commit.author().ok()?;

                            Some(UpstreamState {
                                target_name: base_branch.branch_name.clone(),
                                behind_count: base_branch.behind,
                                latest_commit: shorten_object_id(&repo, commit_id),
                                message,
                                commit_date: formatted_date,
                                last_fetched_ms: last_fetched,
                                commit_id,
                                authored_at: author.time().ok()?.seconds as i128 * 1000,
                                committed_at: commit.committer().ok()?.time().ok()?.seconds as i128
                                    * 1000,
                                author_name: author.name.to_string(),
                                author_email: author.email.to_string(),
                            })
                        })
                    } else {
                        None
                    };
                    (state, last_fetched)
                })
                .unwrap_or((None, None));

            (
                Some(common_merge_base_data),
                upstream_state,
                last_fetched_ms,
                base_branch,
            )
        } else {
            (None, None, None, None)
        };

    let branch_merge_statuses: BTreeMap<String, UpstreamBranchStatus> = if flags.show_upstream
        && base_branch
            .as_ref()
            .is_some_and(|base_branch| base_branch.behind > 0)
    {
        compute_branch_merge_statuses(ctx, perm)?
    } else {
        BTreeMap::new()
    };
    let target_tip_id = base_branch
        .as_ref()
        .filter(|base_branch| base_branch.remote_name.is_some())
        .and_then(|base_branch| base_branch.current_sha);
    let worktrees_behind_target = worktrees_behind_target(
        &*ctx.repo.get()?,
        &worktrees,
        base_branch
            .as_ref()
            .and_then(|base_branch| base_branch.current_sha),
    )?;

    let is_paged = out.is_paged();
    let should_truncate_for_terminal = truncation_policy(format, &render_mode, is_paged);

    Ok(StatusContext {
        stack_details,
        head_ref,
        worktree_changes: worktree_changes.worktree_changes.changes,
        changes_by_source,
        worktrees,
        worktrees_behind_target,
        conflicted_paths,
        common_merge_base_data,
        target_cutoff_id: resolved_target.as_ref().map(|target| target.oid()),
        target_tip_id,
        target_ref: resolved_target
            .as_ref()
            .and_then(|target| target.ref_name().map(ToOwned::to_owned)),
        upstream_state,
        last_fetched_ms,
        review_map,
        ci_map,
        branch_merge_statuses,
        flags,
        has_branches,
        is_agent_invocation: format.is_agent() || crate::utils::detect_agent::detect().is_some(),
        render_mode,
        is_paged,
        should_truncate_for_terminal,
        id_map,
        push_statuses_by_segment_id,
        local_commits_by_id,
        remote_commits_by_id,
        base_branch,
    })
}

/// How many commits of `target_tip` each of `worktrees` resting outside the workspace lacks, by
/// worktree name, measured against the tip `but pull` rebases them onto.
fn worktrees_behind_target(
    repo: &gix::Repository,
    worktrees: &[but_workspace::worktrees::WorktreeInfo],
    target_tip: Option<gix::ObjectId>,
) -> anyhow::Result<HashMap<BString, usize>> {
    let Some(target_tip) = target_tip else {
        return Ok(HashMap::new());
    };
    let mut outside_worktrees = worktrees
        .iter()
        .filter_map(|worktree| match worktree.base? {
            WorktreeBase::Outside(base) => Some((worktree, base)),
            WorktreeBase::InWorkspace(_) => None,
        })
        .peekable();
    if outside_worktrees.peek().is_none() {
        return Ok(HashMap::new());
    }
    let mut graph = repo.revision_graph()?;
    outside_worktrees
        .map(|(worktree, base)| {
            let counts = repo.ahead_behind_counts_with_graph(base, target_tip, &mut graph)?;
            Ok((worktree.name.clone(), counts.behind))
        })
        .collect()
}

/// Decide if status text should be pre-truncated for terminal output.
fn truncation_policy(format: OutputFormat, render_mode: &StatusRenderMode, is_paged: bool) -> bool {
    format.allows_truncation() && matches!(render_mode, StatusRenderMode::Oneshot(_)) && !is_paged
}

fn build_status_output(
    ctx: &Context,
    status_ctx: &StatusContext,
    output: &mut StatusOutput<'_>,
) -> anyhow::Result<()> {
    print_update_notice(ctx, status_ctx, output)?;
    let has_merged_upstream_branch = print_worktree_status(ctx, status_ctx, output)?;
    print_upstream_state(ctx, status_ctx, output)?;
    print_common_merge_base_summary(ctx, status_ctx, output)?;
    print_conflicted_files_warning(status_ctx, output)?;
    print_hint(status_ctx, has_merged_upstream_branch, output)?;
    Ok(())
}

/// Print update information for human output when a newer `but` version is available.
fn print_update_notice(
    ctx: &Context,
    status_ctx: &StatusContext,
    output: &mut StatusOutput<'_>,
) -> anyhow::Result<()> {
    let cache = ctx.app_cache.get_cache()?;
    if let Ok(Some(update)) = but_update::available_update(&cache) {
        output.update_notice(display_available_update(
            &update,
            status_ctx.flags.verbose,
            status_ctx.is_agent_invocation,
        ))?;
        output.connector(Vec::from([Span::raw("")]))?;
    }

    Ok(())
}

/// Print a note on how to deal with the uncommitted files marked `{conflicted}` in the
/// listing above.
fn print_conflicted_files_warning(
    status_ctx: &StatusContext,
    output: &mut StatusOutput<'_>,
) -> anyhow::Result<()> {
    if status_ctx.conflicted_paths.is_empty() {
        return Ok(());
    }
    let t = crate::theme::get();
    output.warning(Vec::from([Span::styled(
        "⚠ Uncommitted file conflicts: edit each file to the wanted contents (or delete it), then run `but resolve <path>...` to mark it resolved.",
        t.attention,
    )]))?;
    Ok(())
}

/// Print a contextual hint at the end of status output when hints are enabled.
fn print_hint(
    status_ctx: &StatusContext,
    has_merged_upstream_branch: bool,
    output: &mut StatusOutput<'_>,
) -> anyhow::Result<()> {
    if !status_ctx.flags.hint {
        return Ok(());
    }

    output.connector(Vec::from([Span::raw("")]))?;

    let has_uncommitted_files = !status_ctx.worktree_changes.is_empty();
    let mut shown_situational_hint = false;

    if should_explain_rewritten_commit_marker(status_ctx) {
        output.hint(Vec::from([Span::styled(
            "Hint: ◐ means rewritten locally vs upstream.",
            crate::theme::get().hint,
        )]))?;
        shown_situational_hint = true;
    }

    if status_ctx.is_agent_invocation {
        let id_hint = if status_ctx.flags.verbose {
            "Hint: commits are listed newest first. The first token on each line is the ID to use in commands. The sha in parentheses is informational and changes on every amend."
        } else {
            "Hint: commits are listed newest first. The first token on each line is the ID to use in commands."
        };
        output.hint(Vec::from([Span::styled(id_hint, crate::theme::get().hint)]))?;
    }

    // A behind-count alone reads as a configuration mismatch to some agents,
    // which then try to repoint the target instead of pulling.
    if let Some(upstream) = &status_ctx.upstream_state {
        output.hint(Vec::from([Span::styled(
            format!(
                "Hint: {} moved ahead; run `but pull` to update the workspace",
                upstream.target_name
            ),
            crate::theme::get().hint,
        )]))?;
        shown_situational_hint = true;
    }

    if let Some(hint) = worktrees_behind_hint(status_ctx) {
        output.hint(Vec::from([Span::styled(hint, crate::theme::get().hint)]))?;
        shown_situational_hint = true;
    }

    let hint_text = if status_ctx.common_merge_base_data.is_none() {
        Some("Hint: run `but commit` to create the initial commit")
    } else if has_merged_upstream_branch {
        Some(
            "Hint: branches marked `(merged upstream)` have landed; run `but pull` to remove them, or start new work on another branch",
        )
    } else if !status_ctx.has_branches {
        Some("Hint: run `but branch new` to create a new branch to work on")
    } else if has_uncommitted_files {
        Some(
            "Hint: run `but diff` to see uncommitted changes and `but commit -b <branch> -m \"message\" <id>` to commit them",
        )
    } else if shown_situational_hint {
        // The generic catch-all adds nothing when a situational hint is
        // already on screen.
        None
    } else {
        Some("Hint: run `but help` for all commands")
    };

    if let Some(hint_text) = hint_text {
        output.hint(Vec::from([Span::styled(
            hint_text,
            crate::theme::get().hint,
        )]))?;
    }

    Ok(())
}

/// Name the worktrees `but pull` would rebase onto the target tip they lack commits of.
fn worktrees_behind_hint(status_ctx: &StatusContext) -> Option<String> {
    let base_branch = status_ctx.base_branch.as_ref()?;
    let names: Vec<_> = status_ctx
        .worktrees
        .iter()
        .filter(|worktree| {
            worktree.rebasable_base().is_some()
                && status_ctx
                    .worktrees_behind_target
                    .get(&worktree.name)
                    .is_some_and(|behind| *behind > 0)
        })
        .map(|worktree| worktree.name.to_string())
        .collect();
    let (verb, object) = match names.len() {
        0 => return None,
        1 => ("is", "it"),
        _ => ("are", "them"),
    };
    Some(format!(
        "Hint: {} {verb} behind {}; run `but pull` to update {object}",
        names.join(", "),
        base_branch.branch_name
    ))
}

fn should_explain_rewritten_commit_marker(status_ctx: &StatusContext) -> bool {
    status_ctx.is_agent_invocation
        && status_ctx
            .local_commits_by_id
            .values()
            .any(is_rewritten_local_commit)
}

fn is_rewritten_local_commit(commit: &LocalCommit) -> bool {
    matches!(
        commit.relation,
        LocalCommitRelation::LocalAndRemote(remote_id) if remote_id != commit.inner.id
    )
}

fn branch_merge_status<'a>(
    status_ctx: &'a StatusContext,
    segment: &SegmentWithId,
) -> Option<&'a UpstreamBranchStatus> {
    segment.branch_name().and_then(|branch_name| {
        status_ctx
            .branch_merge_statuses
            .get(&branch_name.to_string())
    })
}

fn branch_is_merged_upstream(
    status_ctx: &StatusContext,
    segment: &SegmentWithId,
    repo: &gix::Repository,
    eligible_for_empty_merge: bool,
) -> bool {
    if matches!(
        status_ctx
            .push_statuses_by_segment_id
            .get(&segment.inner.id),
        Some(PushStatus::Integrated)
    ) || matches!(
        branch_merge_status(status_ctx, segment),
        Some(UpstreamBranchStatus::Integrated)
    ) {
        return true;
    }

    if eligible_for_empty_merge
        && segment.workspace_commits.is_empty()
        && empty_branch_is_merged_upstream(repo, status_ctx, segment)
    {
        return true;
    }

    let Some(head_commit) = segment.workspace_commits.first() else {
        return false;
    };
    let head_commit_id = head_commit.commit_id();

    if status_ctx
        .local_commits_by_id
        .get(&head_commit_id)
        .is_some_and(|commit| matches!(commit.relation, LocalCommitRelation::Integrated(_)))
    {
        return true;
    }

    let head_commit_id = head_commit_id.to_string();

    if status_ctx.base_branch.as_ref().is_some_and(|base_branch| {
        base_branch
            .upstream_commits
            .iter()
            .any(|commit| commit.id == head_commit_id)
    }) {
        return true;
    }

    segment
        .branch_name()
        .and_then(|branch_name| review::from_branch_details(&status_ctx.review_map, branch_name))
        .is_some_and(|review| review.is_merged_at_commit(&head_commit_id))
}

fn empty_branch_is_merged_upstream(
    repo: &gix::Repository,
    status_ctx: &StatusContext,
    segment: &SegmentWithId,
) -> bool {
    let Some(remote_ref_name) = segment.inner.remote_tracking_ref_name.as_ref() else {
        return false;
    };
    let Some(remote_tip_id) = repo
        .try_find_reference(remote_ref_name.as_ref())
        .ok()
        .flatten()
        .and_then(|mut reference| reference.peel_to_id().ok())
        .map(|id| id.detach())
    else {
        return false;
    };

    let Some(target_tip_id) = status_ctx.target_tip_id else {
        return false;
    };
    if remote_tracking_ref_is_target_branch(status_ctx, remote_ref_name.as_ref())
        || (Some(remote_tip_id) == status_ctx.target_cutoff_id && remote_tip_id != target_tip_id)
    {
        return false;
    }

    repo.is_ancestor(remote_tip_id, target_tip_id)
        .unwrap_or(false)
}

fn remote_tracking_ref_is_target_branch(
    status_ctx: &StatusContext,
    remote_ref_name: &gix::refs::FullNameRef,
) -> bool {
    status_ctx.base_branch.as_ref().is_some_and(|base_branch| {
        target_remote_tracking_ref_name(base_branch)
            .is_some_and(|target_ref_name| remote_ref_name == target_ref_name.as_str())
    })
}

fn target_remote_tracking_ref_name(
    base_branch: &gitbutler_branch_actions::BaseBranch,
) -> Option<String> {
    let remote_name = base_branch.remote_name.as_ref()?;
    if remote_name.is_empty() {
        return None;
    }

    if base_branch.branch_name.starts_with("refs/remotes/") {
        return Some(base_branch.branch_name.clone());
    }

    let remote_prefix = format!("{remote_name}/");
    let branch_name = base_branch
        .branch_name
        .strip_prefix(&remote_prefix)
        .unwrap_or(&base_branch.branch_name);
    Some(format!("refs/remotes/{remote_name}/{branch_name}",))
}

/// Display upstream state information when upstream has commits ahead of the workspace base.
fn print_upstream_state(
    ctx: &Context,
    status_ctx: &StatusContext,
    output: &mut StatusOutput<'_>,
) -> anyhow::Result<()> {
    let Some(upstream) = &status_ctx.upstream_state else {
        return Ok(());
    };

    // Format the last fetched time as relative time, unless NO_BG_TASKS is set.
    let last_checked_text = if std::env::var("NO_BG_TASKS").is_ok() {
        String::new()
    } else {
        status_ctx
            .last_fetched_ms
            .map(|ms| {
                let relative_time = format_relative_time_verbose(std::time::SystemTime::now(), ms);
                format!("(checked {relative_time})")
            })
            .unwrap_or_default()
    };

    let t = crate::theme::get();
    let dot = Span::styled("●", t.success);
    let repo = ctx.repo.get()?;
    let mut label = String::new();
    if let Some(local_target) = ctx.project_meta()?.target_ref
        && let Some(mut reference) = repo.try_find_reference(&local_target)?
        && reference.peel_to_id()?.detach() == upstream.commit_id
    {
        label.push_str(&local_target.shorten().to_string());
        label.push_str(", ");
    }
    label.push_str(&format!("upstream: {}", upstream.target_name));

    if status_ctx.flags.show_upstream {
        // When showing detailed commits, only show count in summary
        let mut upstream_summary = Vec::from([Span::raw(format!(
            "({label}) {} new {}",
            upstream.behind_count,
            if upstream.behind_count == 1 {
                "commit"
            } else {
                "commits"
            }
        ))]);
        if !last_checked_text.is_empty() {
            upstream_summary.push(Span::raw(" "));
            upstream_summary.push(Span::styled(last_checked_text, t.hint));
        }
        output.upstream_changes(Vec::from([Span::raw("┊╭┄ ")]), upstream_summary)?;

        if let Some(base_branch) = &status_ctx.base_branch
            && !base_branch.upstream_commits.is_empty()
        {
            let commits = base_branch.upstream_commits.iter().take(8);
            for commit in commits {
                let commit_short = shorten_hex_object_id(&repo, &commit.id);
                let message = commit.description.to_string().replace('\n', " ");
                let message = message.trim_end().to_string();
                let truncated_msg =
                    truncate_when_needed(&message, 72, status_ctx.should_truncate_for_terminal);
                output.upstream_changes(
                    Vec::from([Span::raw("┊")]),
                    Vec::from([
                        dot.clone(),
                        Span::raw(" "),
                        Span::styled(commit_short, t.commit_id),
                        Span::raw(" "),
                        Span::styled(truncated_msg, t.hint),
                    ]),
                )?;
            }
            let hidden_commits = base_branch.behind.saturating_sub(8);
            if hidden_commits > 0 {
                output.upstream_changes(
                    Vec::from([Span::raw("┊    ")]),
                    Vec::from([Span::styled(format!("and {hidden_commits} more…"), t.hint)]),
                )?;
            }
        }
        output.connector(Vec::from([Span::raw("┊┊")]))?;
    } else {
        // Without --upstream, show the summary with latest commit info
        let mut upstream_summary = Vec::from([
            Span::styled(upstream.latest_commit.clone(), t.hint),
            Span::raw(format!(
                " ({label}) {} new {}",
                upstream.behind_count,
                if upstream.behind_count == 1 {
                    "commit"
                } else {
                    "commits"
                }
            )),
        ]);
        if !last_checked_text.is_empty() {
            upstream_summary.push(Span::raw(" "));
            upstream_summary.push(Span::styled(last_checked_text, t.hint));
        }
        output.upstream_changes(
            Vec::from([Span::raw("┊"), dot, Span::raw(" ")]),
            upstream_summary,
        )?;
    }

    Ok(())
}

/// Print the common merge-base summary line at the bottom of the status tree.
fn print_common_merge_base_summary(
    ctx: &Context,
    status_ctx: &StatusContext,
    output: &mut StatusOutput<'_>,
) -> anyhow::Result<()> {
    let Some(common_merge_base) = &status_ctx.common_merge_base_data else {
        let name = status_ctx
            .head_ref
            .as_ref()
            .context("Unborn HEAD must name a branch")?;
        return output.connector(Vec::from([Span::raw(format!(
            "┴ no commits ({})",
            name.shorten()
        ))]));
    };
    let mut label = String::from("common base");
    let mut is_head = false;
    let base_refs: Vec<_> = if let Some(base_branch) = &status_ctx.base_branch {
        let local_ref = format!("refs/heads/{}", base_branch.short_name);
        let remote_ref = target_remote_tracking_ref_name(base_branch);
        std::iter::once(local_ref).chain(remote_ref).collect()
    } else {
        status_ctx
            .target_ref
            .iter()
            .map(ToString::to_string)
            .collect()
    };
    let repo = ctx.repo.get()?;
    for ref_name in base_refs {
        if let Some(mut reference) = repo.try_find_reference(ref_name.as_str())?
            && reference.peel_to_id()?.detach() == common_merge_base.commit_id
        {
            label.push_str(", ");
            label.push_str(&reference.name().shorten().to_string());
            is_head |= status_ctx
                .head_ref
                .as_ref()
                .is_some_and(|head_ref| head_ref.as_ref() == reference.name());
        }
    }
    let first_line = common_merge_base.message.lines().next().unwrap_or("");
    let connector = if status_ctx.upstream_state.is_some() {
        "├╯"
    } else {
        "┴"
    };
    let t = crate::theme::get();
    let first_line = truncate_when_needed(first_line, 40, status_ctx.should_truncate_for_terminal);
    if is_head {
        label.push_str(", HEAD");
    }
    let summary = Vec::from([
        Span::raw(format!(" ({label}) ")),
        Span::styled(common_merge_base.commit_date.clone(), t.hint),
        Span::raw(" "),
        Span::raw(first_line),
    ]);
    output.merge_base(
        Vec::from([Span::raw(connector), Span::raw(" ")]),
        Vec::from([Span::styled(
            common_merge_base.common_merge_base.clone(),
            t.hint,
        )]),
        summary,
    )?;
    Ok(())
}

/// Print per-stack status sections for human-readable output.
fn print_worktree_status(
    ctx: &Context,
    status_ctx: &StatusContext,
    output: &mut StatusOutput<'_>,
) -> anyhow::Result<bool> {
    let mut has_merged_upstream_branch = false;
    for (i, (stack_id, (stack_with_id, files))) in status_ctx.stack_details.iter().enumerate() {
        let mut is_open = false;
        if let Some(stack_with_id) = stack_with_id {
            is_open = print_worktree_lanes_on_tip(ctx, status_ctx, stack_with_id, LANE, output)?;
            let branch_name = stack_with_id
                .segments
                .first()
                .map_or(Some(BStr::new(b"")), SegmentWithId::branch_name);
            print_files(
                status_ctx,
                *stack_id,
                branch_name,
                files,
                // Stack-assigned files are always the main worktree's.
                &status_ctx.worktree_changes,
                false,
                &format!("{LANE}{}", if is_open { LANE } else { UNOPENED_LANE }),
                output,
            )?;
        }

        has_merged_upstream_branch |= print_group(
            ctx,
            status_ctx,
            stack_with_id,
            files,
            i == 0,
            is_open,
            output,
        )?;
    }

    // Worktrees that rest on the target, or on a commit no lane printed, have no lane to nest
    // into, so they stand on their own below the stacks. Commits owned by other worktrees count
    // as printed: a worktree resting on one nests recursively inside that lane instead.
    let commits_in_lanes: gix::hashtable::HashSet<gix::ObjectId> = status_ctx
        .stack_details
        .iter()
        .filter_map(|(_, (stack_with_id, _))| stack_with_id.as_ref())
        .flat_map(|stack| stack.segments.iter())
        .flat_map(|segment| segment.workspace_commits.iter().map(|c| c.commit_id()))
        .chain(
            status_ctx
                .worktrees
                .iter()
                // A worktree the ID map skips prints no lane, so nothing can nest into it.
                .filter(|wt| status_ctx.id_map.worktree_lane(wt.name.as_ref()).is_some())
                .flat_map(|wt| wt.commits().map(|c| c.id)),
        )
        .collect();
    for worktree in status_ctx.worktrees.iter().filter(|wt| {
        wt.lane()
            .rests_on
            .is_none_or(|base| !commits_in_lanes.contains(&base))
    }) {
        // Every stack already ends with a blank lane line, so the separator goes below.
        print_worktree_lane(
            ctx,
            status_ctx,
            worktree,
            LANE,
            Some(LaneSeparator::Below),
            output,
        )?;
    }

    Ok(has_merged_upstream_branch)
}

fn ci_map<'a>(
    ctx: &Context,
    cache_config: &but_forge::CacheConfig,
    lanes: impl Iterator<Item = &'a LaneWithId>,
    push_statuses_by_segment_id: &HashMap<SegmentIndex, PushStatus>,
    review_map: &HashMap<String, Vec<but_forge::ForgeReview>>,
) -> Result<BTreeMap<String, Vec<but_forge::CiCheck>>, anyhow::Error> {
    let mut ci_map = BTreeMap::new();
    for lane in lanes {
        for segment in &lane.segments {
            let push_status = push_statuses_by_segment_id.get(&segment.inner.id);
            if push_status.is_none() {
                eprintln!("warning: head_info does not contain segment that graph has");
            }
            // Fetch CI only for branches that actually have a review on the
            // forge, derived from the cached review list keyed by branch name
            // rather than a stored PR number on branch metadata.
            if !matches!(push_status, Some(PushStatus::Integrated))
                && let Some(branch_name) = segment.branch_name()
                && let Ok(branch_name) = branch_name.to_str()
                && review_map
                    .get(branch_name)
                    .is_some_and(|reviews| !reviews.is_empty())
                && let Ok(checks) = but_api::legacy::forge::list_ci_checks_for_ref(
                    ctx,
                    branch_name,
                    Some(cache_config.clone()),
                )
            {
                ci_map.insert(branch_name.to_owned(), checks);
            }
        }
    }
    Ok(ci_map)
}

/// Where a worktree lane draws its blank separator line: nested lanes above the heading,
/// standalone lanes below the closing connector, where the caller's next section expects one.
/// The lane draws it itself so a lane skipped for lack of IDs leaves no stray separator.
/// It's a plain connector, not a gap between stacks, as stacks can't be moved into or below a
/// worktree lane.
#[derive(Copy, Clone, PartialEq, Eq)]
enum LaneSeparator {
    Above,
    Below,
}

/// Print each linked worktree resting on `base` as a lane to the right of `lanes`, the last of
/// which is the one holding `base`.
///
/// Returns `true` if at least one worktree lane was printed. Nothing is printed when no
/// worktree branches off `base`, which is the common case.
fn print_worktree_lanes_on(
    ctx: &Context,
    status_ctx: &StatusContext,
    base: gix::ObjectId,
    lanes: &str,
    output: &mut StatusOutput<'_>,
) -> anyhow::Result<bool> {
    let mut printed = false;
    for worktree in worktrees_on(status_ctx, base) {
        printed |= print_worktree_lane(
            ctx,
            status_ctx,
            worktree,
            lanes,
            Some(LaneSeparator::Above),
            output,
        )?;
    }
    Ok(printed)
}

fn worktrees_on(
    status_ctx: &StatusContext,
    base: gix::ObjectId,
) -> impl Iterator<Item = &but_workspace::worktrees::WorktreeInfo> {
    status_ctx
        .worktrees
        .iter()
        .filter(move |wt| wt.lane().rests_on == Some(base))
}

/// Print the worktrees resting on the tip of `lane`, which is drawn to the right of `lanes`. They
/// are stacked on the whole lane, so they go above its heading rather than between that and its
/// commits.
///
/// Returns `true` if there were any, of which the first started the lane.
fn print_worktree_lanes_on_tip(
    ctx: &Context,
    status_ctx: &StatusContext,
    lane: &LaneWithId,
    lanes: &str,
    output: &mut StatusOutput<'_>,
) -> anyhow::Result<bool> {
    let Some(tip) = lane
        .segments
        .first()
        .and_then(|segment| segment.workspace_commits.first())
    else {
        return Ok(false);
    };
    let mut is_open = false;
    for worktree in worktrees_on(status_ctx, tip.commit_id()) {
        let (lane_below, separator) = if is_open {
            (LANE, Some(LaneSeparator::Above))
        } else {
            (UNOPENED_LANE, None)
        };
        is_open |= print_worktree_lane(
            ctx,
            status_ctx,
            worktree,
            &format!("{lanes}{lane_below}"),
            separator,
            output,
        )?;
    }
    Ok(is_open)
}

/// Print one linked worktree as its own lane to the right of `lanes`: the worktrees resting on its
/// tip, its uncommitted changes, its segments, and the connector merging back into the lane it
/// branched from.
///
/// If that lane hasn't started yet, being the last of `lanes` as [`UNOPENED_LANE`], the
/// connector starts it.
///
/// Returns `false` if the worktree was skipped because it has no entry in the ID map.
fn print_worktree_lane(
    ctx: &Context,
    status_ctx: &StatusContext,
    worktree: &but_workspace::worktrees::WorktreeInfo,
    lanes: &str,
    separator: Option<LaneSeparator>,
    output: &mut StatusOutput<'_>,
) -> anyhow::Result<bool> {
    let repo = ctx.repo.get()?;
    let Some(lane) = status_ctx.id_map.worktree_lane(worktree.name.as_ref()) else {
        // Only worktrees the ID map knows can be addressed, so printing one without IDs would
        // show selectors that no other command resolves.
        return Ok(false);
    };
    let uncommitted_id = lane
        .uncommitted_id()
        .context("BUG: a worktree lane names its uncommitted area")?;

    if separator == Some(LaneSeparator::Above) {
        output.connector(in_lanes(lanes, []))?;
    }

    let is_open = print_worktree_lanes_on_tip(ctx, status_ctx, lane, lanes, output)?;

    let source = ChangeSourceId::Worktree(worktree.name.clone());
    let files = UncommittedFileWithId::in_source(&status_ctx.id_map, &source);
    print_uncommitted_group(
        status_ctx,
        uncommitted_id,
        &files,
        status_ctx.changes_in_source(&source),
        // Conflicted paths are read from the main worktree only.
        &[],
        lanes,
        is_open,
        output,
    )?;

    print_lane_segments(
        ctx,
        status_ctx,
        &repo,
        lane,
        lanes,
        LaneOpening::RowAbove {
            tip_lanes_printed: is_open,
        },
        output,
    )?;
    if let Some(lanes) = lanes.strip_suffix(UNOPENED_LANE) {
        output.lane_join(in_lanes(lanes, [Span::raw("╭╯")]))?;
    } else {
        let lanes = lanes.strip_suffix(LANE).unwrap_or(lanes);
        output.lane_join(in_lanes(
            lanes,
            std::iter::once(Span::raw("├╯"))
                .chain(worktree_base_label(status_ctx, &repo, worktree)),
        ))?;
    }
    if separator == Some(LaneSeparator::Below) {
        output.connector(in_lanes(lanes, []))?;
    }
    Ok(true)
}

/// The commit a worktree lane rests on and how it relates to the target tip, empty when that
/// commit is the common base the lane appears to join.
fn worktree_base_label(
    status_ctx: &StatusContext,
    repo: &gix::Repository,
    worktree: &but_workspace::worktrees::WorktreeInfo,
) -> Vec<Span<'static>> {
    let (Some(WorktreeBase::Outside(base)), Some(behind), Some(base_branch)) = (
        worktree.base,
        status_ctx.worktrees_behind_target.get(&worktree.name),
        &status_ctx.base_branch,
    ) else {
        return Vec::new();
    };
    if status_ctx
        .common_merge_base_data
        .as_ref()
        .is_some_and(|common_base| common_base.commit_id == base)
    {
        return Vec::new();
    }
    let target = &base_branch.branch_name;
    let relation = match behind {
        0 => target.clone(),
        1 => format!("1 commit behind {target}"),
        n => format!("{n} commits behind {target}"),
    };
    Vec::from([
        Span::raw(" "),
        Span::styled(shorten_object_id(repo, base), crate::theme::get().hint),
        Span::raw(format!(" ({relation})")),
    ])
}

/// The column of a lane that others are drawn to the right of.
const LANE: &str = "┊";
/// The column of a lane that starts below the ones drawn to its right.
const UNOPENED_LANE: &str = " ";

/// Prepend `lanes`, the columns to the left of a line's own lane, to its `prefix`.
fn in_lanes(lanes: &str, prefix: impl IntoIterator<Item = Span<'static>>) -> Vec<Span<'static>> {
    lanes
        .chars()
        .map(|column| Span::raw(column.to_string()))
        .chain(prefix)
        .collect()
}

#[expect(clippy::too_many_arguments)]
fn print_files(
    status_ctx: &StatusContext,
    stack: Option<StackId>,
    branch_name: Option<&BStr>,
    files: &[UncommittedFileWithId],
    changes: &[ui::TreeChange],
    unstaged: bool,
    lanes: &str,
    output: &mut StatusOutput<'_>,
) -> anyhow::Result<()> {
    let t = crate::theme::get();
    let id = stack
        .and_then(|s| status_ctx.id_map.resolve_stack(s))
        .map(|s| Span::styled(s.to_short_string(), t.cli_id))
        .unwrap_or_default();

    if let Some(stack) = stack
        && (!unstaged && !files.is_empty())
    {
        let assigned_changes_cli_id =
            status_ctx.id_map.resolve_stack(stack).with_context(|| {
                format!("Could not resolve stack CLI id for assigned changes. stack_id={stack:?}")
            })?;

        output.staged_changes(
            in_lanes(lanes, [Span::raw(" ╭┄ ")]),
            [
                id,
                Span::raw(" ["),
                Span::styled(
                    branch_name
                        .as_ref()
                        .map(|name| format!("assigned to {name}"))
                        .unwrap_or_else(|| "assigned".to_string()),
                    t.info,
                ),
                Span::raw("]"),
            ]
            .into_iter()
            .chain(
                files
                    .is_empty()
                    .then(|| [Span::raw(" "), Span::styled("(no changes)", t.hint)])
                    .into_iter()
                    .flatten(),
            )
            .collect(),
            assigned_changes_cli_id,
        )?;
    }

    let max_id_width = files
        .iter()
        .map(|file| file.cli_id.short_string().len())
        .max()
        .unwrap_or(0);

    for file in files {
        let state = status_from_changes(changes, file.path.clone());
        let path = Span::raw(file.path.to_string());
        let status = state
            .as_ref()
            .map(|status| status_letter_ui(status, t))
            .unwrap_or_else(|| Span::raw(char::default().to_string()));

        let cli_id = file.cli_id.short_string();
        let id_padding = " ".repeat(max_id_width.saturating_sub(cli_id.len()) + 1);
        let file_cli_id = file.cli_id.clone();

        let file_line = FileLineContent {
            id: Vec::from([
                Span::styled(cli_id.to_string(), t.cli_id),
                Span::raw(id_padding),
            ]),
            status: Vec::from([status, Span::raw(" ")]),
            path: Vec::from([path]),
        };

        if unstaged {
            output.uncommitted_file(
                in_lanes(lanes, [Span::raw("┊"), Span::raw(" "), Span::raw("  ")]),
                file_line,
                file_cli_id,
            )?;
        } else {
            output.staged_file(in_lanes(lanes, [Span::raw(" │ ")]), file_line, file_cli_id)?;
        }
    }

    if !unstaged && !files.is_empty() {
        output.connector(in_lanes(lanes, [Span::raw(" │")]))?;
    }

    Ok(())
}

fn print_group(
    ctx: &Context,
    status_ctx: &StatusContext,
    stack_with_id: &Option<LaneWithId>,
    files: &[UncommittedFileWithId],
    first: bool,
    is_open: bool,
    output: &mut StatusOutput<'_>,
) -> anyhow::Result<bool> {
    let repo = ctx
        .legacy_project
        .open_isolated_repo()?
        .for_commit_shortening();
    let mut has_merged_upstream_branch = false;
    if let Some(stack_with_id) = stack_with_id {
        has_merged_upstream_branch = print_lane_segments(
            ctx,
            status_ctx,
            &repo,
            stack_with_id,
            LANE,
            if is_open {
                LaneOpening::RowAbove {
                    tip_lanes_printed: true,
                }
            } else {
                LaneOpening::FirstSegment
            },
            output,
        )?;
    } else {
        // Linked worktrees are drawn as lanes off the commit they rest on, so only the main
        // worktree's uncommitted area belongs here.
        print_uncommitted_group(
            status_ctx,
            status_ctx.id_map.uncommitted(),
            files,
            &status_ctx.worktree_changes,
            &status_ctx.conflicted_paths,
            "",
            false,
            output,
        )?;
    }
    if !first {
        output.connector(Vec::from([Span::raw("├╯")]))?;
    }
    output.between_stacks(Vec::from([Span::raw("┊")]))?;
    Ok(has_merged_upstream_branch)
}

#[derive(Copy, Clone, PartialEq, Eq)]
enum LaneOpening {
    FirstSegment,
    RowAbove {
        /// Whether the worktrees resting on the lane's tip are drawn above that row already.
        tip_lanes_printed: bool,
    },
}

fn print_lane_segments(
    ctx: &Context,
    status_ctx: &StatusContext,
    repo: &gix::Repository,
    lane: &LaneWithId,
    lanes: &str,
    opening: LaneOpening,
    output: &mut StatusOutput<'_>,
) -> anyhow::Result<bool> {
    let t = crate::theme::get();
    let lanes_inside = format!("{lanes}{LANE}");
    let mut has_merged_upstream_branch = false;
    // The bottom-most branch resting on the target is the only one eligible to be
    // reported as merged purely because it has no commits: branches above it merely
    // inherit the remote tip of the branch below and were not themselves merged.
    let bottom_non_target_segment = lane.segments.iter().rposition(|segment| {
        segment
            .inner
            .remote_tracking_ref_name
            .as_ref()
            .is_none_or(|remote| !remote_tracking_ref_is_target_branch(status_ctx, remote.as_ref()))
    });
    for (segment_index, segment) in lane.segments.iter().enumerate() {
        let notch = if segment_index == 0 && opening == LaneOpening::FirstSegment {
            "╭"
        } else {
            "├"
        };
        // For a mid-stack branch, worktrees resting on its tip commit are children of this
        // branch alongside the segment above it. Draw them above the branch header so they
        // close onto the header/tip instead of splitting the header from its commits.
        let tip_lanes_printed_above = if segment_index > 0 {
            let printed = if let Some(tip) = segment.workspace_commits.first() {
                print_worktree_lanes_on(ctx, status_ctx, tip.commit_id(), &lanes_inside, output)?
            } else {
                false
            };
            if !printed {
                output.connector(in_lanes(lanes, [Span::raw("│")]))?;
            }
            printed
        } else {
            matches!(
                opening,
                LaneOpening::RowAbove {
                    tip_lanes_printed: true
                }
            )
        };

        let no_commits = if segment.workspace_commits.is_empty() {
            "(no commits)"
        } else {
            ""
        };

        let review_spans: Vec<Span<'static>> = segment
            .branch_name()
            .and_then(|branch_name| {
                review::from_branch_details(&status_ctx.review_map, branch_name)
            })
            .map(|r| {
                [Span::raw(" ")]
                    .into_iter()
                    .chain(r.display_cli(
                        status_ctx.flags.verbose,
                        status_ctx.should_truncate_for_terminal,
                    ))
                    .chain([Span::raw(" ")])
                    .collect()
            })
            .unwrap_or_default();

        let ci_spans: Vec<Span<'static>> = segment
            .branch_name()
            .and_then(|branch_name| status_ctx.ci_map.get(&branch_name.to_string()))
            .map(CiChecks::from)
            .map(|c| {
                c.display_cli(
                    status_ctx.flags.verbose,
                    status_ctx.should_truncate_for_terminal,
                )
                .into_iter()
                .collect::<Vec<_>>()
            })
            .unwrap_or_default();

        let branch_merge_status = branch_merge_status(status_ctx, segment);
        let is_merged_upstream = branch_is_merged_upstream(
            status_ctx,
            segment,
            repo,
            Some(segment_index) == bottom_non_target_segment,
        );
        has_merged_upstream_branch |= is_merged_upstream;
        let branch_status = if is_merged_upstream {
            Some(Span::styled(" (merged upstream)", t.remote_branch))
        } else if !status_ctx.flags.show_upstream {
            None
        } else {
            branch_merge_status.map(|status| match status {
                UpstreamBranchStatus::Clear => {
                    Span::styled(" [✓ upstream merges cleanly]", t.success)
                }
                UpstreamBranchStatus::Integrated => {
                    Span::styled(" (merged upstream)", t.remote_branch)
                }
                UpstreamBranchStatus::Conflicted => {
                    Span::styled(" [⚠ upstream conflicts]", t.error)
                }
                UpstreamBranchStatus::Empty => Span::styled(" ○ empty", t.hint),
            })
        };

        let branch = segment.branch_name().unwrap_or(BStr::new("")).to_string();
        let branch_cli_id = segment.cli_id();
        let mut branch_suffix = Vec::new();
        if let Some(head_ref) = &status_ctx.head_ref
            && segment.inner.ref_name() == Some(head_ref.as_ref())
        {
            branch_suffix.extend([
                Span::raw(" ["),
                Span::styled("HEAD", t.head),
                Span::raw("]"),
            ]);
        }
        branch_suffix.extend(ci_spans);
        if let Some(branch_status) = branch_status {
            branch_suffix.push(branch_status);
        }
        branch_suffix.extend(review_spans);
        let is_collapsed = match &status_ctx.render_mode {
            StatusRenderMode::Tui(options) => segment
                .branch_name()
                .is_some_and(|name| options.collapsed_branches.contains(&name.to_string())),
            StatusRenderMode::Oneshot(_) => false,
        };
        // Upstream-only commits are hidden too, so their count replaces "(no commits)".
        let collapsed_summary = if is_collapsed {
            collapsed_branch_summary(status_ctx, repo, segment)?
        } else {
            None
        };
        if let Some(summary) = collapsed_summary {
            branch_suffix.push(Span::raw(" "));
            branch_suffix.push(Span::styled(summary, t.hint));
        } else if !no_commits.is_empty() {
            branch_suffix.push(Span::raw(" "));
            branch_suffix.push(Span::styled(no_commits, t.hint));
        }

        let (decoration_start, decoration_end) = if branch.is_empty() {
            ("", "")
        } else {
            (" [", "]")
        };

        output.branch(
            in_lanes(lanes, [Span::raw(format!("{notch}┄")), Span::raw(" ")]),
            BranchLineContent {
                id: Vec::from([Span::styled(segment.short_id.clone(), t.cli_id)]),
                decoration_start: Vec::from([Span::raw(decoration_start)]),
                branch_name: Vec::from([Span::styled(branch, t.local_branch)]),
                decoration_end: Vec::from([Span::raw(decoration_end)]),
                suffix: branch_suffix,
            },
            branch_cli_id,
            is_merged_upstream,
        )?;

        if is_collapsed {
            // Worktrees resting on the hidden commits keep their lanes, so their
            // uncommitted changes stay visible.
            for commit in &segment.workspace_commits {
                print_worktree_lanes_on(ctx, status_ctx, commit.commit_id(), depth + 1, output)?;
            }
            continue;
        }

        let has_remote_commits_to_print = segment.remote_commits.iter().any(|commit| {
            status_ctx
                .remote_commits_by_id
                .contains_key(&commit.commit_id())
        });

        if has_remote_commits_to_print {
            let tracking_branch = segment
                .inner
                .remote_tracking_ref_name
                .as_ref()
                .and_then(|rtb| rtb.as_bstr().strip_prefix(b"refs/remotes/"))
                .unwrap_or(b"unknown");
            output.connector(in_lanes(lanes, [Span::raw("┊")]))?;
            output.upstream_changes(
                in_lanes(lanes, [Span::raw("╭┄┄ ")]),
                Vec::from([Span::styled(
                    format!("(upstream: on {})", BStr::new(tracking_branch)),
                    t.attention,
                )]),
            )?;
        }
        for commit in &segment.remote_commits {
            let Some(inner) = status_ctx.remote_commits_by_id.get(&commit.commit_id()) else {
                // This was filtered out because there is a corresponding
                // local commit, so don't show it.
                continue;
            };
            let details =
                but_api::diff::commit_details(ctx, commit.commit_id(), ComputeLineStats::No)?;
            print_commit(
                repo,
                status_ctx,
                &lane.lane,
                commit.cli_id(),
                None,
                inner,
                CommitChanges::Remote(&details.diff_with_first_parent),
                CommitClassification::Upstream,
                None,
                0,
                lanes,
                output,
            )?;
        }
        if has_remote_commits_to_print {
            output.connector(in_lanes(lanes, [Span::raw("-")]))?;
        }
        let max_id_width = segment
            .workspace_commits
            .iter()
            .map(|commit| {
                commit.change_id.as_ref().map_or_else(
                    || shorten_object_id(repo, commit.commit_id()).len(),
                    |change_id| change_id.padded_short_id().len(),
                )
            })
            .max()
            .unwrap_or(0);
        for (commit_index, commit) in segment.workspace_commits.iter().enumerate() {
            // Commits are listed newest first, so a worktree branching off this commit
            // opens its lane just above it and closes back onto it.
            if !(commit_index == 0 && tip_lanes_printed_above) {
                print_worktree_lanes_on(
                    ctx,
                    status_ctx,
                    commit.commit_id(),
                    &lanes_inside,
                    output,
                )?;
            }
            let inner = status_ctx
                .local_commits_by_id
                .get(&commit.commit_id())
                .context("BUG: head_info does not contain local commit that graph has")?;
            let classification = match inner.relation {
                LocalCommitRelation::LocalOnly => CommitClassification::LocalOnly,
                LocalCommitRelation::LocalAndRemote(_) if is_rewritten_local_commit(inner) => {
                    CommitClassification::Modified
                }
                LocalCommitRelation::LocalAndRemote(_) => CommitClassification::Pushed,
                LocalCommitRelation::Integrated(_) => CommitClassification::Integrated,
            };

            print_commit(
                repo,
                status_ctx,
                &lane.lane,
                commit.cli_id(),
                commit.change_id.as_ref(),
                &inner.inner,
                CommitChanges::Workspace(&commit.tree_changes_using_repo(repo)?),
                classification,
                // TODO: populate the Gerrit review URL. It
                // seems to be populated in handle_gerrit in
                // crates/but-api/src/legacy/workspace.rs
                None,
                max_id_width,
                lanes,
                output,
            )?;
        }
    }
    Ok(has_merged_upstream_branch)
}

/// The `(3 commits, 1 upstream, 12 files)` summary shown on a collapsed branch's line,
/// where files counts the distinct paths changed across the branch's workspace commits.
fn collapsed_branch_summary(
    status_ctx: &StatusContext,
    repo: &gix::Repository,
    segment: &SegmentWithId,
) -> anyhow::Result<Option<String>> {
    fn count(n: usize, noun: &str) -> String {
        if n == 1 {
            format!("1 {noun}")
        } else {
            format!("{n} {noun}s")
        }
    }

    let mut paths = BTreeSet::new();
    for commit in &segment.workspace_commits {
        paths.extend(
            commit
                .tree_changes_using_repo(repo)?
                .into_iter()
                .map(|change| change.inner.path),
        );
    }
    let upstream = segment
        .remote_commits
        .iter()
        .filter(|commit| {
            status_ctx
                .remote_commits_by_id
                .contains_key(&commit.commit_id())
        })
        .count();
    if segment.workspace_commits.is_empty() && upstream == 0 {
        // Nothing is hidden, and "(no commits)" already says so.
        return Ok(None);
    }

    let mut parts = vec![count(segment.workspace_commits.len(), "commit")];
    if upstream > 0 {
        parts.push(format!("{upstream} upstream"));
    }
    parts.push(count(paths.len(), "file"));
    Ok(Some(format!("({})", parts.join(", "))))
}

/// Print one uncommitted-changes heading and the files below it.
///
/// `changes` supplies the tree status letters and must come from the same
/// checkout as `files`, or every file renders without one. A linked worktree's area names
/// the worktree after the label. `is_open` tells that something above started its lane.
#[expect(clippy::too_many_arguments)]
fn print_uncommitted_group(
    status_ctx: &StatusContext,
    cli_id: CliId,
    files: &[UncommittedFileWithId],
    changes: &[ui::TreeChange],
    conflicted_paths: &[String],
    lanes: &str,
    is_open: bool,
    output: &mut StatusOutput<'_>,
) -> anyhow::Result<()> {
    let t = crate::theme::get();
    let heading = if is_open { "├┄ " } else { "╭┄ " };
    let mut suffix = Vec::new();
    if let CliId::UncommittedArea {
        source: ChangeSourceId::Worktree(name),
        ..
    } = &cli_id
    {
        suffix.push(Span::raw(" {"));
        suffix.push(Span::styled(name.to_string(), t.info));
        suffix.push(Span::raw("}"));
    }
    if files.is_empty() && conflicted_paths.is_empty() {
        suffix.push(Span::raw(" "));
        suffix.push(Span::styled("(no changes)", t.hint));
    }
    let line = UncommittedLineContent {
        id: Vec::from([Span::styled(cli_id.to_short_string(), t.cli_id)]),
        decoration_start: Vec::from([Span::raw(" [")]),
        label: Vec::from([Span::styled("uncommitted".to_owned(), t.info)]),
        decoration_end: Vec::from([Span::raw("]")]),
        suffix,
    };
    if matches!(
        cli_id,
        CliId::UncommittedArea {
            source: ChangeSourceId::Worktree(_),
            ..
        }
    ) {
        output.worktree_uncommitted(in_lanes(lanes, [Span::raw(heading)]), line, cli_id)?;
    } else {
        output.uncommitted_changes(in_lanes(lanes, [Span::raw(heading)]), line, cli_id)?;
    }
    if !files.is_empty() {
        print_files(status_ctx, None, None, files, changes, true, lanes, output)?;
    }
    for path in conflicted_paths {
        output.no_assignments_unstaged(
            in_lanes(lanes, [Span::raw("┊"), Span::raw(" "), Span::raw("  ")]),
            Vec::from([
                Span::raw(" "),
                Span::raw(path.clone()),
                Span::raw(" "),
                Span::styled("{conflicted}", t.error),
            ]),
        )?;
    }
    Ok(())
}

fn status_from_changes(changes: &[ui::TreeChange], path: BString) -> Option<ui::TreeStatus> {
    changes.iter().find_map(|change| {
        if change.path_bytes == path {
            Some(change.status.clone())
        } else {
            None
        }
    })
}

enum CommitChanges<'a> {
    Workspace(&'a [TreeChangeWithId]),
    Remote(&'a [but_core::TreeChange]),
}

#[expect(clippy::too_many_arguments)]
fn print_commit(
    repo: &gix::Repository,
    status_ctx: &StatusContext,
    lane: &LaneId,
    commit_cli_id: CliId,
    change_id: Option<&ChangeIdWithShortId>,
    commit: &but_workspace::ref_info::Commit,
    commit_changes: CommitChanges,
    classification: CommitClassification,
    review_url: Option<String>,
    max_id_width: usize,
    lanes: &str,
    output: &mut StatusOutput<'_>,
) -> anyhow::Result<()> {
    let t = crate::theme::get();
    let dot = match classification {
        CommitClassification::Upstream => Span::styled("●", t.attention),
        CommitClassification::LocalOnly => Span::raw("●"),
        CommitClassification::Pushed => Span::styled("●", t.success),
        CommitClassification::Modified => Span::styled("◐", t.success),
        CommitClassification::Integrated => Span::styled("●", t.remote_branch),
    };

    let upstream_commit = matches!(commit_changes, CommitChanges::Remote(_));

    // One-shot output pads file ID prefixes to match the change ID shown on
    // the commit line; the TUI keeps the minimal IDs.
    let padded_file_id_prefix = match status_ctx.render_mode {
        StatusRenderMode::Oneshot(_) => change_id.map(ChangeIdWithShortId::padded_short_id),
        StatusRenderMode::Tui(_) => None,
    };

    let (mut details_line, _) = display_cli_commit_details(
        repo,
        commit_cli_id.to_short_string(),
        change_id,
        commit,
        match commit_changes {
            CommitChanges::Workspace(tree_changes) => !tree_changes.is_empty(),
            CommitChanges::Remote(tree_changes) => !tree_changes.is_empty(),
        },
        status_ctx.flags.verbose,
        status_ctx.is_paged,
    );

    let id_spans = if details_line.change_id.is_empty() {
        &mut details_line.sha
    } else {
        &mut details_line.change_id
    };
    let id_width: usize = id_spans.iter().map(Span::width).sum();
    if max_id_width > id_width {
        id_spans.push(Span::raw(" ".repeat(max_id_width - id_width)));
    }

    let details_line = if upstream_commit {
        dim_commit_line_content(details_line)
    } else {
        details_line
    };

    if status_ctx.flags.verbose {
        output.commit(
            in_lanes(lanes, [dot, Span::raw(" ")]),
            CommitLineContent {
                sha: details_line.sha,
                change_id: details_line.change_id,
                author: details_line.author,
                message: details_line.message,
                suffix: details_line
                    .suffix
                    .into_iter()
                    .chain(review_url.as_ref().into_iter().flat_map(|review_url| {
                        [
                            Span::raw(" "),
                            Span::raw("◖"),
                            Span::styled(review_url.to_owned(), t.link),
                            Span::raw("◗"),
                        ]
                    }))
                    .collect(),
            },
            commit_cli_id.clone(),
            lane.clone(),
            classification,
        )?;
        let (message, is_empty_message) = commit_message_display_cli(
            &commit.message,
            status_ctx.flags.verbose,
            status_ctx.is_paged,
            |truncated| {
                if upstream_commit {
                    Span::styled(truncated, t.hint)
                } else {
                    Span::raw(truncated)
                }
            },
        );
        let line = Vec::from([message]);
        if is_empty_message {
            output.empty_commit_message(in_lanes(lanes, [Span::raw("│     ")]), line)?;
        } else {
            output.commit_message(in_lanes(lanes, [Span::raw("│     ")]), line)?;
        }
    } else {
        output.commit(
            in_lanes(lanes, [dot, Span::raw("   ")]),
            CommitLineContent {
                sha: details_line.sha,
                change_id: details_line.change_id,
                author: details_line.author,
                message: details_line.message,
                suffix: details_line
                    .suffix
                    .into_iter()
                    .chain(review_url.as_ref().into_iter().flat_map(|review_url| {
                        [
                            Span::raw(" "),
                            Span::raw("◖"),
                            Span::styled(review_url.to_owned(), t.link),
                            Span::raw("◗"),
                        ]
                    }))
                    .collect(),
            },
            commit_cli_id.clone(),
            lane.clone(),
            classification,
        )?;
    }
    if status_ctx.flags.show_files.show_files_for(commit.id) {
        match commit_changes {
            CommitChanges::Workspace(tree_changes) => {
                let max_id_width = tree_changes
                    .iter()
                    .map(|change| {
                        displayed_file_id(padded_file_id_prefix.as_deref(), &change.short_id).len()
                    })
                    .max()
                    .unwrap_or(0);

                for TreeChangeWithId { short_id, inner } in tree_changes {
                    let file_cli_id = CliId::CommittedFile {
                        committed_file: CommittedFileId {
                            commit_id: commit.id,
                            path: inner.path.clone(),
                            change_id: change_id.map(|change_id| change_id.change_id.clone()),
                        },
                        id: short_id.to_owned(),
                    };

                    let display_id = displayed_file_id(padded_file_id_prefix.as_deref(), short_id);
                    let (status, path) = tree_change_display_cli(inner);
                    output.file(
                        in_lanes(lanes, [Span::raw("│"), Span::raw("     ")]),
                        FileLineContent {
                            id: Vec::from([
                                Span::styled(display_id.clone(), t.cli_id),
                                Span::raw(
                                    " ".repeat(max_id_width.saturating_sub(display_id.len()) + 1),
                                ),
                            ]),
                            status: Vec::from([status]),
                            path: Vec::from([path]),
                        },
                        file_cli_id,
                    )?;
                }
            }
            CommitChanges::Remote(tree_changes) => {
                for change in tree_changes {
                    let (status, path) = tree_change_display_cli(change);
                    output.file(
                        in_lanes(lanes, [Span::raw("│     ")]),
                        FileLineContent {
                            id: Vec::new(),
                            status: Vec::from([status]),
                            path: Vec::from([path]),
                        },
                        commit_cli_id.clone(),
                    )?;
                }
            }
        }
    }
    Ok(())
}

trait CliDisplay {
    fn display_cli(
        &self,
        verbose: bool,
        should_truncate_for_terminal: bool,
    ) -> impl IntoIterator<Item = Span<'static>>;
}

/// The committed-file ID as displayed: its commit prefix replaced with the
/// padded change ID shown on the commit line, when one applies.
fn displayed_file_id(padded_prefix: Option<&str>, short_id: &str) -> String {
    match (padded_prefix, short_id.split_once(':')) {
        (Some(prefix), Some((_, rest))) => format!("{prefix}:{rest}"),
        _ => short_id.to_owned(),
    }
}

fn tree_change_display_cli(change: &but_core::TreeChange) -> (Span<'static>, Span<'static>) {
    let path = Span::raw(change.path.to_string());
    let mut status = status_letter(&change.status, crate::theme::get());
    status.content.to_mut().push(' ');
    (status, path)
}

impl CliDisplay for but_core::TreeChange {
    fn display_cli(
        &self,
        _verbose: bool,
        _should_truncate_for_terminal: bool,
    ) -> impl IntoIterator<Item = Span<'static>> {
        let (status, path) = tree_change_display_cli(self);
        [status, path]
    }
}

fn display_cli_commit_details(
    repo: &gix::Repository,
    short_id: ShortId,
    change_id: Option<&ChangeIdWithShortId>,
    commit: &but_workspace::ref_info::Commit,
    has_changes: bool,
    verbose: bool,
    is_paged: bool,
) -> (CommitLineContent, bool) {
    let t = crate::theme::get();
    let commit_id_short = shorten_object_id(repo, commit.id);
    let end_id = if short_id.len() >= commit_id_short.len() {
        Span::raw("")
    } else {
        Span::styled(
            commit_id_short
                .get(short_id.len()..commit_id_short.len())
                .unwrap_or("")
                .to_string(),
            t.hint,
        )
    };
    let start_id = Span::styled(short_id, t.cli_id);

    let change_id_spans = if let Some(change_id) = change_id {
        let padded = change_id.padded_short_id();
        let (id, hint) = padded.split_at(change_id.short_id.len());
        vec![
            Span::styled(id.to_string(), t.change_id),
            Span::styled(hint.to_string(), t.hint),
        ]
    } else {
        vec![]
    };

    let no_changes = if has_changes {
        None
    } else {
        Some(Span::styled("(no changes)", t.hint))
    };

    let conflicted = if commit.has_conflicts {
        Some(Span::styled("{conflicted}", t.error))
    } else {
        None
    };

    if verbose {
        // No message when verbose since it goes to the next line
        let created_at = commit.author.time;
        let formatted_time = created_at.format_or_unix(CLI_DATE);

        // When a change ID is shown it is the primary identifier; the sha is
        // demoted to a labelled note after the timestamp so the two cannot be
        // mistaken for one another.
        let (sha, sha_note) = if change_id_spans.is_empty() {
            (Vec::from_iter([start_id, end_id]), None)
        } else {
            (
                Vec::new(),
                Some(Span::styled(
                    format!(" (sha {}{})", start_id.content, end_id.content),
                    t.hint,
                )),
            )
        };

        (
            CommitLineContent {
                change_id: change_id_spans,
                sha,
                author: Vec::from_iter([Span::raw(" "), Span::raw(commit.author.name.to_string())]),
                message: Vec::new(),
                suffix: Vec::from_iter(
                    [Span::raw(" "), Span::styled(formatted_time, t.hint)]
                        .into_iter()
                        .chain(sha_note)
                        .chain(maybe_with_leading_space(no_changes, conflicted)),
                ),
            },
            false,
        )
    } else {
        let (message, is_empty_message) =
            commit_message_display_cli(&commit.message, verbose, is_paged, Span::raw);
        let message = Span::styled(format!("{}", message.content), message.style);
        (
            CommitLineContent {
                sha: if change_id_spans.is_empty() {
                    Vec::from([start_id, end_id])
                } else {
                    vec![]
                },
                change_id: change_id_spans,
                author: Vec::new(),
                message: Vec::from_iter([Span::raw(" "), message]),
                suffix: maybe_with_leading_space(no_changes, conflicted),
            },
            is_empty_message,
        )
    }
}

fn maybe_with_leading_space(
    a: Option<Span<'static>>,
    b: Option<Span<'static>>,
) -> Vec<Span<'static>> {
    fn with_leading_space(span: Span<'static>) -> Span<'static> {
        Span::styled(format!(" {}", span.content), span.style)
    }

    match (a, b) {
        (None, None) => Vec::new(),
        (None, Some(b)) => Vec::from([with_leading_space(b)]),
        (Some(a), None) => Vec::from([with_leading_space(a)]),
        (Some(a), Some(b)) => Vec::from([with_leading_space(a), with_leading_space(b)]),
    }
}

fn dim_commit_line_content(content: CommitLineContent) -> CommitLineContent {
    let sha = dim_spans(content.sha);
    let change_id = dim_spans(content.change_id);
    let mut author = dim_spans(content.author);
    let message = dim_spans(content.message);
    let mut suffix = dim_spans(content.suffix);

    if message.is_empty()
        && let (Some(last_author), Some(first_suffix)) = (author.last_mut(), suffix.first())
        && last_author.style == first_suffix.style
    {
        let first_suffix = suffix.remove(0);
        last_author.content.to_mut().push_str(&first_suffix.content);
    }

    CommitLineContent {
        sha,
        change_id,
        author,
        message,
        suffix,
    }
}

fn dim_spans(spans: Vec<Span<'static>>) -> Vec<Span<'static>> {
    let mut output: Vec<Span<'static>> = Vec::new();

    for span in spans {
        let style = span.style.add_modifier(Modifier::DIM);
        let content = span.content.into_owned();

        if let Some(last) = output.last_mut()
            && last.style == style
        {
            last.content.to_mut().push_str(&content);
        } else {
            output.push(Span::styled(content, style));
        }
    }

    output
}

/// Return the plain (uncolored, unstyled) message text.
/// First line only for inline mode, all lines joined for `verbose`.
/// `is_paged` is used to avoid truncating text when output is being piped to a pager.
/// `transform` can be used to further change the truncated text.
/// If `message` is empty, returns a styled message to indicate this.
fn commit_message_display_cli(
    message: &BString,
    verbose: bool,
    is_paged: bool,
    transform: impl FnOnce(String) -> Span<'static>,
) -> (Span<'static>, bool) {
    let message = message.to_string();
    let text = if verbose {
        message.replace('\n', " ")
    } else {
        message.lines().next().unwrap_or("").to_string()
    };

    if text.is_empty() {
        (
            Span::styled("(no commit message)", crate::theme::get().hint),
            true,
        )
    } else if is_paged {
        (Span::raw(text), false)
    } else {
        (transform(text), false)
    }
}

/// Truncate `text` to `max_width` when terminal rendering policy requires it.
fn truncate_when_needed(
    text: &str,
    max_width: usize,
    should_truncate_for_terminal: bool,
) -> String {
    if should_truncate_for_terminal {
        truncate_text(text, max_width).into_owned()
    } else {
        text.to_owned()
    }
}

impl CliDisplay for ForgeReview {
    fn display_cli(
        &self,
        verbose: bool,
        should_truncate_for_terminal: bool,
    ) -> impl IntoIterator<Item = Span<'static>> {
        let t = crate::theme::get();
        if verbose {
            Vec::from([
                Span::raw("#"),
                Span::styled(self.number.to_string(), t.important),
                Span::raw(": "),
                Span::styled(self.html_url.to_string(), t.link),
            ])
        } else {
            let trimmed: String = self
                .title
                .trim_end_matches(|c: char| !c.is_ascii() && !c.is_alphanumeric())
                .to_string();
            let title = truncate_when_needed(&trimmed, 50, should_truncate_for_terminal);
            Vec::from([
                Span::raw("#"),
                Span::styled(self.number.to_string(), t.important),
                Span::raw(": "),
                Span::raw(title),
            ])
        }
    }
}

#[derive(Clone, Debug)]
struct CiChecks(pub Vec<but_forge::CiCheck>);

impl From<&Vec<but_forge::CiCheck>> for CiChecks {
    fn from(checks: &Vec<but_forge::CiCheck>) -> Self {
        CiChecks(checks.clone())
    }
}

impl CliDisplay for CiChecks {
    fn display_cli(
        &self,
        _verbose: bool,
        _should_truncate_for_terminal: bool,
    ) -> impl IntoIterator<Item = Span<'static>> {
        let success = self
            .0
            .iter()
            .filter(|check| {
                matches!(
                    check.status,
                    but_forge::CiStatus::Complete {
                        conclusion: but_forge::CiConclusion::Success,
                        ..
                    }
                )
            })
            .count();
        let failed = self
            .0
            .iter()
            .filter(|check| {
                matches!(
                    check.status,
                    but_forge::CiStatus::Complete {
                        conclusion: but_forge::CiConclusion::Failure,
                        ..
                    }
                )
            })
            .count();
        let in_progress = self
            .0
            .iter()
            .filter(|check| {
                matches!(
                    check.status,
                    but_forge::CiStatus::InProgress | but_forge::CiStatus::Queued
                )
            })
            .count();

        if failed > 0 {
            [Span::raw(" CI: ❌")]
        } else if in_progress > 0 {
            [Span::raw(" CI: ⏳")]
        } else if success > 0 {
            [Span::raw(" CI: ✅")]
        } else {
            [Span::raw("")]
        }
    }
}

fn display_available_update(
    update: &but_update::AvailableUpdate,
    verbose: bool,
    is_agent_invocation: bool,
) -> Vec<Span<'static>> {
    let t = crate::theme::get();
    let mut spans = Vec::from([
        Span::raw("Update available: "),
        Span::styled(update.current_version.to_string(), t.hint),
        Span::raw(" → "),
        Span::styled(update.available_version.to_string(), t.attention),
    ]);

    if is_agent_invocation {
        #[cfg(feature = "packaged-but-distribution")]
        let hint = "If appropriate, you can update GitButler with the package manager now. Otherwise, ask the user whether they'd like you to update it for them.";
        #[cfg(not(feature = "packaged-but-distribution"))]
        let hint = "If available, you can run `but update install` now. Otherwise, ask the user whether they'd like you to update it for them.";

        spans.push(Span::raw(". "));
        spans.push(Span::styled(hint, t.hint));
    } else if !verbose {
        #[cfg(feature = "packaged-but-distribution")]
        let upgrade_hint = "upgrade with your package manager";
        #[cfg(not(feature = "packaged-but-distribution"))]
        let upgrade_hint = "upgrade with `but update install`";

        spans.push(Span::raw(" "));
        spans.push(Span::styled(
            format!("({upgrade_hint} or `but update suppress` to dismiss)"),
            t.hint,
        ));
    }

    if verbose && let Some(url) = &update.url {
        spans.push(Span::raw(" "));
        spans.push(Span::styled(url.to_string(), t.link));
    }

    spans
}

fn compute_branch_merge_statuses(
    ctx: &mut Context,
    perm: &mut RepoExclusive,
) -> anyhow::Result<BTreeMap<String, UpstreamBranchStatus>> {
    let preview = upstream::dry_run_integration_with_perm(
        ctx,
        <crate::args::PullUpdate as clap::ValueEnum>::value_variants(),
        perm,
    )?;
    Ok(preview
        .statuses
        .into_iter()
        .filter(|branch| {
            matches!(
                branch.identity,
                Some(but_workspace::ref_info::SegmentIdentity::Branch(_))
            )
        })
        .map(|branch| (branch.name, branch.status))
        .collect())
}

#[cfg(test)]
mod tests {
    use crate::command::legacy::status::TuiLaunchOptions;

    use super::{
        StatusRenderMode, display_available_update, truncate_when_needed, truncation_policy,
    };
    use crate::args::OutputFormat;

    fn available_update_text(is_agent_invocation: bool) -> String {
        display_available_update(
            &but_update::AvailableUpdate {
                current_version: "0.22.0".to_string(),
                available_version: "0.23.0".to_string(),
                release_notes: None,
                url: None,
            },
            false,
            is_agent_invocation,
        )
        .into_iter()
        .map(|span| span.content)
        .collect()
    }

    #[cfg(not(feature = "packaged-but-distribution"))]
    #[test]
    fn available_update_invites_agent_to_install_or_ask_user() {
        assert_eq!(
            available_update_text(true),
            "Update available: 0.22.0 → 0.23.0. If available, you can run `but update install` now. Otherwise, ask the user whether they'd like you to update it for them."
        );
    }

    #[cfg(not(feature = "packaged-but-distribution"))]
    #[test]
    fn available_update_keeps_existing_human_instructions() {
        assert_eq!(
            available_update_text(false),
            "Update available: 0.22.0 → 0.23.0 (upgrade with `but update install` or `but update suppress` to dismiss)"
        );
    }

    #[cfg(feature = "packaged-but-distribution")]
    #[test]
    fn available_update_invites_agent_to_use_package_manager_or_ask_user() {
        assert_eq!(
            available_update_text(true),
            "Update available: 0.22.0 → 0.23.0. If appropriate, you can update GitButler with the package manager now. Otherwise, ask the user whether they'd like you to update it for them."
        );
    }

    #[cfg(feature = "packaged-but-distribution")]
    #[test]
    fn available_update_keeps_existing_packaged_human_instructions() {
        assert_eq!(
            available_update_text(false),
            "Update available: 0.22.0 → 0.23.0 (upgrade with your package manager or `but update suppress` to dismiss)"
        );
    }

    #[test]
    fn truncate_when_needed_truncates_text_when_policy_requests_it() {
        assert_eq!(truncate_when_needed("hello world", 5, true), "hell…");
    }

    #[test]
    fn truncate_when_needed_keeps_text_when_policy_disables_it() {
        assert_eq!(truncate_when_needed("hello world", 5, false), "hello world");
    }

    #[test]
    fn truncate_when_needed_keeps_short_text_when_policy_requests_truncation() {
        assert_eq!(truncate_when_needed("hello", 5, true), "hello");
    }

    #[test]
    fn truncation_policy_enables_truncation_for_oneshot_unpaged() {
        assert!(truncation_policy(
            OutputFormat::Human { agent: false },
            &StatusRenderMode::Oneshot(None),
            false
        ));
    }

    #[test]
    fn truncation_policy_disables_truncation_for_oneshot_paged() {
        assert!(!truncation_policy(
            OutputFormat::Human { agent: false },
            &StatusRenderMode::Oneshot(None),
            true
        ));
    }

    #[test]
    fn truncation_policy_disables_truncation_for_agent_output() {
        assert!(!truncation_policy(
            OutputFormat::Human { agent: true },
            &StatusRenderMode::Oneshot(None),
            false
        ));
    }

    #[test]
    fn truncation_policy_disables_truncation_for_tui() {
        assert!(!truncation_policy(
            OutputFormat::Human { agent: false },
            &StatusRenderMode::Tui(TuiLaunchOptions {
                debug: false,
                ..Default::default()
            }),
            false,
        ));
        assert!(!truncation_policy(
            OutputFormat::Human { agent: false },
            &StatusRenderMode::Tui(TuiLaunchOptions {
                debug: false,
                ..Default::default()
            }),
            true,
        ));
    }
}

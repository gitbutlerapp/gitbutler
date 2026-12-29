use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    fmt::Write,
};

use anyhow::{Context as _, Result, bail};
use bstr::{BString, ByteSlice};
use but_api::legacy::modes::{
    abort_edit_and_return_to_workspace, edit_initial_index_state, enter_edit_mode, operating_mode,
};
use but_core::sync::RepoShared;
use but_ctx::Context;
use gitbutler_edit_mode::commands::changes_from_initial;
use gitbutler_operating_modes::OperatingMode;

use crate::{
    CliResult, IdMap,
    args::resolve::Subcommands,
    bad_input,
    id::{CliId, CommitId, CommitIdRef},
    theme::{self, Paint, Theme},
    utils::{
        CliOutput, CliOutputHuman, Confirm, ConfirmDefault, OutputChannel, WriteWithUtils,
        change_source::conflicted_worktree_paths, shorten_object_id,
    },
};

pub(crate) fn handle(
    ctx: &mut Context,
    out: &mut OutputChannel,
    cmd: Option<Subcommands>,
    targets: Vec<String>,
    ai: bool,
) -> CliResult<()> {
    // Conflicted uncommitted files are marked resolved; anything else is a commit.
    let conflicted_paths = if targets.is_empty() {
        BTreeSet::new()
    } else {
        conflicted_worktree_paths(&*ctx.repo.get()?)?
    };
    // Spell conflicted paths as the index does, so `./c.txt` matches `c.txt`. An exact
    // match wins, so a conflicted ` c.txt` isn't taken for `c.txt`.
    let targets: Vec<String> = targets
        .into_iter()
        .map(|target| {
            let path = but_api::resolve::normalize_path(&target);
            if !conflicted_paths.contains(&target) && conflicted_paths.contains(&path) {
                path
            } else {
                target
            }
        })
        .collect();
    let commit_id = match targets.as_slice() {
        [] => None,
        [target] if !conflicted_paths.contains(target) => Some(target.clone()),
        _ => {
            if let Some(other) = targets.iter().find(|t| !conflicted_paths.contains(*t)) {
                return Err(anyhow::anyhow!(
                    "'{other}' is not a conflicted uncommitted file; `but resolve` takes either one commit or only conflicted files (see `but status`)."
                ).into());
            }
            if ai {
                return Err(anyhow::anyhow!(
                    "Conflicted uncommitted files can only be marked as resolved: `but resolve <path>...`"
                ).into());
            }
            return out.print_cli_output(mark_worktree_conflicts_resolved(ctx, targets)?);
        }
    };
    if ai {
        if cmd.is_some() {
            return Err(anyhow::anyhow!(
                "--ai cannot be combined with a resolve subcommand. For one conflict, use `but resolve apply <path>[:<N>] --ai` instead."
            ).into());
        }
        return resolve_with_ai(ctx, out, commit_id.as_deref());
    }
    match cmd {
        Some(Subcommands::Conflicts { commit }) => {
            out.print_cli_output(list_conflicts(ctx, commit.as_deref())?)
        }
        Some(Subcommands::Apply {
            target,
            commit,
            ours,
            theirs,
            ai,
            file,
        }) => {
            let flags = ResolutionFlags {
                ours,
                theirs,
                ai,
                file,
            };
            // Lock stdin at the CLI boundary; the handler reads it only for a
            // piped mixed-content resolution.
            apply_resolutions(
                ctx,
                out,
                commit.as_deref(),
                &target,
                flags,
                std::io::stdin().lock(),
            )
        }
        Some(Subcommands::Status) => show_status(ctx, out),
        Some(Subcommands::Finish) => finish_resolution(ctx, out),
        Some(Subcommands::Cancel { force }) => cancel_resolution(ctx, out, force),
        None => {
            if let Some(commit_id_str) = commit_id {
                enter_resolution(ctx, out, &commit_id_str)
            } else {
                let mode = operating_mode(ctx)?.operating_mode;
                if matches!(mode, OperatingMode::Edit(_)) {
                    show_status(ctx, out)
                } else {
                    Ok(check_and_prompt_for_conflicts(ctx, out)?)
                }
            }
        }
    }
}

/// The paths of submodules (gitlinks) whose index entries are still conflicted, and of
/// those resolved to a single entry. Unlike files, a submodule has no conflict markers,
/// so only the index tells whether its conflict was resolved, which Git requires to commit.
fn gitlink_conflict_state(ctx: &Context) -> Result<(BTreeSet<BString>, BTreeSet<BString>)> {
    let repo = ctx.repo.get()?;
    let index = repo.index_or_empty()?;
    let (mut unresolved, mut resolved) = (BTreeSet::new(), BTreeSet::new());
    for entry in index.entries() {
        if entry.mode == gix::index::entry::Mode::COMMIT {
            let paths = if entry.stage() == gix::index::entry::Stage::Unconflicted {
                &mut resolved
            } else {
                &mut unresolved
            };
            paths.insert(entry.path(&index).to_owned());
        }
    }
    Ok((unresolved, resolved))
}

/// Mark the conflicted uncommitted files at `paths` as resolved, taking their
/// current worktree content.
fn mark_worktree_conflicts_resolved(
    ctx: &mut Context,
    paths: Vec<String>,
) -> CliResult<MarkedResolvedOutcome> {
    if matches!(operating_mode(ctx)?.operating_mode, OperatingMode::Edit(_)) {
        return Err(bad_input(
            "In resolution mode, edit the files and run `but resolve finish` instead.",
        )
        .into());
    }
    // Marking a file resolved stages it as it is, so markers left in it would be staged too.
    let with_markers: Vec<&str> = {
        let repo = ctx.repo.get()?;
        let workdir = repo.workdir().context("No workdir")?;
        paths
            .iter()
            .map(String::as_str)
            .filter(|path| {
                std::fs::read_to_string(workdir.join(path))
                    .is_ok_and(|content| has_conflict_markers(&content))
            })
            .collect()
    };
    if !with_markers.is_empty() {
        let with_markers = with_markers.join(" ");
        return Err(bad_input(format!(
            "Conflict markers are still in {with_markers}, so nothing was marked resolved"
        ))
        .hint(format!(
            "Edit {with_markers} to the wanted content, then run `but resolve {}` again",
            paths.join(" ")
        ))
        .into());
    }
    but_api::workspace::resolve_worktree_conflicts(
        ctx,
        paths.iter().map(|p| BString::from(p.as_str())).collect(),
    )?;
    Ok(MarkedResolvedOutcome { paths })
}

#[must_use]
pub(crate) struct MarkedResolvedOutcome {
    paths: Vec<String>,
}

impl CliOutputHuman for MarkedResolvedOutcome {
    fn on_human(self, out: &mut dyn WriteWithUtils, _agent: bool, t: &'static Theme) -> Result<()> {
        for path in &self.paths {
            writeln!(
                out,
                "{} {}",
                t.success.paint("✓ Marked as resolved:"),
                t.attention.paint(path)
            )?;
        }
        Ok(())
    }
}

/// The output of `but resolve <path>... --json`.
#[derive(serde::Serialize, schemars::JsonSchema)]
pub(crate) struct MarkedResolvedJson {
    /// The conflicted uncommitted files that were marked resolved.
    resolved_files: Vec<String>,
}

impl CliOutput for MarkedResolvedOutcome {
    type Json = MarkedResolvedJson;

    fn on_json(self) -> MarkedResolvedJson {
        MarkedResolvedJson {
            resolved_files: self.paths,
        }
    }
}

/// Resolve a user-provided commit identifier (CLI ID or partial SHA) to an
/// object id, along with its display ref rendered from the same map.
fn parse_commit_id(ctx: &mut Context, commit_id_str: &str) -> Result<(gix::ObjectId, String)> {
    let id_map = IdMap::legacy_new_from_context(ctx)?;

    let matches = id_map.parse_using_context(commit_id_str, ctx)?;

    if matches.is_empty() {
        bail!(
            "Commit '{commit_id_str}' not found. Try running 'but status' to see available commits."
        );
    }

    if matches.len() > 1 {
        bail!(
            "Commit ID '{commit_id_str}' is ambiguous. Please provide more characters to uniquely identify the commit."
        );
    }

    match &matches[0] {
        CliId::Commit {
            commit: CommitId { commit_id, .. },
            id: _,
        } => {
            let commit_ref = theme::Commit(CommitIdRef {
                commit_id: *commit_id,
                change_id: id_map
                    .change_id_ref(*commit_id)
                    .map(|change_id| &change_id.change_id),
            })
            .to_string();
            Ok((*commit_id, commit_ref))
        }
        _ => bail!("'{commit_id_str}' does not refer to a commit"),
    }
}

/// Whether `commit_id` is marked as conflicted, even if its trees merge cleanly now.
fn is_marked_conflicted(ctx: &Context, commit_id: gix::ObjectId) -> Result<bool> {
    let repo = ctx.repo.get()?;
    let commit = repo
        .find_commit(commit_id)
        .context("Failed to find commit")?;
    Ok(but_core::Commit::try_from(commit)?.is_conflicted())
}

fn enter_resolution(
    ctx: &mut Context,
    out: &mut OutputChannel,
    commit_id_str: &str,
) -> CliResult<()> {
    let t = theme::get();
    use gix::{prelude::ObjectIdExt as _, revision::walk::Sorting};

    ensure_not_in_resolution_mode(ctx)?;
    let (commit_gix_oid, commit_ref) = parse_commit_id(ctx, commit_id_str)?;

    if !is_marked_conflicted(ctx, commit_gix_oid)? {
        return Err(anyhow::anyhow!(
            "Commit {commit_ref} is not in a conflicted state. Only conflicted commits can be resolved."
        ).into());
    }

    // Conflicts that can't be listed can still be resolved in the worktree.
    if but_api::resolve::commit_conflicts(ctx, commit_gix_oid)
        .is_ok_and(|conflicts| conflicts.files.is_empty() && conflicts.manual.is_empty())
    {
        ensure_commits_can_be_rewritten(ctx)?;
        return resolve_hunks(ctx, out, commit_gix_oid, Vec::new());
    }

    if crate::utils::in_single_branch_mode(ctx)? {
        return unsupported_in_single_branch_mode_error(out, commit_id_str);
    }

    let repo = ctx.repo.get()?;
    let stacks = crate::legacy::workspace::applied_stacks(ctx)?;
    let mut found_stack_id = None;
    'outer: for stack in &stacks {
        // TODO(ctx): use `ws` for that.
        // TODO(perf): This is likely to walk the whole graph.
        for head in &stack.branches {
            let traversal = head
                .tip
                .attach(&repo)
                .ancestors()
                .sorting(Sorting::BreadthFirst)
                .all()?;

            for info in traversal {
                let info = info?;
                if info.id == commit_gix_oid {
                    found_stack_id = stack.id;
                    break 'outer;
                }
            }
        }
    }

    let Some(stack_id) = found_stack_id else {
        return Err(bad_input(format!(
            "Commit {commit_ref} can't be checked out for resolution because it is not on a branch applied to the workspace."
        ))
        .hint(format!(
            "Run `but resolve conflicts {commit_id_str}`, then `but resolve apply <path>:<N> --commit {commit_id_str}`. Deletions, renames and binary files can't be resolved this way"
        ))
        .into());
    };

    drop(repo);

    enter_edit_mode(ctx, commit_gix_oid, stack_id).context("Failed to enter edit mode")?;

    if let Some(out) = out.for_human() {
        writeln!(
            out,
            "{} {}",
            t.important.paint("Checking out conflicted commit"),
            commit_ref
        )?;
    }

    show_status(ctx, out)
}

fn show_status(ctx: &mut Context, out: &mut OutputChannel) -> CliResult<()> {
    show_status_impl(ctx, out, true)
}

/// Show resolve status without prompting, for use by `but status`.
pub(crate) fn show_resolve_status(ctx: &mut Context, out: &mut OutputChannel) -> CliResult<()> {
    show_status_impl(ctx, out, false)
}

fn show_status_impl(
    ctx: &mut Context,
    out: &mut OutputChannel,
    prompt_to_finalize: bool,
) -> CliResult<()> {
    let t = theme::get();
    let mode = operating_mode(ctx)?.operating_mode;
    if !matches!(mode, OperatingMode::Edit(_)) {
        return out.print_cli_output(WorkflowHelpOutcome);
    }

    // The resolution state is the command's result, so it goes to stdout for human
    // and agent output alike; only the finalize prompt below is terminal-gated.
    if let Some(human_out) = out.for_human() {
        writeln!(
            human_out,
            "{}\n - resolve all conflicts \n - finalize with {} \n - OR cancel with {}\n",
            t.important
                .paint("You are currently in conflict resolution mode."),
            t.success.paint("but resolve finish"),
            t.error.paint("but resolve cancel")
        )?;
    }

    let all_resolved = show_conflicted_files(ctx, out)?;

    if all_resolved && prompt_to_finalize {
        if let Some(human_out) = out.for_human() {
            writeln!(human_out)?;
            writeln!(
                human_out,
                "{}",
                t.success.paint("All conflicts have been resolved!")
            )?;
        }

        let mut progress = out.progress_channel();
        let should_finalize = if let Some(mut inout) = out.prepare_for_terminal_input() {
            if inout.confirm("Finalize the resolution now?", ConfirmDefault::Yes)? == Confirm::Yes {
                writeln!(progress)?;
                true
            } else {
                writeln!(
                    progress,
                    "Resolution not finalized. Run {} when ready.",
                    t.success.paint("but resolve finish")
                )?;
                false
            }
        } else {
            false
        };

        if should_finalize {
            return finish_resolution(ctx, out);
        }
    }

    Ok(())
}

fn show_conflicted_files(ctx: &mut Context, out: &mut OutputChannel) -> CliResult<bool> {
    let conflicted_files =
        edit_initial_index_state(ctx).context("Failed to get conflicted files")?;

    let initially_conflicted: Vec<_> = conflicted_files
        .iter()
        .filter(|(_, conflict)| conflict.is_some())
        .collect();
    let (mut unresolved_gitlinks, resolved_gitlinks) = gitlink_conflict_state(ctx)?;

    let repo = ctx.repo.get()?;
    let repo_path = repo.workdir().context("No workdir")?;
    let mut still_conflicted = Vec::new();
    let mut resolved = Vec::new();

    // Contents are only needed to print conflict regions in human output;
    // JSON output keeps just the paths.
    let keep_content = !out.is_json();
    for (change, _) in &initially_conflicted {
        let path = change.path.as_bstr();
        let file_path = repo_path.join(path.to_str_lossy().as_ref());
        if unresolved_gitlinks.remove(path) {
            still_conflicted.push((path.to_owned(), None));
        } else if resolved_gitlinks.contains(path) {
            resolved.push(change);
        } else if file_path.exists() {
            match std::fs::read_to_string(&file_path) {
                Ok(content) => {
                    if has_conflict_markers(&content) {
                        still_conflicted.push((path.to_owned(), keep_content.then_some(content)));
                    } else {
                        resolved.push(change);
                    }
                }
                Err(_) => {
                    // If we can't read the file, consider it still conflicted
                    still_conflicted.push((path.to_owned(), None));
                }
            }
        } else {
            // If file doesn't exist, it was deleted - consider it resolved
            resolved.push(change);
        }
    }
    // Report every submodule conflict finish refuses on, even one not conflicted initially.
    still_conflicted.extend(unresolved_gitlinks.into_iter().map(|path| (path, None)));

    let all_resolved = still_conflicted.is_empty();

    // The conflicted/resolved listing is the command's result, shown to humans and agents alike.
    out.print_cli_output(ConflictedFilesOutcome {
        still_conflicted,
        resolved: resolved
            .iter()
            .map(|change| change.path.to_str_lossy().into_owned())
            .collect(),
    })?;

    Ok(all_resolved)
}

#[must_use]
pub(crate) struct ConflictedFilesOutcome {
    /// Each file still conflicted, with its content when there are conflict regions to show.
    still_conflicted: Vec<(BString, Option<String>)>,
    resolved: Vec<String>,
}

impl CliOutputHuman for ConflictedFilesOutcome {
    fn on_human(
        self,
        human_out: &mut dyn WriteWithUtils,
        _agent: bool,
        t: &'static Theme,
    ) -> Result<()> {
        let Self {
            still_conflicted,
            resolved,
        } = self;
        let all_resolved = still_conflicted.is_empty();
        if all_resolved {
            writeln!(
                human_out,
                "{}",
                t.success.paint("No conflicted files remaining!")
            )?;
        } else {
            writeln!(
                human_out,
                "{}:",
                t.attention.paint("Conflicted files remaining")
            )?;
            for (path, content) in &still_conflicted {
                writeln!(
                    human_out,
                    "  {} {}",
                    t.sym().error,
                    t.attention.paint(path.to_str_lossy())
                )?;
                if let Some(content) = content {
                    write_conflict_regions(human_out, content)?;
                }
            }
        }
        if !resolved.is_empty() {
            if !all_resolved {
                writeln!(human_out)?;
            }
            writeln!(human_out, "{} resolved:", t.success.paint("Files"))?;
            for path in &resolved {
                writeln!(human_out, "  {} {}", t.sym().success, t.success.paint(path))?;
            }
        }
        Ok(())
    }
}

/// The conflicted and resolved files of the commit in resolution mode.
#[derive(serde::Serialize, schemars::JsonSchema)]
pub(crate) struct ConflictedFilesJson {
    /// The files that still have conflicts.
    conflicted_files: Vec<String>,
    /// The files that are resolved.
    resolved_files: Vec<String>,
    /// The number of files that still have conflicts.
    conflicted_count: usize,
    /// The number of resolved files.
    resolved_count: usize,
    /// Whether no conflicted files remain.
    all_resolved: bool,
}

impl CliOutput for ConflictedFilesOutcome {
    type Json = ConflictedFilesJson;

    fn on_json(self) -> ConflictedFilesJson {
        let ConflictedFilesOutcome {
            still_conflicted,
            resolved,
        } = self;
        let conflicted_files: Vec<String> = still_conflicted
            .iter()
            .map(|(path, _)| path.to_str_lossy().to_string())
            .collect();
        let (conflicted_count, resolved_count) = (conflicted_files.len(), resolved.len());
        ConflictedFilesJson {
            conflicted_files,
            resolved_files: resolved,
            conflicted_count,
            resolved_count,
            all_resolved: conflicted_count == 0,
        }
    }
}

/// Matches the logic from the GUI's looksConflicted() function
fn has_conflict_markers(content: &str) -> bool {
    content.lines().any(|line| line.starts_with("<<<<<<<"))
}

/// Print the conflict-marker regions of a conflicted file with line numbers,
/// so resolving does not require a separate read of the file. Large conflicts
/// are summarized as line ranges instead of quoted in full.
fn write_conflict_regions<W: std::fmt::Write + ?Sized>(
    out: &mut W,
    content: &str,
) -> std::fmt::Result {
    const MAX_QUOTED_LINES: usize = 60;
    let t = theme::get();
    let lines: Vec<&str> = content.lines().collect();

    let mut regions: Vec<(usize, usize)> = Vec::new();
    let mut start = None;
    for (index, line) in lines.iter().enumerate() {
        if line.starts_with("<<<<<<<") && start.is_none() {
            start = Some(index);
        } else if line.starts_with(">>>>>>>")
            && let Some(from) = start.take()
        {
            regions.push((from, index));
        }
    }
    // A start marker whose closing marker was lost (e.g. to a partial manual
    // edit) still deserves line numbers; treat it as running to end of file.
    if let Some(from) = start {
        regions.push((from, lines.len().saturating_sub(1)));
    }

    let quoted_lines: usize = regions.iter().map(|(from, to)| to - from + 1).sum();
    if quoted_lines > MAX_QUOTED_LINES {
        let ranges = regions
            .iter()
            .map(|(from, to)| format!("{}-{}", from + 1, to + 1))
            .collect::<Vec<_>>()
            .join(", ");
        writeln!(
            out,
            "      {}",
            t.hint.paint(format!("conflicts at lines {ranges}"))
        )?;
        return Ok(());
    }

    for (from, to) in regions {
        for (index, line) in lines.iter().enumerate().take(to + 1).skip(from) {
            // The file content comes from the repository and is untrusted;
            // strip control characters so it cannot inject terminal escapes.
            writeln!(out, "    {:>4}│{}", index + 1, sanitize_terminal_text(line))?;
        }
    }
    Ok(())
}

fn finish_resolution(ctx: &mut Context, out: &mut OutputChannel) -> CliResult<()> {
    let t = theme::get();
    let mode = operating_mode(ctx)?.operating_mode;
    if !matches!(mode, OperatingMode::Edit(_)) {
        return out.print_cli_output(WorkflowHelpOutcome);
    }

    // Capture conflicted commits BEFORE the rebase
    let conflicts_before = find_conflicted_commits(ctx)?;

    // Hold the lock from the submodule check through the save, so no other
    // operation can bring a conflict back in between.
    let mut guard = ctx.exclusive_worktree_access();
    let (unresolved_gitlinks, _) = gitlink_conflict_state(ctx)?;
    if !unresolved_gitlinks.is_empty() {
        let paths: Vec<_> = unresolved_gitlinks
            .iter()
            .map(|p| format!("{p:?}"))
            .collect();
        return Err(anyhow::anyhow!(
            "Unresolved submodule conflicts: {}\nPut the wanted submodule commit or file at each path and run `git add -- <path>`, remove it with `git rm -- <path>`, or discard the resolution with `but resolve cancel --force`.",
            paths.join(", ")
        ).into());
    }

    // Note files that still contain conflict markers, so the finish output can
    // answer the "did I leave markers behind?" question without a re-scan.
    // The scan may false-positive on legitimate content, so it warns rather
    // than refusing to finalize.
    let files_with_markers = files_with_conflict_markers(ctx, guard.read_permission())?;

    gitbutler_edit_mode::commands::save_and_return_to_workspace(ctx, guard.write_permission())
        .context("Failed to save resolution and return to workspace")?;
    drop(guard);

    if let Some(human_out) = out.for_human() {
        writeln!(
            human_out,
            "{}",
            t.success
                .paint("✓ Conflict resolution finalized successfully!")
        )?;
        writeln!(
            human_out,
            "The commit has been updated with your resolved changes."
        )?;
        if files_with_markers.is_empty() {
            writeln!(
                human_out,
                "{}",
                t.success
                    .paint("No conflict markers remain in the resolved files.")
            )?;
        } else {
            for path in &files_with_markers {
                writeln!(
                    human_out,
                    "{} {} still contains conflict markers — resolve it again if that was not intentional",
                    t.sym().error,
                    t.attention.paint(sanitize_terminal_text(path))
                )?;
            }
        }

        let uncommitted = uncommitted_worktree_paths(ctx);
        match uncommitted {
            Ok(paths) if paths.is_empty() => {
                writeln!(human_out, "Workspace restored; no uncommitted changes.")?;
            }
            Ok(paths) => {
                writeln!(
                    human_out,
                    "Workspace restored; uncommitted changes intact: {}",
                    paths.join(", ")
                )?;
            }
            Err(_) => {}
        }
    }

    // Report the complete remaining resolution state. Descendant commits that
    // were already conflicted before this resolution are just as actionable as
    // conflicts introduced by the rebase.
    report_conflicts_after_rebase(ctx, out, conflicts_before)?;

    Ok(())
}

/// Paths of initially-conflicted files that still contain conflict markers in
/// the edit-mode worktree.
fn files_with_conflict_markers(ctx: &Context, perm: &RepoShared) -> Result<Vec<String>> {
    let conflicted_files = gitbutler_edit_mode::commands::starting_index_state(ctx, perm)?;
    let repo = ctx.repo.get()?;
    let repo_path = repo.workdir().context("No workdir")?;

    Ok(conflicted_files
        .iter()
        .filter(|(_, conflict)| conflict.is_some())
        .filter_map(|(change, _)| {
            let path = change.path.to_str_lossy().to_string();
            let content = std::fs::read_to_string(repo_path.join(&path)).ok()?;
            has_conflict_markers(&content).then_some(path)
        })
        .collect())
}

/// Paths with uncommitted worktree changes, for the finish summary. Sorted
/// for stable output, sanitized because paths come from the repository.
fn uncommitted_worktree_paths(ctx: &mut Context) -> Result<Vec<String>> {
    let repo = ctx.repo.get()?;
    let changes = but_core::diff::worktree_changes(&repo)?;
    let mut paths: Vec<String> = changes
        .changes
        .iter()
        .map(|change| sanitize_terminal_text(&change.path.to_str_lossy()))
        .collect();
    paths.sort();
    Ok(paths)
}

fn cancel_resolution(ctx: &mut Context, out: &mut OutputChannel, force: bool) -> CliResult<()> {
    let mode = operating_mode(ctx)?.operating_mode;
    if !matches!(mode, OperatingMode::Edit(_)) {
        return out.print_cli_output(WorkflowHelpOutcome);
    }

    if !force && {
        let guard = ctx.shared_worktree_access();
        !changes_from_initial(ctx, guard.read_permission())?.is_empty()
    } {
        return Err(anyhow::anyhow!(
            "There are changes that differ from the original commit you were editing. Canceling will drop those changes.\n\nIf you want to go through with this, please re-run with `--force`.\n\nIf you want to keep the changes you have made, consider finishing the resolution and then moving the changes with `but squash`."
        ).into());
    }

    abort_edit_and_return_to_workspace(ctx, force)
        .context("Failed to cancel resolution and return to workspace")?;

    out.print_cli_output(ResolutionCancelledOutcome)
}

/// `but resolve cancel` left resolution mode and discarded its changes.
#[must_use]
pub(crate) struct ResolutionCancelledOutcome;

impl CliOutputHuman for ResolutionCancelledOutcome {
    fn on_human(self, out: &mut dyn WriteWithUtils, _agent: bool, t: &'static Theme) -> Result<()> {
        writeln!(
            out,
            "{}",
            t.attention.paint("Conflict resolution cancelled.")
        )?;
        writeln!(
            out,
            "All changes made during resolution have been discarded."
        )?;
        Ok(())
    }
}

/// The output of `but resolve cancel --json`.
#[derive(serde::Serialize, schemars::JsonSchema)]
pub(crate) struct ResolutionCancelledJson {
    /// Always true.
    cancelled: bool,
}

impl CliOutput for ResolutionCancelledOutcome {
    type Json = ResolutionCancelledJson;

    fn on_json(self) -> ResolutionCancelledJson {
        ResolutionCancelledJson { cancelled: true }
    }
}

/// Where a conflicted-commit target resolved to, with enough context to tell
/// the user what scope they are working in.
pub(crate) struct ConflictTarget {
    commit_oid: gix::ObjectId,
    /// The branch the commit sits on, if it is a known conflicted commit.
    branch: Option<String>,
    /// Conflicted commits elsewhere in the workspace (other ids than the target).
    other_conflicted: usize,
}

/// Resolve `target` — a commit id, a CLI id, or a branch name (meaning that
/// branch's oldest conflicted commit) — or default to the oldest conflicted
/// commit of the first conflicted branch. `Ok(Err(message))` means nothing is
/// conflicted in that scope (the named branch, or the whole workspace), and
/// `message` says so.
fn target_conflicted_commit(
    ctx: &mut Context,
    target: Option<&str>,
) -> Result<Result<ConflictTarget, String>> {
    let conflicts_by_branch = find_conflicted_commits(ctx)?;
    let commit_oid = match target {
        // An exact conflicted-branch name scopes to that branch.
        Some(target) if conflicts_by_branch.contains_key(target) => {
            conflicts_by_branch[target][0].commit_oid
        }
        Some(target) => match parse_commit_or_branch(ctx, target)? {
            CommitOrBranch::Commit(commit_oid) => commit_oid,
            CommitOrBranch::Branch(name) => match conflicts_by_branch.get(&name) {
                Some(commits) => commits[0].commit_oid,
                None => return Ok(Err(format!("Branch \"{name}\" has no conflicted commits."))),
            },
        },
        None => match unique_conflict_queue(&conflicts_by_branch).first() {
            Some(commit) => commit.commit_oid,
            None => return Ok(Err("No conflicted commits found.".to_owned())),
        },
    };

    let branch = conflicts_by_branch
        .iter()
        .find(|(_, commits)| commits.iter().any(|commit| commit.commit_oid == commit_oid))
        .map(|(branch, _)| branch.clone());
    let other_conflicted = conflicts_by_branch
        .values()
        .flatten()
        .filter(|commit| commit.commit_oid != commit_oid)
        .map(|commit| commit.commit_oid)
        .collect::<HashSet<_>>()
        .len();
    Ok(Ok(ConflictTarget {
        commit_oid,
        branch,
        other_conflicted,
    }))
}

enum CommitOrBranch {
    Commit(gix::ObjectId),
    Branch(String),
}

fn parse_commit_or_branch(ctx: &mut Context, target: &str) -> Result<CommitOrBranch> {
    let id_map = IdMap::legacy_new_from_context(ctx)?;
    let matches = id_map.parse_using_context(target, ctx)?;
    match matches.as_slice() {
        [] => bail!(
            "\"{target}\" is neither a commit nor a branch. Try running 'but status' to see what is available."
        ),
        [CliId::Commit { commit, .. }] => Ok(CommitOrBranch::Commit(commit.commit_id)),
        [CliId::Branch(branch)] => Ok(CommitOrBranch::Branch(branch.name.clone())),
        [_] => bail!("\"{target}\" does not refer to a commit or a branch"),
        _ => bail!(
            "\"{target}\" is ambiguous. Please provide more characters to uniquely identify it."
        ),
    }
}

/// List the conflicts of a conflicted commit without entering resolution mode.
fn list_conflicts(ctx: &mut Context, commit: Option<&str>) -> Result<ListConflictsOutcome> {
    let target = match target_conflicted_commit(ctx, commit)? {
        Ok(target) => target,
        Err(nothing_conflicted) => {
            return Ok(ListConflictsOutcome::NothingConflicted {
                message: nothing_conflicted,
            });
        }
    };

    let conflicts = but_api::resolve::commit_conflicts(ctx, target.commit_oid)?;
    let short_id = shorten_object_id(&*ctx.repo.get()?, target.commit_oid);
    if !is_marked_conflicted(ctx, target.commit_oid)? {
        return Ok(ListConflictsOutcome::NotConflicted {
            commit_id: target.commit_oid,
            short_id,
        });
    }

    // With several conflicted commits, a bare `apply` targets the default
    // commit, not necessarily the one listed here — pin it in the hint.
    // It can't find a commit that is on no branch at all.
    // Name the commit as the caller did; without a target, the default is its
    // branch's oldest conflicted commit, which is what the branch name selects.
    let commit_flag = match commit.or(target.branch.as_deref()) {
        Some(commit_ref) if target.other_conflicted > 0 || target.branch.is_none() => {
            format!(" --commit {commit_ref}")
        }
        _ => String::new(),
    };
    Ok(ListConflictsOutcome::Conflicts {
        target,
        conflicts,
        short_id,
        commit_flag,
    })
}

#[must_use]
pub(crate) enum ListConflictsOutcome {
    NothingConflicted {
        message: String,
    },
    NotConflicted {
        commit_id: gix::ObjectId,
        short_id: String,
    },
    Conflicts {
        target: ConflictTarget,
        conflicts: but_api::resolve::CommitConflicts,
        short_id: String,
        /// The `--commit` argument that pins `but resolve apply` to this commit, if needed.
        commit_flag: String,
    },
}

impl CliOutputHuman for ListConflictsOutcome {
    fn on_human(
        self,
        human_out: &mut dyn WriteWithUtils,
        _agent: bool,
        t: &'static Theme,
    ) -> Result<()> {
        let (target, conflicts, short_id, commit_flag) = match self {
            ListConflictsOutcome::NothingConflicted { message } => {
                writeln!(human_out, "{}", t.success.paint(message))?;
                return Ok(());
            }
            ListConflictsOutcome::NotConflicted {
                commit_id: _,
                short_id,
            } => {
                writeln!(
                    human_out,
                    "{} {} {}",
                    t.important.paint("Commit"),
                    t.commit_id.paint(short_id),
                    t.success.paint("is not conflicted.")
                )?;
                return Ok(());
            }
            ListConflictsOutcome::Conflicts {
                target,
                conflicts,
                short_id,
                commit_flag,
            } => (target, conflicts, short_id, commit_flag),
        };
        if conflicts.files.is_empty() && conflicts.manual.is_empty() {
            writeln!(
                human_out,
                "{} {} {}",
                t.important.paint("Commit"),
                t.commit_id.paint(&short_id),
                t.success.paint("merges cleanly now.")
            )?;
            writeln!(
                human_out,
                "{}",
                t.hint.paint(format!(
                    "Run `but resolve {short_id}` to make it a normal commit with the changes of both sides.\n\
                     {CHECK_LINES_HINT}"
                ))
            )?;
            return Ok(());
        }
        writeln!(
            human_out,
            "{} {}{}",
            t.important.paint("Conflicts in commit"),
            t.commit_id.paint(&short_id),
            target
                .branch
                .as_deref()
                .map(|branch| format!(
                    "{} {}",
                    t.important.paint(" on branch"),
                    t.local_branch.paint(branch)
                ))
                .unwrap_or_default()
        )?;
        for file in &conflicts.files {
            writeln!(human_out)?;
            writeln!(human_out, "{}", t.attention.paint(&file.path))?;
            let total = file.hunks.len();
            for (index, hunk) in file.hunks.iter().enumerate() {
                writeln!(
                    human_out,
                    "{}",
                    t.important
                        .paint(format!("── conflict {} of {total}", index + 1))
                )?;
                writeln!(human_out, "{}", t.hint.paint("<<< ours (new base)"))?;
                writeln!(human_out, "{}", hunk.ours)?;
                if let Some(base) = &hunk.base {
                    writeln!(human_out, "{}", t.hint.paint("||| base"))?;
                    writeln!(human_out, "{base}")?;
                }
                writeln!(human_out, "{}", t.hint.paint(">>> theirs (this commit)"))?;
                writeln!(human_out, "{}", hunk.theirs)?;
            }
        }
        for file in &conflicts.manual {
            writeln!(human_out)?;
            writeln!(human_out, "{}", t.attention.paint(&file.path))?;
            writeln!(
                human_out,
                "{}",
                t.hint.paint(format!(
                    "Can only be resolved in edit mode (`but resolve <commit>`): {}",
                    file.reason
                ))
            )?;
        }
        writeln!(human_out)?;
        if target.other_conflicted > 0 {
            writeln!(
                human_out,
                "{}",
                t.attention.paint(format!(
                    "{} other conflicted commit{} exist{} — scope with `but resolve conflicts <branch>`.",
                    target.other_conflicted,
                    if target.other_conflicted == 1 { "" } else { "s" },
                    if target.other_conflicted == 1 { "s" } else { "" },
                ))
            )?;
        }
        // With several conflicted commits, a bare `apply` targets the default
        // commit, not necessarily the one listed here — pin it in the hint.
        // It can't find a commit that is on no branch at all.
        // Name the commit as the caller did; without a target, the default is its
        // branch's oldest conflicted commit, which is what the branch name selects.
        writeln!(
            human_out,
            "{}",
            t.hint.paint(format!(
                "Resolve with `but resolve apply <path>[:<N>]{commit_flag} --ours|--theirs` or pipe mixed content into `but resolve apply <path>:<N>{commit_flag}`. `but resolve --ai` resolves everything at once."
            ))
        )?;
        Ok(())
    }
}

/// The output of `but resolve conflicts --json`.
#[derive(serde::Serialize, schemars::JsonSchema)]
#[serde(untagged)]
pub(crate) enum ListConflictsJson {
    /// No commit in the workspace is conflicted.
    NothingConflicted {
        /// Always null.
        commit_id: (),
        /// Always empty.
        files: Vec<but_api::resolve::ConflictedFile>,
    },
    /// The requested commit is not conflicted.
    NotConflicted {
        /// The full hash of the commit.
        commit_id: String,
        /// Always empty.
        files: Vec<but_api::resolve::ConflictedFile>,
        /// Always empty.
        manual: Vec<but_api::resolve::ManualConflict>,
    },
    /// The conflicts of a conflicted commit. `files` and `manual` are both empty if it merges
    /// cleanly now, and `but resolve <commit>` makes it a normal commit.
    Conflicts {
        /// The full hash of the conflicted commit.
        commit_id: String,
        /// The branch the commit is on, null when it is on none.
        branch: Option<String>,
        /// The conflicted files that `but resolve apply` can resolve, sorted by path.
        files: Vec<but_api::resolve::ConflictedFile>,
        /// The conflicted files that can only be resolved in resolution mode.
        manual: Vec<but_api::resolve::ManualConflict>,
    },
}

impl CliOutput for ListConflictsOutcome {
    type Json = ListConflictsJson;

    fn on_json(self) -> ListConflictsJson {
        match self {
            ListConflictsOutcome::NothingConflicted { message: _ } => {
                ListConflictsJson::NothingConflicted {
                    commit_id: (),
                    files: Vec::new(),
                }
            }
            ListConflictsOutcome::NotConflicted {
                commit_id,
                short_id: _,
            } => ListConflictsJson::NotConflicted {
                commit_id: commit_id.to_string(),
                files: Vec::new(),
                manual: Vec::new(),
            },
            ListConflictsOutcome::Conflicts {
                target,
                conflicts,
                short_id: _,
                commit_flag: _,
            } => ListConflictsJson::Conflicts {
                commit_id: conflicts.commit_id.to_string(),
                branch: target.branch,
                files: conflicts.files,
                manual: conflicts.manual,
            },
        }
    }
}

/// How `but resolve apply` was asked to resolve, straight from the CLI flags.
struct ResolutionFlags {
    ours: bool,
    theirs: bool,
    ai: bool,
    file: Option<std::path::PathBuf>,
}

fn ensure_not_in_resolution_mode(ctx: &mut Context) -> CliResult<()> {
    let mode = operating_mode(ctx)?.operating_mode;
    if matches!(mode, OperatingMode::Edit(_)) {
        return Err(bad_input(
            "You are in conflict resolution mode. Finish with `but resolve finish` or cancel with `but resolve cancel` first.",
        )
        .into());
    }
    Ok(())
}

fn ensure_commits_can_be_rewritten(ctx: &mut Context) -> CliResult<()> {
    ensure_not_in_resolution_mode(ctx)?;
    // Rewriting a commit checks out its new tree, which Git refuses while the index holds
    // conflicts, which can't be resolved here because no commit holds them.
    let uncommitted = conflicted_worktree_paths(&*ctx.repo.get()?)?;
    if !uncommitted.is_empty() {
        let paths = uncommitted.into_iter().collect::<Vec<_>>().join(" ");
        return Err(bad_input(format!(
            "Can't rewrite commits while uncommitted files are conflicted: {paths}"
        ))
        .hint(format!(
            "Edit them to the wanted content, then run `but resolve {paths}`"
        ))
        .into());
    }
    Ok(())
}

fn apply_resolutions(
    ctx: &mut Context,
    out: &mut OutputChannel,
    commit: Option<&str>,
    target: &str,
    flags: ResolutionFlags,
    mut read: impl std::io::Read,
) -> CliResult<()> {
    use but_api::resolve::{HunkResolution, ResolutionSpec, normalize_path};

    let ResolutionFlags {
        ours,
        theirs,
        ai,
        file,
    } = flags;

    ensure_commits_can_be_rewritten(ctx)?;
    let conflict_target = match target_conflicted_commit(ctx, commit)? {
        Ok(target) => target,
        Err(nothing_conflicted) => {
            return Err(bad_input(nothing_conflicted)
                .hint("Run `but status` to see which commits are conflicted")
                .into());
        }
    };
    let commit_oid = conflict_target.commit_oid;

    // Split a trailing `:<number>` off the target; everything else is the path.
    let (path, hunk) = match target.rsplit_once(':') {
        Some((path, number))
            if !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit()) =>
        {
            (path, Some(number.parse::<usize>()?))
        }
        _ => (target, None),
    };

    let resolution = if ours {
        HunkResolution::Ours
    } else if theirs {
        HunkResolution::Theirs
    } else if ai {
        HunkResolution::Ai
    } else {
        let content = match &file {
            // `-` reads stdin, as with `but commit -F -`.
            Some(file) if file.as_os_str() != "-" => std::fs::read_to_string(file)
                .map_err(|err| bad_input(format!("Failed to read {}: {err}", file.display())))?,
            None if out.can_prompt() => {
                return Err(bad_input(
                    "Provide the replacement content via --file or stdin, or take a side with --ours/--theirs/--ai.",
                )
                .into());
            }
            _ => {
                let mut content = String::new();
                std::io::Read::read_to_string(&mut read, &mut content)?;
                if content.is_empty() {
                    return Err(bad_input(
                        "stdin was empty. To intentionally delete the conflicted region, pass --file with an empty file.",
                    )
                    .into());
                }
                content
            }
        };
        HunkResolution::Content(content)
    };

    let conflicts = but_api::resolve::commit_conflicts(ctx, commit_oid)?;
    let short_id = shorten_object_id(&*ctx.repo.get()?, commit_oid);
    if conflicts.files.is_empty() && conflicts.manual.is_empty() {
        if !is_marked_conflicted(ctx, commit_oid)? {
            return Err(bad_input(format!("Commit {commit_oid} is not conflicted.")).into());
        }
        return Err(bad_input(format!(
            "Commit {short_id} merges cleanly now, so there is no conflict to apply this to"
        ))
        .hint(format!(
            "Run `but resolve {short_id}` to make it a normal commit"
        ))
        .into());
    }
    // Match with the same normalization the API applies, so spellings
    // it would accept (`./`, backslashes, duplicate slashes) resolve.
    let lookup = normalize_path(path);
    if let Some(manual) = conflicts
        .manual
        .iter()
        .find(|file| normalize_path(&file.path) == lookup)
    {
        return Err(bad_input(format!(
            "\"{path}\" cannot be resolved this way: {} Resolve this commit in edit mode instead.",
            manual.reason
        ))
        .into());
    }
    // Name the commit as the caller did; without `--commit`, the target is its branch's
    // oldest conflicted commit, which is what the branch name selects.
    let commit_ref = commit
        .or(conflict_target.branch.as_deref())
        .unwrap_or(&short_id);
    let Some(file) = conflicts
        .files
        .iter()
        .find(|conflicted| normalize_path(&conflicted.path) == lookup)
    else {
        let on_branch = conflict_target
            .branch
            .as_deref()
            .map(|branch| format!(" on branch {branch}"))
            .unwrap_or_default();
        let conflicted = conflicts
            .files
            .iter()
            .map(|file| file.path.as_str())
            .chain(conflicts.manual.iter().map(|file| file.path.as_str()))
            .collect::<Vec<_>>()
            .join(", ");
        let mut hint = format!("Run `but resolve conflicts {commit_ref}` to see what is left");
        if conflict_target.other_conflicted > 0 {
            hint.push_str(", or pass `--commit <branch>` to target another conflicted commit");
        }
        return Err(bad_input(format!(
            "\"{path}\" is not conflicted in commit {short_id}{on_branch}, which still has conflicts in: {conflicted}"
        ))
        .hint(hint)
        .into());
    };

    // Expand a bare path into explicit per-hunk specs.
    let total_hunks = file.hunks.len();
    let hunks: Vec<usize> = match (hunk, &resolution) {
        (Some(hunk), _) if (1..=total_hunks).contains(&hunk) => vec![hunk],
        (Some(hunk), _) => {
            return Err(bad_input(format!(
                "\"{path}\" has {total_hunks} conflict{}, but conflict {hunk} was addressed",
                if total_hunks == 1 { "" } else { "s" }
            ))
            .hint(format!(
                "Conflicts are renumbered after each apply; run `but resolve conflicts {commit_ref}` to see the current numbers"
            ))
            .into());
        }
        (None, HunkResolution::Ours | HunkResolution::Theirs | HunkResolution::Ai) => {
            (1..=total_hunks).collect()
        }
        (None, HunkResolution::Content(_)) if total_hunks == 1 => vec![1],
        (None, HunkResolution::Content(_)) => {
            return Err(bad_input(format!(
                "\"{path}\" has {total_hunks} conflicts; content applies to one at a time, use \"{path}:<N>\"."
            ))
            .into());
        }
    };
    let specs = hunks
        .into_iter()
        .map(|hunk| ResolutionSpec {
            path: path.to_owned(),
            hunk,
            resolution: resolution.clone(),
        })
        .collect();
    resolve_hunks(ctx, out, commit_oid, specs)
}

/// Apply `specs`, which are all for one file. Without any, `commit_oid` must merge cleanly now.
fn resolve_hunks(
    ctx: &mut Context,
    out: &mut OutputChannel,
    commit_oid: gix::ObjectId,
    specs: Vec<but_api::resolve::ResolutionSpec>,
) -> CliResult<()> {
    let path = specs.first().map(|spec| spec.path.clone());
    let result = but_api::resolve::resolve_commit_conflict_hunks(ctx, commit_oid, specs)?;
    let (old_short_id, new_short_id) = {
        let repo = ctx.repo.get()?;
        (
            shorten_object_id(&repo, result.commit_id),
            shorten_object_id(&repo, result.new_commit),
        )
    };
    // Only the human output mentions other conflicted commits.
    let other_commits_conflicted = !out.is_json()
        && result.remaining.is_empty()
        && result.manual.is_empty()
        && oldest_conflicted_commit(ctx)?.is_some();
    out.print_cli_output(ApplyResolutionsOutcome {
        path,
        result,
        old_short_id,
        new_short_id,
        other_commits_conflicted,
    })
}

/// For a commit that merges cleanly now, as that can keep the lines of both sides.
const CHECK_LINES_HINT: &str =
    "If you moved or discarded a commit below it, check that its lines didn't come back.";

#[must_use]
pub(crate) struct ApplyResolutionsOutcome {
    /// The file whose conflicts were resolved. `None` if the commit had none left.
    path: Option<String>,
    result: but_api::resolve::HunkResolutionResult,
    old_short_id: String,
    new_short_id: String,
    /// Whether the resolution left this commit clean while other commits stay conflicted.
    other_commits_conflicted: bool,
}

impl CliOutputHuman for ApplyResolutionsOutcome {
    fn on_human(
        self,
        human_out: &mut dyn WriteWithUtils,
        _agent: bool,
        t: &'static Theme,
    ) -> Result<()> {
        let Self {
            path,
            result,
            old_short_id,
            new_short_id,
            other_commits_conflicted,
        } = self;
        let merged_cleanly = path.is_none();
        match path {
            Some(path) => write!(
                human_out,
                "{} {}",
                t.success.paint(format!(
                    "✓ Resolved {} conflict{} in",
                    result.resolved,
                    if result.resolved == 1 { "" } else { "s" }
                )),
                t.attention.paint(path),
            )?,
            None => write!(human_out, "{}", t.success.paint("✓ Merged cleanly"))?,
        }
        writeln!(
            human_out,
            " {} {} {} {}",
            t.hint.paint("—"),
            t.commit_id.paint(&old_short_id),
            t.success.paint("→"),
            t.commit_id.paint(&new_short_id),
        )?;
        if result.remaining.is_empty() && result.manual.is_empty() {
            writeln!(
                human_out,
                "{}",
                t.success
                    .paint("All conflicts in this commit are resolved.")
            )?;
            if result.commit_emptied {
                writeln!(
                    human_out,
                    "{}",
                    t.attention
                        .paint("The commit is now empty — the kept content matches its parent.")
                )?;
            }
            if other_commits_conflicted {
                writeln!(
                    human_out,
                    "{}",
                    t.attention
                        .paint("Other commits are still conflicted — run `but resolve conflicts`.")
                )?;
            }
        } else {
            for remaining in &result.remaining {
                writeln!(
                    human_out,
                    "{}",
                    t.attention.paint(format!(
                        "{} conflict{} remaining in {} — run `but resolve conflicts` to see {}.",
                        remaining.hunks,
                        if remaining.hunks == 1 { "" } else { "s" },
                        remaining.path,
                        if remaining.hunks == 1 { "it" } else { "them" },
                    ))
                )?;
            }
            for manual in &result.manual {
                writeln!(
                    human_out,
                    "{}",
                    t.attention.paint(format!(
                        "{} can only be resolved in edit mode (`but resolve <commit>`): {}",
                        manual.path, manual.reason,
                    ))
                )?;
            }
        }
        if merged_cleanly {
            writeln!(human_out, "{}", t.hint.paint(CHECK_LINES_HINT))?;
        }
        writeln!(
            human_out,
            "{}",
            t.hint
                .paint("If this isn't right, run `but undo` to revert it.")
        )?;
        Ok(())
    }
}

/// The output of `but resolve apply --json`, and of `but resolve <commit> --json` if it merges cleanly now.
#[derive(serde::Serialize, schemars::JsonSchema)]
pub(crate) struct ApplyResolutionsJson {
    /// The full hash of the conflicted commit the resolutions were applied to.
    commit_id: String,
    /// The full hash of the rewritten commit. It is still conflicted when `remaining` or `manual` is not empty.
    new_commit_id: String,
    /// The number of conflicts resolved.
    resolved: usize,
    /// Whether the resolved commit ended up with the same tree as its parent.
    commit_emptied: bool,
    /// The conflicts that remain, per file.
    remaining: Vec<but_api::resolve::RemainingConflicts>,
    /// The conflicted files that can only be resolved in resolution mode.
    manual: Vec<but_api::resolve::ManualConflict>,
}

impl CliOutput for ApplyResolutionsOutcome {
    type Json = ApplyResolutionsJson;

    fn on_json(self) -> ApplyResolutionsJson {
        let result = self.result;
        ApplyResolutionsJson {
            commit_id: result.commit_id.to_string(),
            new_commit_id: result.new_commit.to_string(),
            resolved: result.resolved,
            commit_emptied: result.commit_emptied,
            remaining: result.remaining,
            manual: result.manual,
        }
    }
}

/// Resolve conflicts with the configured AI model: one commit when
/// `commit_id_str` is given, otherwise every conflicted commit in the
/// workspace, oldest first.
fn resolve_with_ai(
    ctx: &mut Context,
    out: &mut OutputChannel,
    commit_id_str: Option<&str>,
) -> CliResult<()> {
    let mode = operating_mode(ctx)?.operating_mode;
    if matches!(mode, OperatingMode::Edit(_)) {
        return Err(anyhow::anyhow!(
            "You are in conflict resolution mode. Finish with `but resolve finish` or cancel with `but resolve cancel` before using --ai."
        ).into());
    }

    let mut results = Vec::new();
    if let Some(commit_id_str) = commit_id_str {
        let (commit_oid, _commit_ref) = parse_commit_id(ctx, commit_id_str)?;
        results.push(resolve_one_with_ai(ctx, out, commit_oid)?);
    } else {
        // Resolving a commit rebases its descendants, which changes their ids
        // and can change (or clear) their conflicts — so re-discover the
        // oldest conflicted commit after every resolution.
        loop {
            let Some(commit_oid) = oldest_conflicted_commit(ctx)? else {
                break;
            };
            results.push(resolve_one_with_ai(ctx, out, commit_oid)?);
        }
    }

    // A single JSON document for the whole invocation, regardless of how many
    // commits were resolved. The rebase of descendants can leave (or newly
    // introduce) conflicted commits; in single-commit mode nothing else
    // surfaces that. Commits are listed once per branch that contains them, so
    // count unique ids.
    let remaining = if results.is_empty() || out.is_json() {
        0
    } else {
        find_conflicted_commits(ctx)?
            .values()
            .flatten()
            .map(|commit| commit.commit_oid)
            .collect::<HashSet<_>>()
            .len()
    };
    out.print_cli_output(AiResolutionsOutcome { results, remaining })
}

#[must_use]
pub(crate) struct AiResolutionsOutcome {
    results: Vec<but_api::resolve::AiResolutionResult>,
    /// The number of commits still conflicted afterwards, counted for human output.
    remaining: usize,
}

impl CliOutputHuman for AiResolutionsOutcome {
    fn on_human(
        self,
        human_out: &mut dyn WriteWithUtils,
        _agent: bool,
        t: &'static Theme,
    ) -> Result<()> {
        let Self { results, remaining } = self;
        if results.is_empty() {
            writeln!(
                human_out,
                "{}",
                t.success.paint("No conflicted commits found.")
            )?;
            return Ok(());
        }
        if remaining > 0 {
            writeln!(
                human_out,
                "{}",
                t.attention.paint(format!(
                    "{remaining} commit{} still conflicted — run `but resolve --ai` or `but status` to see them.",
                    if remaining == 1 { " is" } else { "s are" }
                ))
            )?;
        }
        writeln!(
            human_out,
            "{}",
            t.hint
                .paint("If you disagree with a resolution, run `but undo` to revert it.")
        )?;
        Ok(())
    }
}

/// The output of `but resolve --ai --json`.
#[derive(serde::Serialize, schemars::JsonSchema)]
pub(crate) struct AiResolutionsJson {
    /// Each commit that was resolved, in the order it was resolved.
    resolved: Vec<AiResolutionJson>,
}

/// One commit resolved with AI.
#[derive(serde::Serialize, schemars::JsonSchema)]
pub(crate) struct AiResolutionJson {
    /// The full hash of the conflicted commit.
    commit_id: String,
    /// The full hash of the rewritten, no longer conflicted commit.
    new_commit_id: String,
    /// A short markdown summary of the conflict and resolution, written by the model.
    summary: Option<String>,
    /// How each conflicted file was resolved.
    files: Vec<AiResolvedFileJson>,
}

/// How one conflicted file was resolved with AI.
#[derive(serde::Serialize, schemars::JsonSchema)]
pub(crate) struct AiResolvedFileJson {
    /// The repository-relative path of the file.
    path: String,
    /// The model's explanation of its decision for this file.
    reasoning: String,
}

impl CliOutput for AiResolutionsOutcome {
    type Json = AiResolutionsJson;

    fn on_json(self) -> AiResolutionsJson {
        let resolved = self
            .results
            .into_iter()
            .map(|result| AiResolutionJson {
                commit_id: result.commit_id.to_string(),
                new_commit_id: result.new_commit.to_string(),
                summary: result.summary,
                files: result
                    .files
                    .into_iter()
                    .map(|file| AiResolvedFileJson {
                        path: file.path,
                        reasoning: file.reasoning,
                    })
                    .collect(),
            })
            .collect();
        AiResolutionsJson { resolved }
    }
}

/// The first conflicted commit in the oldest-first ordering of
/// [`find_conflicted_commits()`], if any.
fn oldest_conflicted_commit(ctx: &mut Context) -> Result<Option<gix::ObjectId>> {
    let conflicts_by_branch = find_conflicted_commits(ctx)?;
    Ok(unique_conflict_queue(&conflicts_by_branch)
        .first()
        .map(|commit| commit.commit_oid))
}

fn resolve_one_with_ai(
    ctx: &mut Context,
    out: &mut OutputChannel,
    commit_oid: gix::ObjectId,
) -> Result<but_api::resolve::AiResolutionResult> {
    let t = theme::get();
    let commit_ref = {
        let repo = ctx.repo.get()?;
        theme::Commit(crate::utils::get_change_id_for_commit(&repo, commit_oid)?).to_string()
    };
    {
        let mut progress = out.progress_channel();
        writeln!(
            progress,
            "{} {}{}",
            t.important.paint("Resolving conflicts in commit"),
            commit_ref,
            t.important.paint(" with AI…")
        )?;
    }

    let result =
        but_api::resolve::resolve_commit_conflicts_ai(ctx, commit_oid, but_core::DryRun::No)?;

    if let Some(human_out) = out.for_human() {
        writeln!(
            human_out,
            "{} {} {} {}",
            t.success.paint("✓ Resolved"),
            commit_ref,
            t.success.paint("→"),
            {
                let repo = ctx.repo.get()?;
                theme::Commit(crate::utils::get_change_id_for_commit(
                    &repo,
                    result.new_commit,
                )?)
            },
        )?;
        if let Some(summary) = &result.summary {
            writeln!(human_out)?;
            writeln!(human_out, "{}", sanitize_terminal_text(summary))?;
        }
        writeln!(human_out)?;
        for file in &result.files {
            writeln!(
                human_out,
                "  {} {}",
                t.sym().success,
                t.success.paint(&file.path)
            )?;
            writeln!(
                human_out,
                "    {}",
                t.hint.paint(sanitize_terminal_text(&file.reasoning))
            )?;
        }
        writeln!(human_out)?;
    }

    Ok(result)
}

/// Strip control characters (keeping newlines and tabs) from text that will
/// be written to the terminal but originates outside this program - model
/// output or repository file content.
fn sanitize_terminal_text(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
        .collect()
}

#[derive(Clone, Debug)]
pub(crate) struct ConflictedCommit {
    pub(crate) commit_oid: gix::ObjectId,
    /// Stable across rebases when the commit carries GitButler's change-id header.
    pub(crate) change_id: but_core::ChangeId,
    pub(crate) commit_short_id: String,
    pub(crate) commit_message: String,
    /// The position of the linked worktree lane it is on, where resolution mode can't check it
    /// out. A lane comes after those it rests on. `None` on a stack.
    pub(crate) worktree_lane: Option<usize>,
}

/// Report every conflicted commit left after the rebase, highlighting any that
/// were newly introduced.
fn report_conflicts_after_rebase(
    ctx: &mut Context,
    out: &mut OutputChannel,
    conflicts_before: BTreeMap<String, Vec<ConflictedCommit>>,
) -> CliResult<()> {
    let conflicts_after = find_conflicted_commits(ctx)?;

    let mut change_ids_before = HashMap::new();
    for commit in unique_conflict_queue(&conflicts_before) {
        *change_ids_before
            .entry(commit.change_id.clone())
            .or_insert(0usize) += 1;
    }
    let resolution_queue = unique_conflict_queue(&conflicts_after);
    let newly_conflicted = resolution_queue
        .iter()
        .filter(|commit| {
            let remaining = change_ids_before
                .entry(commit.change_id.clone())
                .or_insert(0);
            if *remaining == 0 {
                true
            } else {
                *remaining -= 1;
                false
            }
        })
        .copied()
        .collect::<Vec<_>>();

    out.print_cli_output(ConflictsAfterRebaseOutcome {
        resolution_queue: resolution_queue.into_iter().cloned().collect(),
        newly_conflicted: newly_conflicted.into_iter().cloned().collect(),
        conflicts_after,
    })
}

#[must_use]
pub(crate) struct ConflictsAfterRebaseOutcome {
    conflicts_after: BTreeMap<String, Vec<ConflictedCommit>>,
    /// The conflicted commits in the order to resolve them, oldest first.
    resolution_queue: Vec<ConflictedCommit>,
    newly_conflicted: Vec<ConflictedCommit>,
}

impl CliOutputHuman for ConflictsAfterRebaseOutcome {
    fn on_human(
        self,
        human_out: &mut dyn WriteWithUtils,
        _agent: bool,
        t: &'static Theme,
    ) -> Result<()> {
        let Self {
            conflicts_after,
            resolution_queue,
            newly_conflicted,
        } = self;
        if conflicts_after.is_empty() {
            writeln!(
                human_out,
                "{}",
                t.success.paint("No conflicted commits remain.")
            )?;
        } else {
            writeln!(human_out)?;
            if newly_conflicted.is_empty() {
                writeln!(
                    human_out,
                    "{}",
                    t.attention
                        .paint("Remaining conflicted commits (oldest first):")
                )?;
            } else {
                writeln!(
                    human_out,
                    "{}",
                    t.attention
                        .paint("⚠ Warning: New conflicts were introduced during the rebase.")
                )?;
                writeln!(
                    human_out,
                    "{}",
                    t.attention
                        .paint("Remaining conflicted commits (oldest first):")
                )?;
            }

            for (branch_name, commits) in &conflicts_after {
                writeln!(
                    human_out,
                    "  {} {}",
                    t.important.paint("Branch:"),
                    t.local_branch.paint(branch_name)
                )?;
                for commit in commits {
                    writeln!(
                        human_out,
                        "    {} {} {}",
                        t.sym().dot.error(),
                        t.hint.paint(&commit.commit_short_id),
                        commit.commit_message
                    )?;
                }
            }

            let next_commit = resolution_queue
                .first()
                .expect("non-empty conflicts map contains a commit");
            let command = if next_commit.worktree_lane.is_some() {
                "but resolve conflicts"
            } else {
                "but resolve"
            };
            writeln!(
                human_out,
                "Resolve the next commit with {}.",
                t.command_suggestion
                    .paint(format!("{command} {}", next_commit.commit_short_id))
            )?;
        }
        Ok(())
    }
}

/// A conflicted commit.
#[derive(serde::Serialize, schemars::JsonSchema)]
pub(crate) struct ConflictedCommitJson {
    /// The full hash of the commit.
    commit_id: String,
    /// The shortened hash of the commit.
    commit_short_id: String,
    /// The commit message.
    commit_message: String,
}

impl From<&ConflictedCommit> for ConflictedCommitJson {
    fn from(commit: &ConflictedCommit) -> ConflictedCommitJson {
        ConflictedCommitJson {
            commit_id: commit.commit_oid.to_string(),
            commit_short_id: commit.commit_short_id.clone(),
            commit_message: commit.commit_message.clone(),
        }
    }
}

/// Converts each branch's conflicted commits to their JSON form.
fn conflicted_commits_by_branch_json(
    conflicts_by_branch: &BTreeMap<String, Vec<ConflictedCommit>>,
) -> BTreeMap<String, Vec<ConflictedCommitJson>> {
    conflicts_by_branch
        .iter()
        .map(|(branch_name, commits)| {
            (
                branch_name.clone(),
                commits.iter().map(ConflictedCommitJson::from).collect(),
            )
        })
        .collect()
}

/// The conflicted commits left after `but resolve finish` rebased the workspace.
#[derive(serde::Serialize, schemars::JsonSchema)]
pub(crate) struct ConflictsAfterRebaseJson {
    /// The conflicted commits on each branch, keyed by branch name.
    remaining_conflicted_commits_by_branch: BTreeMap<String, Vec<ConflictedCommitJson>>,
    /// The conflicted commits in the order to resolve them, oldest first.
    resolution_queue: Vec<ConflictedCommitJson>,
    /// The number of conflicted commits left, each counted once.
    total_remaining_conflicted_commits: usize,
    /// The conflicted commits that the rebase newly conflicted.
    newly_conflicted_commits: Vec<ConflictedCommitJson>,
    /// The number of newly conflicted commits.
    count: usize,
}

impl CliOutput for ConflictsAfterRebaseOutcome {
    type Json = ConflictsAfterRebaseJson;

    fn on_json(self) -> ConflictsAfterRebaseJson {
        let ConflictsAfterRebaseOutcome {
            conflicts_after,
            resolution_queue,
            newly_conflicted,
        } = self;
        ConflictsAfterRebaseJson {
            remaining_conflicted_commits_by_branch: conflicted_commits_by_branch_json(
                &conflicts_after,
            ),
            resolution_queue: resolution_queue
                .iter()
                .map(ConflictedCommitJson::from)
                .collect(),
            total_remaining_conflicted_commits: resolution_queue.len(),
            newly_conflicted_commits: newly_conflicted
                .iter()
                .map(ConflictedCommitJson::from)
                .collect(),
            count: newly_conflicted.len(),
        }
    }
}

/// Merge each branch's oldest-first conflict list into one stable queue.
///
/// A descendant branch's walk contains its conflicted ancestors, so preserving
/// each list's order keeps dependencies bottom-up. The branch-map order only
/// breaks ties between independent histories, where either order is valid.
/// A worktree's list holds only what its lane owns, and the lane may rest on a
/// stack or an earlier lane, so stacks come first, then lanes in their order.
fn unique_conflict_queue(
    conflicts_by_branch: &BTreeMap<String, Vec<ConflictedCommit>>,
) -> Vec<&ConflictedCommit> {
    let mut seen = HashSet::new();
    let mut queue: Vec<_> = conflicts_by_branch
        .values()
        .flatten()
        .filter(|commit| seen.insert(commit.commit_oid))
        .collect();
    queue.sort_by_key(|commit| commit.worktree_lane);
    queue
}

/// Find all conflicted commits across all stacks and linked worktrees, grouped by branch
pub(crate) fn find_conflicted_commits(
    ctx: &mut Context,
) -> Result<BTreeMap<String, Vec<ConflictedCommit>>> {
    use gix::{prelude::ObjectIdExt as _, revision::walk::Sorting};

    let stacks = crate::legacy::workspace::applied_stacks(ctx)?;
    // `applied_stacks` leaves linked worktrees out in edit mode.
    let worktrees = but_api::legacy::workspace::head_info(ctx)?.worktrees;
    // Built lazily on the first conflicted commit — building it is not free.
    // Best-effort: in edit mode the map may not build; fall back to shas then.
    let mut id_map: Option<Option<IdMap>> = None;
    let repo = ctx.repo.get()?;
    let mut conflicts_by_branch: BTreeMap<String, Vec<ConflictedCommit>> = BTreeMap::new();

    // Each branch with its commits, oldest first, and the worktree lane they are on.
    let mut branches: Vec<(String, Vec<gix::ObjectId>, Option<usize>)> = Vec::new();
    for stack in &stacks {
        for head in &stack.branches {
            // We use BreadthFirst (topological) and then reverse the results
            let traversal = head
                .tip
                .attach(&repo)
                .ancestors()
                .sorting(Sorting::BreadthFirst)
                .all()?;

            let mut commit_ids: Vec<gix::ObjectId> = traversal
                .filter_map(Result::ok)
                .map(|info| info.id)
                .collect();
            commit_ids.reverse();
            branches.push((head.name.clone(), commit_ids, None));
        }
    }
    // A worktree's lane already lists the commits it owns, so no history walk per worktree.
    // What it rests on is another lane's, and is found there.
    for (lane, worktree) in worktrees.iter().enumerate() {
        let mut commit_ids = Vec::new();
        let segments: Vec<_> = worktree.lane().identified_segments().collect();
        for (identity, segment) in segments.into_iter().rev() {
            commit_ids.extend(segment.commits.iter().rev().map(|commit| commit.id));
            if let Some(identity) = identity {
                branches.push((identity.to_string(), commit_ids.clone(), Some(lane)));
            }
        }
    }

    for (branch_name, commit_ids, worktree_lane) in branches {
        for oid in commit_ids {
            let commit = but_core::Commit::try_from(repo.find_commit(oid)?)?;

            if commit.is_conflicted() {
                // Commit messages can come from untrusted upstreams and
                // end up on the terminal (pull summary, resolve listing).
                let message = sanitize_terminal_text(
                    &commit
                        .message
                        .to_string()
                        .lines()
                        .next()
                        .context("Commit has no message")?
                        .chars()
                        .take(50)
                        .collect::<String>(),
                );

                let change_id = crate::utils::get_change_id_for_commit(&repo, oid)?;
                let conflicted = ConflictedCommit {
                    commit_oid: oid,
                    change_id,
                    commit_short_id: id_map
                        .get_or_insert_with(|| IdMap::legacy_new_from_context(ctx).ok())
                        .as_ref()
                        .and_then(|id_map| id_map.change_id_ref(oid))
                        .map(|change_id| change_id.padded_short_id())
                        .unwrap_or_else(|| shorten_object_id(&repo, oid)),
                    commit_message: message,
                    worktree_lane,
                };

                conflicts_by_branch
                    .entry(branch_name.clone())
                    .or_default()
                    .push(conflicted);
            }
        }
    }

    Ok(conflicts_by_branch)
}

fn check_and_prompt_for_conflicts(ctx: &mut Context, out: &mut OutputChannel) -> CliResult<()> {
    let t = theme::get();
    let conflicts_by_branch = find_conflicted_commits(ctx)?;

    if conflicts_by_branch.is_empty() {
        return out.print_cli_output(WorkflowHelpOutcome);
    }

    // We have conflicts - show them grouped by branch. The listing is the command's
    // result, so it goes to stdout for human and agent output alike; only the prompt
    // below is gated on an interactive terminal.
    out.print_cli_output(ConflictedCommitsOutcome {
        conflicts_by_branch: conflicts_by_branch.clone(),
    })?;

    // Resolution mode can't check out a worktree's commit.
    let commit_options = conflicts_by_branch
        .values()
        .flatten()
        .filter(|commit| commit.worktree_lane.is_none())
        .map(|commit| {
            (
                format!("{} {}", commit.commit_short_id, commit.commit_message),
                commit.commit_short_id.clone(),
            )
        })
        .collect::<Vec<_>>();

    // Interactive prompting only for human output mode with terminal
    let commit_id_to_resolve = match (
        out.prepare_for_terminal_input(),
        nonempty::NonEmpty::from_vec(commit_options),
    ) {
        (Some(mut inout), Some(commit_options)) => {
            writeln!(
                inout,
                "{}",
                t.important
                    .paint("Would you like to start resolving these conflicts?")
            )?;
            inout
                .prompt_select("Select commit to resolve", &commit_options)?
                .cloned()
        }
        _ => None,
    };

    if let Some(commit_id_to_resolve) = commit_id_to_resolve {
        let mut progress = out.progress_channel();
        writeln!(progress)?;
        return enter_resolution(ctx, out, &commit_id_to_resolve);
    }

    if let Some(human_out) = out.for_human() {
        writeln!(
            human_out,
            "{}",
            t.hint.paint(
                "Run `but resolve conflicts <branch>` to see a branch's conflicts and how to resolve them."
            )
        )?;
    }

    Ok(())
}

#[must_use]
pub(crate) struct ConflictedCommitsOutcome {
    conflicts_by_branch: BTreeMap<String, Vec<ConflictedCommit>>,
}

impl CliOutputHuman for ConflictedCommitsOutcome {
    fn on_human(
        self,
        human_out: &mut dyn WriteWithUtils,
        _agent: bool,
        t: &'static Theme,
    ) -> Result<()> {
        writeln!(
            human_out,
            "{}",
            t.attention.paint("Found conflicted commits:")
        )?;
        writeln!(human_out)?;

        for (branch_name, commits) in &self.conflicts_by_branch {
            writeln!(
                human_out,
                "{} {}",
                t.important.paint("Branch:"),
                t.local_branch.paint(branch_name)
            )?;
            for commit in commits {
                writeln!(
                    human_out,
                    "  {} {} {}",
                    t.sym().dot.error(),
                    t.hint.paint(&commit.commit_short_id),
                    commit.commit_message
                )?;
            }
            writeln!(human_out)?;
        }
        Ok(())
    }
}

/// The output of `but resolve --json` when not in resolution mode and commits are conflicted.
#[derive(serde::Serialize, schemars::JsonSchema)]
pub(crate) struct ConflictedCommitsJson {
    /// The conflicted commits on each branch, keyed by branch name.
    conflicted_commits_by_branch: BTreeMap<String, Vec<ConflictedCommitJson>>,
    /// The number of conflicted commits, summed over branches.
    total_conflicted_commits: usize,
}

impl CliOutput for ConflictedCommitsOutcome {
    type Json = ConflictedCommitsJson;

    fn on_json(self) -> ConflictedCommitsJson {
        let conflicts_by_branch = self.conflicts_by_branch;
        ConflictedCommitsJson {
            conflicted_commits_by_branch: conflicted_commits_by_branch_json(&conflicts_by_branch),
            total_conflicted_commits: conflicts_by_branch.values().map(Vec::len).sum(),
        }
    }
}

#[must_use]
pub(crate) struct WorkflowHelpOutcome;

impl CliOutputHuman for WorkflowHelpOutcome {
    fn on_human(self, out: &mut dyn WriteWithUtils, _agent: bool, t: &'static Theme) -> Result<()> {
        writeln!(out, "{}", t.important.paint("Conflict Resolution Workflow"))?;
        writeln!(out)?;
        writeln!(
            out,
            "This command is used when you have a commit in a conflicted state"
        )?;
        writeln!(out)?;
        writeln!(
            out,
            "{}",
            t.important.paint("To resolve conflicts in a commit:")
        )?;
        writeln!(out)?;
        writeln!(
            out,
            "  {} Enter resolution mode for a conflicted commit:",
            t.important.paint("1.")
        )?;
        writeln!(
            out,
            "     {}",
            t.command_suggestion.paint("but resolve <commit>")
        )?;
        writeln!(out)?;
        writeln!(
            out,
            "  {} Resolve conflicts in the conflicted files",
            t.important.paint("2.")
        )?;
        writeln!(
            out,
            "     Edit the files to remove conflict markers ({}, {}, {})",
            t.error.paint("<<<<<<<"),
            t.attention.paint("======="),
            t.error.paint(">>>>>>>")
        )?;
        writeln!(out)?;
        writeln!(
            out,
            "  {} Check which files are still conflicted:",
            t.important.paint("3.")
        )?;
        writeln!(
            out,
            "     {}",
            t.command_suggestion.paint("but resolve status")
        )?;
        writeln!(out)?;
        writeln!(
            out,
            "  {} Finalize or cancel the resolution:",
            t.important.paint("4.")
        )?;
        writeln!(
            out,
            "     {}",
            t.command_suggestion.paint("but resolve finish")
        )?;
        writeln!(out, "     {}", t.hint.paint("OR"))?;
        writeln!(
            out,
            "     {}",
            t.command_suggestion.paint("but resolve cancel")
        )?;
        writeln!(out)?;
        writeln!(out, "{}", t.important.paint("Example:"))?;
        writeln!(
            out,
            "  {} (find conflicted commits)",
            t.command_suggestion.paint("but status")
        )?;
        writeln!(
            out,
            "  {} (enter resolution mode)",
            t.command_suggestion.paint("but resolve 55")
        )?;
        writeln!(
            out,
            "  {} (edit files to resolve conflicts)",
            t.hint.paint("vim src/file.rs")
        )?;
        writeln!(
            out,
            "  {} (check remaining conflicts)",
            t.command_suggestion.paint("but resolve status")
        )?;
        writeln!(
            out,
            "  {} (finalize)",
            t.command_suggestion.paint("but resolve finish")
        )?;
        Ok(())
    }
}

/// The conflict resolution workflow, printed when there is nothing to resolve.
#[derive(serde::Serialize, schemars::JsonSchema)]
pub(crate) struct WorkflowHelpJson {
    /// The steps of the workflow, in order.
    workflow: Vec<WorkflowStepJson>,
    /// Other commands that help during resolution.
    other_commands: WorkflowOtherCommandsJson,
}

/// One step of the conflict resolution workflow.
#[derive(serde::Serialize, schemars::JsonSchema)]
pub(crate) struct WorkflowStepJson {
    /// The 1-based position of the step.
    step: usize,
    /// What the step does.
    description: &'static str,
    /// The command to run for the step, absent when the step has no command.
    #[serde(skip_serializing_if = "Option::is_none")]
    command: Option<&'static str>,
    /// How to do the step, absent when the step has a command.
    #[serde(skip_serializing_if = "Option::is_none")]
    details: Option<&'static str>,
}

/// Other commands that help during resolution.
#[derive(serde::Serialize, schemars::JsonSchema)]
pub(crate) struct WorkflowOtherCommandsJson {
    /// The command that cancels the resolution.
    cancel: &'static str,
    /// The command that shows the workspace status.
    view_status: &'static str,
}

impl CliOutput for WorkflowHelpOutcome {
    type Json = WorkflowHelpJson;

    fn on_json(self) -> WorkflowHelpJson {
        WorkflowHelpJson {
            workflow: Vec::from([
                WorkflowStepJson {
                    step: 1,
                    description: "Enter resolution mode for a conflicted commit",
                    command: Some("but resolve <commit>"),
                    details: None,
                },
                WorkflowStepJson {
                    step: 2,
                    description: "Resolve conflicts in the conflicted files",
                    command: None,
                    details: Some(
                        "Edit the files to remove conflict markers (<<<<<<<, =======, >>>>>>>)",
                    ),
                },
                WorkflowStepJson {
                    step: 3,
                    description: "Check which files are still conflicted",
                    command: Some("but resolve status"),
                    details: None,
                },
                WorkflowStepJson {
                    step: 4,
                    description: "Finalize the resolution",
                    command: Some("but resolve finish"),
                    details: None,
                },
            ]),
            other_commands: WorkflowOtherCommandsJson {
                cancel: "but resolve cancel",
                view_status: "but status",
            },
        }
    }
}

fn unsupported_in_single_branch_mode_error<T>(
    out: &mut OutputChannel,
    commit_id_str: &str,
) -> CliResult<T> {
    let workspace_command = "but switch --workspace";
    let hint = if out.is_agent() {
        format!(
            "Use `but resolve apply` to resolve conflicts without changing HEAD. \
                As a fallback use `{workspace_command}`"
        )
    } else {
        format!(
            "Enter workspace with `{workspace_command}` then re-run `but resolve {commit_id_str}`"
        )
    };

    Err(bad_input(
        "`but resolve` does not support a checked-out branch. \
                A GitButler workspace is required.",
    )
    .hint(hint)
    .into())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::{ConflictedCommit, unique_conflict_queue, write_conflict_regions};

    fn render(content: &str) -> String {
        let mut out = String::new();
        write_conflict_regions(&mut out, content).unwrap();
        out
    }

    #[test]
    fn prints_terminated_regions_with_line_numbers() {
        let out = render("context\n<<<<<<< ours\nx\n=======\ny\n>>>>>>> theirs\ntrailer\n");
        assert!(out.contains("2│<<<<<<< ours"));
        assert!(out.contains("6│>>>>>>> theirs"));
        assert!(
            !out.contains("context"),
            "lines outside the region stay out"
        );
    }

    #[test]
    fn unterminated_region_runs_to_end_of_file() {
        let out = render("<<<<<<< ours\nx\nlast line\n");
        assert!(out.contains("1│<<<<<<< ours"));
        assert!(out.contains("3│last line"));
    }

    #[test]
    fn strips_control_characters_from_conflict_lines() {
        let out = render("<<<<<<< ours\n\u{1b}[31mred\u{7}\n>>>>>>> theirs\n");
        assert!(!out.contains('\u{1b}'));
        assert!(!out.contains('\u{7}'));
        assert!(out.contains("[31mred"));
    }

    #[test]
    fn oversized_conflicts_summarize_as_line_ranges() {
        let mut content = String::from("<<<<<<< ours\n");
        for index in 0..70 {
            content.push_str(&format!("line {index}\n"));
        }
        content.push_str(">>>>>>> theirs\n");
        let out = render(&content);
        assert!(out.contains("conflicts at lines 1-72"));
        assert!(!out.contains("line 3"));
    }

    #[test]
    fn conflict_queue_deduplicates_oids_not_colliding_change_ids() {
        let change_id = but_core::ChangeId::from_bytes(b"same");
        let first = ConflictedCommit {
            commit_oid: gix::ObjectId::from_hex(b"1111111111111111111111111111111111111111")
                .unwrap(),
            change_id: change_id.clone(),
            commit_short_id: "same".into(),
            commit_message: "first".into(),
            worktree_lane: None,
        };
        let second = ConflictedCommit {
            commit_oid: gix::ObjectId::from_hex(b"2222222222222222222222222222222222222222")
                .unwrap(),
            change_id,
            commit_short_id: "same#2".into(),
            commit_message: "second".into(),
            worktree_lane: None,
        };
        let conflicts = BTreeMap::from([
            ("A".into(), vec![first.clone(), second.clone()]),
            ("B".into(), vec![first.clone()]),
        ]);

        let queue = unique_conflict_queue(&conflicts);
        assert_eq!(queue.len(), 2, "distinct commits must remain in the queue");
        assert_eq!(queue[0].commit_oid, first.commit_oid);
        assert_eq!(queue[1].commit_oid, second.commit_oid);
    }
}

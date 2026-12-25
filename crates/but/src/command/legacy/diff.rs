use std::{
    path::{Component, Path, PathBuf},
    slice,
};

use bstr::{BString, ByteSlice as _};
use but_core::{TreeStatusKind, diff::LineStats, ui::TreeChange};
use but_ctx::Context;
use but_graph::workspace::commit::is_managed_workspace_by_message;
use gix::{
    prelude::ObjectIdExt as _,
    refs::{Category, FullName},
};
use itertools::Itertools as _;
use nonempty::NonEmpty;
use ratatui::text::Line;
use serde::Serialize;

use crate::{
    CliError, CliResult, IdMap,
    args::{
        atoms::{BranchArg, CliIdArg, Priority, Purpose, ResolvedCliIdArg},
        diff::Platform,
    },
    bad_input,
    id::{CommitId, CommittedFileId, CommittedHunk, IdAndHunk, UncommittedHunkOrFile},
    theme::{Paint as _, Theme},
    utils::{
        CliOutput, CliOutputHuman, IntermediateChannel, WriteWithUtils,
        change_source::{ChangeSourceId, ChangeSourceRepo, InvokedFrom, conflicted_worktree_paths},
        diff_rendering::{
            self, DetailsLine, DiffLineWriter, IdGen, WithSyntaxHighlighting, load_syntax_set,
        },
        rejection::shell_quote,
        string_interning::Strings,
    },
};

const CLEAR_TO_END_OF_LINE: &str = "\x1b[0K";

/// What `but diff` prints. JSON output is built up front so it can fail before printing.
#[derive(Debug)]
pub enum DiffOutcome<'a> {
    Human {
        ctx: &'a mut Context,
        targets: Vec<DiffOperation>,
        /// Says what a revision shows, as `git diff <revision>` would show something else.
        note: Option<String>,
        /// The paths a commit, branch or comparison is limited to.
        paths: Vec<BString>,
        /// The files of `--stat`, which replace the diff.
        stat: Option<Vec<FileStat>>,
    },
    Json(DiffJson),
}

impl CliOutputHuman for DiffOutcome<'_> {
    fn on_human(
        self,
        out: &mut dyn WriteWithUtils,
        _agent: bool,
        theme: &'static Theme,
    ) -> anyhow::Result<()> {
        let (ctx, targets, note, paths, stat) = match self {
            DiffOutcome::Human {
                ctx,
                targets,
                note,
                paths,
                stat,
            } => (ctx, targets, note, paths, stat),
            DiffOutcome::Json(_) => unreachable!("JSON diff is only built for JSON output"),
        };

        let strings = Strings::default();
        let mut id_gen = IdGen::new(strings.clone());
        let mut writer = DiffWriter { out, theme };

        // Show the totals where there may be no differences, as printing nothing doesn't say so.
        let show_totals = note.is_some() || !paths.is_empty();
        if let Some(note) = note {
            writer.write_non_selectable_text(Line::from(note).style(theme.hint))?;
            writer.write_section_separator()?;
        }

        if let Some(files) = stat {
            return write_stat(&files, &targets, show_totals, theme, &mut writer);
        }

        let syntax_set = load_syntax_set();
        let syntax_theme = theme.load_syntax_highlighting_theme()?;
        let mut writer = WithSyntaxHighlighting::new(writer, strings, &syntax_set, &syntax_theme);

        let options = diff_rendering::Options {
            skip_commit_header: true,
            skip_line_stats: !show_totals,
            paths: &paths,
        };

        for (index, target) in targets.into_iter().enumerate() {
            if index > 0 {
                writer.write_section_separator()?;
            }
            match target {
                DiffOperation::Uncommitted(source) => {
                    diff_rendering::render_uncommitted_source(
                        ctx,
                        source,
                        theme,
                        &mut id_gen,
                        options,
                        &mut writer,
                    )?;
                }
                DiffOperation::Commit { commit } => {
                    diff_rendering::render_commit(
                        commit.commit_id,
                        commit.change_id,
                        ctx,
                        theme,
                        &mut id_gen,
                        options,
                        &mut writer,
                    )?;
                }
                DiffOperation::Branch { branch } => {
                    let branch = branch.shorten().to_string();
                    diff_rendering::render_branch(
                        branch,
                        ctx,
                        theme,
                        &mut id_gen,
                        options,
                        &mut writer,
                    )?;
                }
                DiffOperation::Comparison { from, to } => {
                    diff_rendering::render_changes(
                        comparison_changes(ctx, from, to)?,
                        ctx,
                        theme,
                        &mut id_gen,
                        options,
                        &mut writer,
                    )?;
                }
                DiffOperation::UncommittedHunkOrFile { hunk } => {
                    diff_rendering::render_uncommitted_hunk(
                        *hunk,
                        theme,
                        &mut id_gen,
                        options,
                        &mut writer,
                    )?;
                }
                DiffOperation::CommittedFile { commit, path } => {
                    diff_rendering::render_committed_file(
                        commit.commit_id,
                        path,
                        ctx,
                        theme,
                        &mut id_gen,
                        options,
                        &mut writer,
                    )?;
                }
                DiffOperation::CommittedHunk { hunk } => {
                    diff_rendering::render_committed_hunk(*hunk, theme, &mut id_gen, &mut writer)?;
                }
                DiffOperation::PathPrefix { id, hunks } => {
                    diff_rendering::render_path_prefix(
                        &id,
                        hunks,
                        ctx,
                        theme,
                        &mut id_gen,
                        options,
                        &mut writer,
                    )?;
                }
                DiffOperation::CleanPath { path } => {
                    writer.write_non_selectable_text(clean_path_line(&path, theme))?;
                }
            }
        }

        Ok(())
    }
}

impl CliOutput for DiffOutcome<'_> {
    type Json = DiffJson;

    fn on_json(self) -> DiffJson {
        match self {
            DiffOutcome::Json(json) => json,
            DiffOutcome::Human { .. } => unreachable!("human diff is only built for human output"),
        }
    }
}

/// The output of `but diff --json`.
#[derive(Debug, Serialize, schemars::JsonSchema)]
#[serde(untagged)]
pub enum DiffJson {
    /// The output with `--stat`.
    Stat(DiffStatJson),
    /// The output without `--stat`.
    Changes(DiffChangesJson),
}

/// The line counts of each changed file, printed by `but diff --stat --json`.
#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct DiffStatJson {
    files: Vec<FileStat>,
}

/// The changes and their patches, printed by `but diff --json`.
#[derive(Debug, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DiffChangesJson {
    changes: Vec<Change>,
}

/// A change to one file, or one hunk of it.
#[derive(Debug, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub(super) struct Change {
    /// The CLI ID of the hunk, omitted for committed changes and branch diffs.
    #[serde(skip_serializing_if = "Option::is_none")]
    id: Option<String>,
    path: String,
    /// One of `added`, `deleted`, `modified` or `renamed`.
    status: String,
    /// The path before a rename, omitted otherwise.
    #[serde(skip_serializing_if = "Option::is_none")]
    old_path: Option<String>,
    diff: Diff,
}

/// The patch of a change.
#[derive(Debug, Serialize, schemars::JsonSchema)]
#[serde(tag = "type", rename_all = "camelCase")]
enum Diff {
    /// The file is binary, so there is no patch.
    Binary,
    /// The file is too large to diff.
    TooLarge { size_in_bytes: u64 },
    /// A text patch.
    Patch {
        hunks: Vec<Hunk>,
        /// Whether the patch is of the text a binary file was converted to, omitted when false.
        #[serde(skip_serializing_if = "std::ops::Not::not")]
        is_binary_to_text: bool,
    },
}

/// A hunk of a patch.
#[derive(Debug, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
struct Hunk {
    old_start: u32,
    old_lines: u32,
    new_start: u32,
    new_lines: u32,
    /// The unified diff of the hunk.
    diff: String,
}

fn hunk_to_json_hunk(hunk: &but_core::unified_diff::DiffHunk) -> Hunk {
    Hunk {
        old_start: hunk.old_start,
        old_lines: hunk.old_lines,
        new_start: hunk.new_start,
        new_lines: hunk.new_lines,
        diff: hunk.diff.to_str_lossy().into_owned(),
    }
}

fn hunk_to_change(id: Option<&str>, hunk: &but_core::SingleHunk, status: TreeStatusKind) -> Change {
    let diff = if let (Some(diff), Some(header)) = (&hunk.diff, &hunk.hunk_header) {
        Diff::Patch {
            hunks: vec![hunk_to_json_hunk(&but_core::unified_diff::DiffHunk {
                old_start: header.old_start,
                old_lines: header.old_lines,
                new_start: header.new_start,
                new_lines: header.new_lines,
                diff: diff.clone(),
            })],
            is_binary_to_text: false,
        }
    } else {
        Diff::Patch {
            hunks: vec![],
            is_binary_to_text: false,
        }
    };

    Change {
        id: id.map(str::to_owned),
        path: hunk.path.to_str_lossy().into_owned(),
        status: match status {
            TreeStatusKind::Addition => "added",
            TreeStatusKind::Deletion => "deleted",
            TreeStatusKind::Modification => "modified",
            TreeStatusKind::Rename => "renamed",
        }
        .to_owned(),
        old_path: None,
        diff,
    }
}

fn hunk_changes(mut hunks: Vec<(&str, &but_core::SingleHunk, TreeStatusKind)>) -> Vec<Change> {
    hunks.sort_by(|(_, a_hunk, _), (_, b_hunk, _)| {
        a_hunk
            .path
            .cmp(&b_hunk.path)
            .then_with(|| a_hunk.hunk_header.cmp(&b_hunk.hunk_header))
    });
    hunks
        .into_iter()
        .map(|(id, hunk, status)| hunk_to_change(Some(id), hunk, status))
        .collect()
}

pub(super) fn tree_change_to_change(ctx: &Context, change: but_core::ui::TreeChange) -> Change {
    use but_core::{UnifiedPatch, ui::TreeStatus};

    let (status, old_path) = match &change.status {
        TreeStatus::Addition { .. } => ("added", None),
        TreeStatus::Deletion { .. } => ("deleted", None),
        TreeStatus::Modification { .. } => ("modified", None),
        TreeStatus::Rename { previous_path, .. } => ("renamed", Some(previous_path.to_string())),
    };

    let patch = but_api::diff::tree_change_diffs(ctx, change.clone())
        .ok()
        .flatten();
    let diff = match patch {
        Some(UnifiedPatch::Binary) => Diff::Binary,
        Some(UnifiedPatch::TooLarge { size_in_bytes }) => Diff::TooLarge { size_in_bytes },
        Some(UnifiedPatch::Patch {
            hunks,
            is_result_of_binary_to_text_conversion,
            ..
        }) => Diff::Patch {
            hunks: hunks.iter().map(hunk_to_json_hunk).collect(),
            is_binary_to_text: is_result_of_binary_to_text_conversion,
        },
        None => Diff::Patch {
            hunks: vec![],
            is_binary_to_text: false,
        },
    };

    Change {
        id: None,
        path: change.path_bytes.to_string(),
        status: status.to_owned(),
        old_path,
        diff,
    }
}

fn commit_changes(ctx: &Context, commit: gix::ObjectId) -> anyhow::Result<Vec<TreeChange>> {
    let details = but_api::diff::commit_details(ctx, commit, but_api::diff::ComputeLineStats::No)?;
    Ok(details
        .diff_with_first_parent
        .into_iter()
        .map(Into::into)
        .collect())
}

/// The changes that turn the tree of `from` into the tree of `to`.
fn comparison_changes(
    ctx: &Context,
    from: gix::ObjectId,
    to: gix::ObjectId,
) -> anyhow::Result<Vec<TreeChange>> {
    let changes = but_core::diff::tree_changes(&*ctx.repo.get()?, Some(from), to)?;
    Ok(changes.into_iter().map(Into::into).collect())
}

/// All changes of `target`, which is a commit, branch or comparison.
fn revision_changes(ctx: &Context, target: &DiffOperation) -> anyhow::Result<Vec<TreeChange>> {
    Ok(match target {
        DiffOperation::Commit { commit } => commit_changes(ctx, commit.commit_id)?,
        DiffOperation::Branch { branch } => {
            let branch = branch.shorten().to_string();
            but_api::branch::branch_diff(ctx, branch)?.changes
        }
        DiffOperation::Comparison { from, to } => comparison_changes(ctx, *from, *to)?,
        _ => Vec::new(),
    })
}

fn build_output(
    ctx: &Context,
    id_map: &IdMap,
    targets: &[DiffOperation],
    paths: &[BString],
) -> anyhow::Result<DiffChangesJson> {
    let mut changes = Vec::new();
    for target in targets {
        changes.extend(target_changes(ctx, id_map, target, paths)?);
    }
    Ok(DiffChangesJson { changes })
}

fn target_changes(
    ctx: &Context,
    id_map: &IdMap,
    target: &DiffOperation,
    paths: &[BString],
) -> anyhow::Result<Vec<Change>> {
    Ok(match target {
        DiffOperation::Commit { .. }
        | DiffOperation::Branch { .. }
        | DiffOperation::Comparison { .. } => revision_changes(ctx, target)?
            .into_iter()
            .filter(|change| diff_rendering::is_change_in(change, paths))
            .map(|change| tree_change_to_change(ctx, change))
            .collect(),
        DiffOperation::Uncommitted(source) => hunk_changes(
            id_map
                .uncommitted_hunks
                .iter()
                .filter(|(_, hunk)| hunk.source == *source)
                .map(|(id, hunk)| (id.as_str(), &hunk.hunk, hunk.tree_status))
                .collect(),
        ),
        DiffOperation::UncommittedHunkOrFile { hunk } => hunk_changes(
            hunk.hunks
                .iter()
                .map(|hunk| (hunk.id.as_str(), &hunk.hunk, hunk.tree_status))
                .collect(),
        ),
        DiffOperation::CommittedFile { commit, path } => commit_changes(ctx, commit.commit_id)?
            .into_iter()
            .filter(|change| change.path_bytes == *path)
            .map(|change| tree_change_to_change(ctx, change))
            .collect(),
        DiffOperation::CommittedHunk { hunk } => {
            hunk_changes(vec![(hunk.id.as_str(), &hunk.hunk, hunk.tree_status)])
        }
        DiffOperation::PathPrefix { hunks, .. } => hunk_changes(
            hunks
                .iter()
                .map(|hunk| (hunk.id.as_str(), &hunk.hunk, hunk.tree_status))
                .collect(),
        ),
        DiffOperation::CleanPath { .. } => Vec::new(),
    })
}

/// A file and its line counts. Binary and too large files have no lines to count.
#[derive(Debug, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub(crate) struct FileStat {
    path: String,
    /// One of `added`, `deleted`, `modified` or `renamed`.
    status: String,
    /// The path before a rename, omitted otherwise.
    #[serde(skip_serializing_if = "Option::is_none")]
    old_path: Option<String>,
    insertions: u64,
    deletions: u64,
}

impl FileStat {
    /// `changes` must be of one file, which is more than one change if it has several hunks.
    pub(super) fn new(changes: &[Change]) -> Self {
        let count_lines_starting_with = |marker| {
            changes
                .iter()
                .filter_map(|change| match &change.diff {
                    Diff::Patch { hunks, .. } => Some(hunks),
                    Diff::Binary | Diff::TooLarge { .. } => None,
                })
                .flatten()
                .flat_map(|hunk| hunk.diff.lines())
                .filter(|line| line.starts_with(marker))
                .count() as u64
        };
        let Change {
            path,
            status,
            old_path,
            ..
        } = &changes[0];
        FileStat {
            path: path.clone(),
            status: status.clone(),
            old_path: old_path.clone(),
            insertions: count_lines_starting_with('+'),
            deletions: count_lines_starting_with('-'),
        }
    }
}

/// Group by target, as one path in two targets can be different files: all changes of a target are
/// from one checkout or commit.
fn file_stats(
    ctx: &Context,
    id_map: &IdMap,
    targets: &[DiffOperation],
    paths: &[BString],
) -> anyhow::Result<Vec<FileStat>> {
    let mut files = Vec::new();
    for target in targets {
        let changes = target_changes(ctx, id_map, target, paths)?;
        files.extend(changes.chunk_by(|a, b| a.path == b.path).map(FileStat::new));
    }
    Ok(files)
}

pub(super) fn write_stat(
    files: &[FileStat],
    targets: &[DiffOperation],
    show_totals: bool,
    theme: &'static Theme,
    writer: &mut dyn DiffLineWriter,
) -> anyhow::Result<()> {
    let names = files
        .iter()
        .map(|file| match &file.old_path {
            Some(old_path) => format!("{old_path} => {}", file.path),
            None => file.path.clone(),
        })
        .collect::<Vec<_>>();
    let name_width = names
        .iter()
        .map(|name| name.chars().count())
        .max()
        .unwrap_or(0);

    let mut total = LineStats {
        files_changed: files.len() as u64,
        ..LineStats::default()
    };
    for (file, name) in files.iter().zip(&names) {
        total.lines_added += file.insertions;
        total.lines_removed += file.deletions;
        writer.write_non_selectable_text(diff_rendering::render_file_line_stats(
            name,
            name_width,
            file.insertions,
            file.deletions,
        ))?;
    }
    if !files.is_empty() || show_totals {
        writer.write_non_selectable_text(diff_rendering::render_line_stats(total))?;
    }

    for target in targets {
        if let DiffOperation::CleanPath { path } = target {
            writer.write_non_selectable_text(clean_path_line(path, theme))?;
        }
    }
    Ok(())
}

fn clean_path_line(path: &str, theme: &'static Theme) -> Line<'static> {
    Line::from(format!("'{path}' has no uncommitted changes")).style(theme.hint)
}

pub(super) struct DiffWriter<'a> {
    pub out: &'a mut dyn WriteWithUtils,
    pub theme: &'static Theme,
}

impl DiffLineWriter for DiffWriter<'_> {
    fn write(&mut self, line: DetailsLine) -> anyhow::Result<()> {
        match line {
            DetailsLine::Text { line, .. } => {
                let line_style = line.style;
                for span in line.spans {
                    let rendered = line_style.patch(span.style).paint(&span.content);
                    write!(self.out, "{rendered}")?;
                }
                writeln!(self.out)?;
            }
            DetailsLine::TextToWrap { id: _, text } => {
                writeln!(self.out, "{text}")?;
            }
            DetailsLine::Code(code_line) => {
                let syntax_highlighted_line = code_line.syntax_highlighted_line.borrow();
                let syntax_highlighted_line = syntax_highlighted_line
                    .as_ref()
                    .expect("WithSyntaxHighlighting ensures the line is highlighted");

                let line_style = syntax_highlighted_line.style;
                for span in syntax_highlighted_line {
                    let rendered = line_style.patch(span.style).paint(&span.content);
                    write!(self.out, "{rendered}")?;
                }
                if line_style.bg.is_some() && colored::control::SHOULD_COLORIZE.should_colorize() {
                    write!(self.out, "{}", line_style.paint(CLEAR_TO_END_OF_LINE))?;
                }
                writeln!(self.out)?;
            }
            DetailsLine::SectionSeparator => {
                writeln!(self.out)?;
            }
            DetailsLine::HunkHeader { width, line, .. } => {
                for _ in 0..width {
                    write!(self.out, "{}", self.theme.border.paint("─"))?;
                }
                writeln!(self.out, "{}", self.theme.border.paint("╮"))?;

                for span in line {
                    let rendered = span.style.paint(&span.content);
                    write!(self.out, "{rendered}")?;
                }
                writeln!(self.out)?;

                for _ in 0..width {
                    write!(self.out, "{}", self.theme.border.paint("─"))?;
                }
                writeln!(self.out, "{}", self.theme.border.paint("╯"))?;

                writeln!(self.out)?;
            }
        }

        Ok(())
    }
}

pub fn diff<'a>(
    ctx: &'a mut Context,
    out: IntermediateChannel<'_>,
    args: Platform,
    invoked_from: &InvokedFrom,
) -> CliResult<DiffOutcome<'a>> {
    let guard = ctx.shared_worktree_access();
    let id_map = IdMap::new_from_context(ctx, guard.read_permission(), Some(invoked_from))?;

    let Platform {
        targets,
        paths,
        stat,
        json: _,
    } = args;
    let (targets, note, paths) = resolve(ctx, &id_map, &targets, &paths, invoked_from)?;
    // A branch diff takes the lock itself.
    drop(guard);
    let paths = match &*targets {
        [revision] if revision.is_revision() && !paths.is_empty() => {
            resolve_limits(ctx, revision, paths, invoked_from)?
        }
        _ => Vec::new(),
    };
    let json = out.format().is_json();
    Ok(run(ctx, &id_map, targets, note, paths, stat, json)?)
}

/// Returns what to diff, a note that says what is shown for a Git revision, and those of `paths`
/// that limit it, see [`resolve_limits()`].
fn resolve<'a>(
    ctx: &Context,
    id_map: &IdMap,
    targets: &[CliIdArg],
    paths: &'a [CliIdArg],
    invoked_from: &InvokedFrom,
) -> CliResult<(Vec<DiffOperation>, Option<String>, &'a [CliIdArg])> {
    if targets.is_empty() && paths.is_empty() {
        let source = invoked_from.managed_source(id_map)?;
        return Ok((vec![DiffOperation::Uncommitted(source)], None, &[]));
    }

    let repo = ctx.repo.get()?;
    // A range is its two sides: `<a>..<b>` is `<a> <b>`, and `<a>...<b>` starts where they split.
    let mut names = Vec::new();
    let mut resolved = Vec::new();
    let mut since_split = false;
    for target in targets {
        let operation = resolve_target(target, &repo, id_map, None)?;
        // An ID can have dots too, like the path of a deleted file.
        let range = match operation {
            Some(_) => None,
            None => split_range(target, invoked_from),
        };
        let Some((from, to, three_dots)) = range else {
            names.push(target.clone());
            resolved.push(operation);
            continue;
        };
        since_split |= three_dots;
        for side in [from, to] {
            // It is not a path, even if there are changes to one of that name.
            let operation = resolve_target(&side, &repo, id_map, Some(Priority::BranchAndCommit))?
                .filter(|it| it.is_revision() || it.is_uncommitted_area());
            names.push(side);
            resolved.push(operation);
        }
    }
    let has_range = names.len() > targets.len();

    // `HEAD` is the one of the checkout `but` runs in.
    let checkout = ChangeSourceRepo::open(ctx, &invoked_from.checkout())?;
    let checkout = checkout.repo(&repo);
    let mut operations = Vec::new();
    for (name, operation) in names.iter().zip(resolved) {
        operations.push(match operation {
            Some(operation) => operation,
            None => match find_revision(name, checkout) {
                Some((commit_id, branch)) if names.len() == 1 => {
                    let (operation, note) = resolve_lone_revision(
                        ctx,
                        id_map,
                        name,
                        commit_id,
                        branch,
                        checkout,
                        &path_args(paths),
                    )?;
                    return Ok((vec![operation], Some(note), paths));
                }
                Some((commit_id, _)) => DiffOperation::Commit {
                    commit: CommitId {
                        commit_id,
                        change_id: None,
                    },
                },
                None => resolve_missing_target(ctx, name, &repo, id_map, invoked_from)?,
            },
        });
    }

    if let [from, to] = &*operations
        && let Some(from) = from.tip(&repo)?
        && let Some(to) = to.tip(&repo)?
    {
        let (from_name, to_name) = (&names[0].0, &names[1].0);
        let (from, note) = if since_split {
            let from = split_point((from_name, from), (to_name, to), &repo)?;
            let note = format!("Changes on '{to_name}' since it split from '{from_name}'.");
            (from, note)
        } else {
            (from, format!("Changes from '{from_name}' to '{to_name}'."))
        };
        let operation = DiffOperation::compare(from, to, &repo)?;
        return Ok((vec![operation], Some(note), paths));
    }

    let has_revision = has_range || operations.iter().any(DiffOperation::is_revision);
    if has_revision && operations.len() > 1 {
        return Err(mixed_targets_error(
            ctx,
            id_map,
            &operations,
            targets,
            paths,
            checkout,
            invoked_from,
        ));
    }
    if !has_revision && !paths.is_empty() {
        // There is nothing to limit, so these are targets too: `@ -- <path>` is `<path>`.
        let checkout = invoked_from.checkout();
        let is_checkout = |it: &DiffOperation| match it {
            DiffOperation::Uncommitted(source) => *source == checkout,
            _ => false,
        };
        let targets: Vec<_> = targets
            .iter()
            .zip(&operations)
            .filter(|(_, operation)| !is_checkout(operation))
            .map(|(target, _)| target)
            .chain(paths)
            .cloned()
            .collect();
        return resolve(ctx, id_map, &targets, &[], invoked_from);
    }
    Ok((operations, None, paths))
}

/// The arguments that limit a revision to `paths`, to add to a command.
fn path_args<'a>(paths: impl IntoIterator<Item = &'a CliIdArg>) -> String {
    let mut args = paths
        .into_iter()
        .map(|path| shell_quote(&path.0))
        .peekable();
    match args.peek() {
        Some(_) => format!(" -- {}", args.join(" ")),
        None => String::new(),
    }
}

/// The error for `operations`, which `targets` resolved to, as a revision is shown on its own.
fn mixed_targets_error(
    ctx: &Context,
    id_map: &IdMap,
    operations: &[DiffOperation],
    targets: &[CliIdArg],
    paths: &[CliIdArg],
    repo: &gix::Repository,
    invoked_from: &InvokedFrom,
) -> CliError {
    if operations.iter().any(DiffOperation::is_uncommitted_area)
        && let Some(commit_id) = operations.iter().find_map(|it| it.tip(repo).ok()?)
    {
        return bad_input("`but diff` can't compare uncommitted changes with a revision")
            .hint(format!(
                "Run `git diff {}` to compare the revision with the working tree, or `but diff` for the uncommitted changes.",
                commit_id.attach(repo).shorten_or_id()
            ))
            .into();
    }

    let (named_paths, others): (Vec<_>, Vec<_>) = targets.iter().partition(|target| {
        existing_path(target, invoked_from).is_some() && find_revision(target, repo).is_none()
    });
    let limits = path_args(named_paths.iter().copied().chain(paths));
    // The hint below is of no use for a revision that can't be shown either.
    if let [revision] = &*others
        && !named_paths.is_empty()
        && let Some((commit_id, branch)) = find_revision(revision, repo)
        && let Err(err) =
            resolve_lone_revision(ctx, id_map, revision, commit_id, branch, repo, &limits)
    {
        return err;
    }
    let hint = if named_paths.is_empty() || operations.iter().all(DiffOperation::is_revision) {
        "To compare two revisions, run `but diff <a> <b>`. To see each target on its own, run `but diff <target>` once per target.".to_owned()
    } else {
        format!(
            "To show only the changes to a path, run `but diff {}{limits}`.",
            others.iter().map(|arg| shell_quote(&arg.0)).join(" ")
        )
    };
    bad_input("A commit, branch or range can't be shown together with other targets")
        .hint(hint)
        .into()
}

/// Resolve `paths` to paths from the root of the checkout, for [`diff_rendering::is_change_in()`].
///
/// One that `revision` neither changes nor has is a mistake, which an empty diff would hide.
fn resolve_limits(
    ctx: &Context,
    revision: &DiffOperation,
    paths: &[CliIdArg],
    invoked_from: &InvokedFrom,
) -> CliResult<Vec<BString>> {
    let repo = ctx.repo.get()?;
    let Some(tip) = revision.tip(&repo)? else {
        return Ok(Vec::new());
    };
    let changes = revision_changes(ctx, revision)?;
    let tree = but_core::Commit::from_id(tip.attach(&repo))?
        .tree_id_or_auto_resolution()?
        .object()?
        .into_tree();
    let files = tree.traverse().breadthfirst.files()?;
    let is_known = |path: &BString| {
        let mut files = files.iter().map(|file| &file.filepath);
        files.any(|file| diff_rendering::is_file_in(file, path))
            || changes
                .iter()
                .any(|change| diff_rendering::is_change_in(change, slice::from_ref(path)))
    };
    let hint = "A path after `--` is a file, a directory or a pattern like `*.rs`, relative to the current directory. For other Git pathspecs, use `git diff`.";
    paths
        .iter()
        .map(|path| {
            let from_directory = invoked_from
                .directory
                .as_ref()
                .and_then(|directory| directory.path_from_root(&path.0));
            // As for uncommitted changes, a path can also be from the root. A pattern can't, as
            // `*.rs` would match everywhere.
            let from_root = path.0.trim_end_matches('/');
            let is_pattern = from_root.contains(['*', '?']);
            [from_directory, (!is_pattern).then(|| from_root.to_owned())]
                .into_iter()
                .flatten()
                // Git refuses an empty path too, and gives `:` a meaning that this doesn't have.
                .filter(|_| !from_root.is_empty() && !from_root.starts_with(':'))
                // Names like `[slug]` are more common than such a pattern.
                .map(|path| BString::from(path.replace('[', "\\[")))
                .find(is_known)
                .ok_or_else(|| {
                    let commit = tip.attach(&repo).shorten_or_id();
                    bad_input(format!("Could not find path '{path}' in commit {commit}"))
                        .hint(hint)
                        .into()
                })
        })
        .collect()
}

/// Resolve `target` by its CLI ID, or return `None` if it is not one.
pub(super) fn resolve_target(
    target: &CliIdArg,
    repo: &gix::Repository,
    id_map: &IdMap,
    priority: Option<Priority>,
) -> CliResult<Option<DiffOperation>> {
    let Some(resolved_target) = target.try_resolve(repo, id_map, Purpose::Target, priority)? else {
        return Ok(None);
    };

    Ok(Some(match resolved_target {
        ResolvedCliIdArg::Uncommitted(source) => DiffOperation::Uncommitted(source),
        ResolvedCliIdArg::Commit(commit) => DiffOperation::Commit { commit },
        ResolvedCliIdArg::Branch(branch) => {
            let branch = branch.resolve_local_branch_name()?;
            DiffOperation::Branch { branch }
        }
        ResolvedCliIdArg::AnonymousSegment(segment) => {
            return Err(crate::args::atoms::anonymous_segment_error(&segment.id));
        }
        ResolvedCliIdArg::UncommittedHunkOrFile(hunk) => {
            DiffOperation::UncommittedHunkOrFile { hunk }
        }
        ResolvedCliIdArg::CommittedFile(CommittedFileId {
            commit_id,
            path,
            change_id,
        }) => DiffOperation::CommittedFile {
            commit: CommitId {
                commit_id,
                change_id,
            },
            path,
        },
        ResolvedCliIdArg::CommittedHunk(hunk) => DiffOperation::CommittedHunk { hunk },
        ResolvedCliIdArg::PathPrefix {
            id,
            hunks,
            source: _,
        } => DiffOperation::PathPrefix { id, hunks },
        ResolvedCliIdArg::Stack { .. } => {
            return Err(bad_input("viewing diffs for stack assignments is not supported").into());
        }
    }))
}

/// The commit that `revision` names in Git, and the name of the branch if it is one.
pub(super) fn find_revision(
    revision: &CliIdArg,
    repo: &gix::Repository,
) -> Option<(gix::ObjectId, Option<FullName>)> {
    let mut name = revision.0.clone();
    // `but branch list` leaves out the remote of a branch, so accept that like `but apply` does.
    if repo.try_find_reference(&name).is_ok_and(|it| it.is_none())
        && let Ok(branch) = BranchArg(name.clone()).resolve_local_or_remote_branch(repo)
    {
        name = branch.to_string();
    }
    let commit = repo.rev_parse_single(name.as_str()).ok()?;
    let commit = commit.object().ok()?.peel_to_commit().ok()?;
    let branch = repo
        .try_find_reference(name.as_str())
        .ok()
        .flatten()
        .map(|reference| reference.name().to_owned())
        .filter(|name| {
            matches!(
                name.category(),
                Some(Category::LocalBranch | Category::RemoteBranch)
            )
        });
    Some((commit.id, branch))
}

/// Resolve `revision`, the only target, to the changes it makes, and a note that says so. For a
/// `branch`, these are the changes of all its commits that the target branch doesn't have.
///
/// `limits` are the [`path_args()`] for the commands it suggests.
fn resolve_lone_revision(
    ctx: &Context,
    id_map: &IdMap,
    revision: &CliIdArg,
    commit_id: gix::ObjectId,
    branch: Option<FullName>,
    repo: &gix::Repository,
    limits: &str,
) -> CliResult<(DiffOperation, String)> {
    let commit = repo.find_commit(commit_id)?;
    let is_workspace_commit = is_managed_workspace_by_message(commit.message_raw()?);
    if branch.is_none() && !is_workspace_commit {
        // `git diff <revision>` shows these instead.
        let since = if repo.head_id().is_ok_and(|head| head == commit_id) {
            format!("For the uncommitted changes, run `but diff{limits}`.")
        } else {
            let range = shell_quote(&format!("{revision}..HEAD")).into_owned();
            format!("For the changes since, run `but diff {range}{limits}`.")
        };
        let note = format!(
            "Changes made by commit {} \"{}\". {since}",
            commit.short_id()?,
            commit.message()?.summary()
        );
        // By its ID, a commit in the workspace shows the IDs of its files and hunks too.
        let id = CliIdArg(commit_id.to_string());
        let operation = match resolve_target(&id, repo, id_map, None)? {
            Some(operation) => operation,
            None => {
                let from = match commit.parent_ids().next() {
                    // A shallow clone doesn't have the parent of its oldest commit.
                    Some(parent) if repo.has_object(parent)? => parent.detach(),
                    _ => repo.empty_tree().id,
                };
                DiffOperation::compare(from, commit_id, repo)?
            }
        };
        return Ok((operation, note));
    }

    // `foo` can be `origin/foo`, which is what Git calls it.
    let name = match &branch {
        Some(branch) => branch.shorten().to_string(),
        None => revision.to_string(),
    };
    let project_meta = ctx.project_meta()?;
    let upstream = match project_meta.remote_target_ref(repo)? {
        Some(name) => repo.try_find_reference(&name)?,
        None => None,
    };
    let mut target = match upstream {
        Some(upstream) => upstream,
        None => repo.find_reference(project_meta.target_ref_or_err()?.as_local_full_name_ref())?,
    };
    let target_name = target.name().shorten().to_string();
    if is_workspace_commit {
        return Err(bad_input(format!(
            "'{name}' is the GitButler workspace commit, which has no changes of its own"
        ))
        .hint(format!(
            "Run `but diff{limits}` for the uncommitted changes, or `but diff {target_name}...HEAD{limits}` for the commits in the workspace."
        ))
        .into());
    }

    let target_id = target.peel_to_commit()?.id;
    let from = split_point((&target_name, target_id), (&name, commit_id), repo)?;
    if from == commit_id {
        return Err(bad_input(format!(
            "'{name}' has no changes of its own, as it is the target branch or merged into it"
        ))
        .hint(format!(
            "Run `but diff {target_name}...HEAD{limits}` for the commits on top of the target, or `git diff {}{limits}` to compare it with the working tree.",
            shell_quote(&name)
        ))
        .into());
    }
    let note = format!("Changes on '{name}' since it split from '{target_name}'.");
    Ok((DiffOperation::compare(from, commit_id, repo)?, note))
}

/// Split `<from>..<to>` or `<from>...<to>` into its sides, and whether it is the latter. As in
/// Git, an omitted side is `HEAD`.
pub(super) fn split_range(
    target: &CliIdArg,
    invoked_from: &InvokedFrom,
) -> Option<(CliIdArg, CliIdArg, bool)> {
    // Paths have dots too, like `../file` or `[...slug].tsx`.
    let has_parent = Path::new(&target.0)
        .components()
        .any(|component| component == Component::ParentDir);
    if has_parent || existing_path(target, invoked_from).is_some() {
        return None;
    }
    let three_dots = target.0.contains("...");
    let (from, to) = target.0.split_once(if three_dots { "..." } else { ".." })?;
    let side = |side: &str| CliIdArg(if side.is_empty() { "HEAD" } else { side }.to_owned());
    Some((side(from), side(to), three_dots))
}

/// The commit where `to` split from `from`, both with the name to call them by.
fn split_point(
    (from_name, from): (&str, gix::ObjectId),
    (to_name, to): (&str, gix::ObjectId),
    repo: &gix::Repository,
) -> CliResult<gix::ObjectId> {
    let base = repo.merge_base(from, to)?.ok_or_else(|| {
        bad_input(format!(
            "'{to_name}' never split from '{from_name}', as they have no commit in common"
        ))
        .hint(format!(
            "Run `but diff {} {}` to compare them directly.",
            shell_quote(from_name),
            shell_quote(to_name)
        ))
    })?;
    Ok(base.detach())
}

/// A path that exists resolves to nothing when it has no changes. That is an empty diff, not a
/// mistake.
fn resolve_missing_target(
    ctx: &Context,
    target: &CliIdArg,
    repo: &gix::Repository,
    id_map: &IdMap,
    invoked_from: &InvokedFrom,
) -> CliResult<DiffOperation> {
    // Git can also name something that is not a commit, like the file in `HEAD:file`.
    if repo.rev_parse_single(target.0.as_str()).is_ok() {
        return Err(bad_input(format!("'{target}' is not a commit or branch"))
            .hint(format!(
                "Run `git show {}` to see what it is.",
                shell_quote(&target.0)
            ))
            .into());
    }

    if is_clean_path(ctx, target, repo, id_map, invoked_from)? {
        return Ok(DiffOperation::CleanPath {
            path: target.to_string(),
        });
    }
    let hint = if target.0.contains('*') {
        "A pattern can only limit a commit, branch or comparison, as in `but diff <branch> -- '*.rs'`. For uncommitted changes, name the files or directories."
    } else {
        "Run `but status` for applicable targets, or `but branch list` for branches outside of the workspace."
    };
    Err(bad_input(format!("Could not find target: '{target}'"))
        .hint(target.missing_hint(hint, repo, id_map))
        .into())
}

/// `target` as a path from the root of the checkout `but` runs in, if it exists there.
fn existing_path(target: &CliIdArg, invoked_from: &InvokedFrom) -> Option<PathBuf> {
    invoked_from
        .directory
        .as_ref()?
        .existing_path_from_root(&target.0)
}

/// Whether `target`, which resolved to nothing, is a path in the checkout `but` runs in without
/// changes. A checkout GitButler doesn't manage has no known changes, and a file with unresolved
/// conflicts has no CLI ID.
fn is_clean_path(
    ctx: &Context,
    target: &CliIdArg,
    repo: &gix::Repository,
    id_map: &IdMap,
    invoked_from: &InvokedFrom,
) -> CliResult<bool> {
    let Some(path) = existing_path(target, invoked_from) else {
        return Ok(false);
    };
    let source = invoked_from.managed_source(id_map)?;
    let checkout = ChangeSourceRepo::open(ctx, &source)?;
    let conflicted = conflicted_worktree_paths(checkout.repo(repo))?;
    Ok(!conflicted
        .iter()
        .any(|file| Path::new(file).starts_with(&path)))
}

fn run<'a>(
    ctx: &'a mut Context,
    id_map: &IdMap,
    targets: Vec<DiffOperation>,
    note: Option<String>,
    paths: Vec<BString>,
    stat: bool,
    json: bool,
) -> anyhow::Result<DiffOutcome<'a>> {
    let stat = stat
        .then(|| file_stats(ctx, id_map, &targets, &paths))
        .transpose()?;
    if !json {
        return Ok(DiffOutcome::Human {
            ctx,
            targets,
            note,
            paths,
            stat,
        });
    }
    let json = if let Some(files) = stat {
        DiffJson::Stat(DiffStatJson { files })
    } else {
        DiffJson::Changes(build_output(ctx, id_map, &targets, &paths)?)
    };
    Ok(DiffOutcome::Json(json))
}

#[derive(Debug)]
pub(crate) enum DiffOperation {
    Uncommitted(ChangeSourceId),
    Commit {
        commit: CommitId,
    },
    Branch {
        branch: FullName,
    },
    /// The changes that turn the tree of one commit into that of another.
    Comparison {
        from: gix::ObjectId,
        to: gix::ObjectId,
    },
    UncommittedHunkOrFile {
        hunk: Box<UncommittedHunkOrFile>,
    },
    CommittedFile {
        commit: CommitId,
        path: BString,
    },
    CommittedHunk {
        hunk: Box<CommittedHunk>,
    },
    PathPrefix {
        id: String,
        hunks: NonEmpty<IdAndHunk>,
    },
    /// A path that exists, as named on the command line, without uncommitted changes.
    CleanPath {
        path: String,
    },
}

impl DiffOperation {
    /// Compare two commits, or fail if a partial clone lacks the files for that.
    fn compare(
        from: gix::ObjectId,
        to: gix::ObjectId,
        repo: &gix::Repository,
    ) -> anyhow::Result<Self> {
        but_core::ensure_files_available(repo, from, to)?;
        but_core::ensure_files_available(repo, to, from)?;
        Ok(DiffOperation::Comparison { from, to })
    }

    /// Whether this is of commits, which are shown on their own and can be limited to paths.
    pub(super) fn is_revision(&self) -> bool {
        matches!(
            self,
            DiffOperation::Commit { .. }
                | DiffOperation::Branch { .. }
                | DiffOperation::Comparison { .. }
        )
    }

    fn is_uncommitted_area(&self) -> bool {
        matches!(self, DiffOperation::Uncommitted(_))
    }

    /// The last commit, if this is of commits.
    pub(super) fn tip(&self, repo: &gix::Repository) -> anyhow::Result<Option<gix::ObjectId>> {
        Ok(match self {
            DiffOperation::Commit { commit } => Some(commit.commit_id),
            DiffOperation::Branch { branch } => {
                Some(repo.find_reference(branch)?.peel_to_commit()?.id)
            }
            DiffOperation::Comparison { to, .. } => Some(*to),
            _ => None,
        })
    }
}

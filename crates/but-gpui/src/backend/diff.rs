//! Diffs of a worktree, a commit, a range of commits, a branch or an operation, parsed into
//! hunks of lines and, for the first files, highlighted.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, OnceLock};

use anyhow::{Context as _, Result};
use bstr::{BStr, BString, ByteSlice};
use gpui::SvgRenderer;

use super::{
    CommitId, Conflict, DiffBody, DiffLine, FileChange, FileDiff, Hunk, HunkKey, LineKind, Picture,
    SnapshotId, annotate, checkout, columns, file_change, highlight, markers, open,
    present_first_parent, worktree_files,
};

/// The files each of `commits` changes, from its first parent, by their paths.
pub fn commit_paths(path: &Path, commits: &[CommitId]) -> Result<Vec<(CommitId, Vec<String>)>> {
    let ctx = open(path)?;
    let repo = checkout(&ctx, None)?;
    (commits.iter())
        .map(|id| {
            // One gone, as a deleted branch's once pruned, changes nothing that can be read.
            let Ok(commit) = repo.find_commit(id.0) else {
                return Ok((*id, Vec::new()));
            };
            let base = present_first_parent(&commit);
            let changes = but_core::diff::tree_changes(&repo, base, id.0)?;
            let paths = changes
                .into_iter()
                .map(|c| c.path.to_str_lossy().into_owned());
            Ok((*id, paths.collect()))
        })
        .collect()
}

/// The commits that last changed `lines` (1-based) of `file` as commit `tip` has it, following
/// it through renames, each with the file's path in that commit.
pub fn blame_lines(
    path: &Path,
    tip: CommitId,
    file: &BStr,
    lines: &[u32],
) -> Result<HashMap<CommitId, String>> {
    let ctx = open(path)?;
    let repo = checkout(&ctx, None)?;
    let options = gix::repository::blame_file::Options {
        ranges: gix::blame::BlameRanges::from_one_based_inclusive_ranges(
            lines.iter().map(|&line| line..=line).collect(),
        )?,
        rewrites: Some(Default::default()),
        ..Default::default()
    };
    let blame = repo.blame_file(file, gix::blame::Start::Commit(tip.0), options)?;
    Ok((blame.entries.iter())
        .map(|e| {
            let named = e.source_file_name.as_ref().map(|name| name.to_string());
            (
                CommitId(e.commit_id),
                named.unwrap_or_else(|| file.to_string()),
            )
        })
        .collect())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiffSource {
    Worktree,
    /// The uncommitted changes of the linked worktree with this name, like an agent's.
    Linked(BString),
    Commit(CommitId),
    /// Everything from `oldest` (inclusive) up to `newest`, like a whole branch.
    Range {
        oldest: CommitId,
        newest: CommitId,
    },
    /// Each of these commits' own changes in turn, oldest first: for commits picked with
    /// others between them, whose one range would bring in the others' changes too.
    Commits(std::sync::Arc<[CommitId]>),
    /// What a branch outside the workspace changes: from where it forked off the target to
    /// its tip `tip`, as its pull request would show. `ahead` is how many commits it has that
    /// the target doesn't: a fetch can land some on the target without moving the tip.
    Branch {
        tip: CommitId,
        ahead: Option<usize>,
    },
    /// What the operation that snapshot `id` was taken for changed: up to the snapshot
    /// after it, `newer`, or to now.
    Snapshot {
        id: SnapshotId,
        newer: Option<SnapshotId>,
    },
}

impl DiffSource {
    /// Whether the diff follows a worktree, so it's loaded again as files change.
    pub fn live(&self) -> bool {
        matches!(self, DiffSource::Worktree | DiffSource::Linked(_))
    }
}

/// The diff of `source`. A worktree diff takes the `worktree` files the workspace just
/// listed, rather than looking at the worktree a second time. Files whose patch is the same
/// as in `previous` keep their highlighting, which is most of what loading costs. With
/// `annotate_first`, only that many files, those shown first, are highlighted and given scope
/// names, and only the short ones, so a load with `None` does the rest. A hunk's scope adds at
/// most `scope_lines` unchanged lines around it, and isn't read with `None`.
pub fn load_diff(
    path: &Path,
    source: DiffSource,
    worktree: Option<Vec<FileChange>>,
    previous: Option<Arc<Vec<FileDiff>>>,
    annotate_first: Option<usize>,
    scope_lines: Option<usize>,
) -> Result<Vec<FileDiff>> {
    let started = std::time::Instant::now();
    let ctx = open(path)?;
    // A linked worktree's changes are read and diffed in its own checkout.
    let linked = match &source {
        DiffSource::Linked(name) => Some(name.as_ref()),
        _ => None,
    };
    let repo = checkout(&ctx, linked)?;
    let workdir = repo.workdir().map(Path::to_path_buf);
    let tree_changes = |base, tip| -> Result<Vec<FileChange>> {
        let changes = but_core::diff::tree_changes(&repo, base, tip)?;
        Ok(changes.into_iter().map(file_change).collect())
    };
    // The commits that made each file, where a diff of several commits can say.
    let mut made_by = Vec::new();
    let changes: Vec<FileChange> = match &source {
        // With modification times, as the workspace's file list has them.
        DiffSource::Worktree | DiffSource::Linked(_) => match worktree {
            Some(files) => files,
            None => worktree_files(&repo, &super::LinkedRoots::new())?,
        },
        // At the edge of a shallow clone a commit's parent isn't here; Git shows it as a
        // root then, everything in it added.
        DiffSource::Commit(id) => {
            tree_changes(present_first_parent(&repo.find_commit(id.0)?), id.0)?
        }
        DiffSource::Range { oldest, newest } => {
            let base = present_first_parent(&repo.find_commit(oldest.0)?);
            let changes = tree_changes(base, newest.0)?;
            made_by = makers(&repo, base, *newest, &changes)?;
            changes
        }
        DiffSource::Commits(ids) => {
            let mut all = Vec::new();
            for id in ids.iter() {
                let changes = tree_changes(present_first_parent(&repo.find_commit(id.0)?), id.0)?;
                made_by.extend(std::iter::repeat_n(vec![*id], changes.len()));
                all.extend(changes);
            }
            all
        }
        DiffSource::Branch { tip, .. } => {
            let target = super::target_source(&repo, &ctx.project_meta()?)
                .and_then(|name| super::ref_tip(&repo, name.as_ref()));
            let base = target
                .and_then(|target| repo.merge_base(tip.0, target).ok().flatten())
                .map(|id| id.detach());
            tree_changes(base, tip.0)?
        }
        DiffSource::Snapshot { id, newer } => {
            but_api::legacy::oplog::snapshot_diff(&ctx, id.0, newer.map(|newer| newer.0))?
                .into_iter()
                .map(|change| file_change(change.into()))
                .collect()
        }
    };
    let context_lines = ctx.settings.context_lines;
    let previous: HashMap<&BStr, &FileDiff> = previous
        .iter()
        .flat_map(|files| files.iter())
        .map(|file| (file.file.change.path.as_bstr(), file))
        .collect();
    // Files past the first stay plain unless reused, and a long one among the first waits too.
    let (first, limit) = match annotate_first {
        Some(first) => (first, FIRST_HIGHLIGHT_LIMIT),
        None => (usize::MAX, HIGHLIGHT_LIMIT),
    };
    // Drawing both sides of hundreds of SVGs, as snapshot tests leave, takes seconds and
    // gigabytes; that many show as text.
    let draw_svgs = changes.iter().filter(|file| is_svg(&file.path)).count() <= SVGS_DRAWN;
    let repo = repo.into_sync();
    let mut diffs = parallel_map(
        changes,
        || repo.to_thread_local(),
        |repo, index, file| {
            let previous = previous.get(file.change.path.as_bstr()).copied();
            load_file(
                repo,
                file,
                context_lines,
                previous,
                (index < first).then_some(limit),
                scope_lines,
                draw_svgs,
            )
        },
    )
    .into_iter()
    .collect::<Result<Vec<_>>>()?;
    for (diff, made_by) in diffs.iter_mut().zip(made_by) {
        diff.made_by = made_by;
    }
    match (&source, workdir) {
        (DiffSource::Commit(id), _) => add_conflicts(&ctx, *id, scope_lines, &mut diffs),
        (DiffSource::Worktree | DiffSource::Linked(_), Some(workdir)) => {
            add_marker_conflicts(&workdir, &mut diffs)
        }
        _ => {}
    }
    tracing::debug!(elapsed = ?started.elapsed(), ?source, "loaded diff");
    Ok(diffs)
}

/// The commits that made each of `changes`, the diff from `base` to `newest`, oldest first:
/// those between them that change that path, when their changes add up to the diff's own.
/// The oldest starts from the content the diff starts from, each next one from what the one
/// before it left, and the newest ends where the diff ends. With one commit, the file's diff
/// here is its diff in that commit, hunk for hunk. Empty for a file whose changes don't add up
/// so, and for one that several commits changed with a rename among them.
fn makers(
    repo: &gix::Repository,
    base: Option<gix::ObjectId>,
    newest: CommitId,
    changes: &[FileChange],
) -> Result<Vec<Vec<CommitId>>> {
    use but_core::TreeChange;
    // By path, each commit that changes it and how, newest first, as the walk goes.
    let mut made: HashMap<BString, Vec<(CommitId, TreeChange)>> = HashMap::new();
    let walk = (repo.rev_walk([newest.0]).first_parent_only())
        .with_hidden(base)
        .all()?;
    for info in walk {
        let commit = info?.object()?;
        let parent = present_first_parent(&commit);
        for change in but_core::diff::tree_changes(repo, parent, commit.id)? {
            (made.entry(change.path.clone()).or_default()).push((CommitId(commit.id), change));
        }
    }
    // What a change leaves, and what it starts from and where.
    let after = |change: &TreeChange| change.status.state().map(|state| (state.id, state.kind));
    let before = |change: &TreeChange| {
        (change.status.previous_state_and_path())
            .map(|(state, path)| ((state.id, state.kind), path.map(BStr::to_owned)))
    };
    let adds_up = |by: &[(CommitId, TreeChange)], whole: &TreeChange| {
        let (Some((_, newest)), Some((_, oldest))) = (by.first(), by.last()) else {
            return false;
        };
        let follow_on = by
            .iter()
            .zip(by.iter().skip(1))
            .all(|((_, newer), (_, older))| before(newer).map(|(state, _)| state) == after(older));
        let renames = by
            .iter()
            .any(|(_, change)| change.previous_path().is_some());
        after(newest) == after(whole)
            && before(oldest) == before(whole)
            && follow_on
            && (by.len() == 1 || !renames)
    };
    Ok((changes.iter())
        .map(|file| match made.get(&file.change.path) {
            Some(by) if adds_up(by, &file.change) => by.iter().rev().map(|(id, _)| *id).collect(),
            _ => Vec::new(),
        })
        .collect())
}

/// Give `diffs` the conflicts of `commit`, when it's conflicted: on the files its diff has,
/// and as files of their own where the diff has nothing else of them. Conflicted files go
/// first, as they're what the commit needs.
fn add_conflicts(
    ctx: &but_ctx::Context,
    commit: CommitId,
    scope_lines: Option<usize>,
    diffs: &mut Vec<FileDiff>,
) {
    let found = match but_api::resolve::commit_conflicts(ctx, commit.0) {
        Ok(found) => found,
        Err(err) => return tracing::warn!("couldn't read {commit:?}'s conflicts: {err:#}"),
    };
    for file in &found.files {
        let ix = row(diffs, &file.path, scope_lines, || {
            Some(file.change.clone().into())
        });
        if let Some(diff) = ix.and_then(|ix| diffs.get_mut(ix)) {
            set_conflicts(diff, conflicts_of(file));
        }
    }
    for manual in found.manual {
        // A deletion that conflicts keeps the file, so the commit's tree may not change it.
        let change = || {
            (commit_side(ctx, commit, &manual.path))
                .inspect_err(|err| tracing::warn!("couldn't read {}: {err:#}", manual.path))
                .ok()
                .flatten()
        };
        let ix = row(diffs, &manual.path, scope_lines, change);
        if let Some(diff) = ix.and_then(|ix| diffs.get_mut(ix)) {
            diff.file.conflicted = true;
            let named = (ctx.repo.get()).map_or_else(
                |_| commit.short(),
                |repo| super::short_reference(&repo, commit),
            );
            // The reason is a sentence of its own; the command names the commit, as the
            // branch it's on may hold several.
            diff.body = DiffBody::Unresolvable(format!(
                "{}. Resolve it in a terminal, with `but resolve {}`.",
                manual.reason.trim_end_matches('.'),
                named
            ));
        }
    }
    diffs.sort_by_key(|diff| !diff.file.conflicted);
}

/// Where `path` is in `diffs`, added as `change` when the diff has nothing of it.
fn row(
    diffs: &mut Vec<FileDiff>,
    path: &str,
    scope_lines: Option<usize>,
    change: impl FnOnce() -> Option<but_core::TreeChange>,
) -> Option<usize> {
    if let Some(ix) = diffs.iter().position(|diff| diff.file.path == path) {
        return Some(ix);
    }
    diffs.push(FileDiff {
        file: file_change(change()?),
        body: DiffBody::Empty,
        fingerprint: 0,
        annotated: true,
        scope_lines,
        drawing: None,
        made_by: Vec::new(),
    });
    Some(diffs.len() - 1)
}

/// What conflicted `commit` does to `path`: from its parent's version to its own side's, as
/// its other conflicted files show, which also gives a rename's new path a row.
fn commit_side(
    ctx: &but_ctx::Context,
    commit: CommitId,
    path: &str,
) -> Result<Option<but_core::TreeChange>> {
    use but_core::{ChangeState, TreeStatus, commit::TreeKind};
    use gix::prelude::ObjectIdExt as _;
    let repo = ctx.repo.get()?;
    let commit = but_core::Commit::from_id(commit.0.attach(&repo))?;
    let state = |kind| -> Result<Option<ChangeState>> {
        let tree = repo.find_tree(commit.tree_id_or_kind(kind)?)?;
        Ok(tree.lookup_entry_by_path(path)?.map(|entry| ChangeState {
            id: entry.object_id(),
            kind: entry.mode().kind(),
        }))
    };
    let status = match (state(TreeKind::Ours)?, state(TreeKind::Theirs)?) {
        (None, Some(state)) => TreeStatus::Addition {
            state,
            is_untracked: false,
        },
        (Some(previous_state), None) => TreeStatus::Deletion { previous_state },
        (Some(previous_state), Some(state)) => TreeStatus::Modification {
            previous_state,
            state,
            flags: None,
        },
        (None, None) => return Ok(None),
    };
    Ok(Some(but_core::TreeChange {
        path: path.into(),
        status,
    }))
}

/// Give the conflicted files among the uncommitted `diffs` their conflicts, read from the
/// markers in each file under `workdir`. The conflicts stand in for the file's diff, which
/// would only show the markers as added lines.
fn add_marker_conflicts(workdir: &Path, diffs: &mut [FileDiff]) {
    for diff in diffs.iter_mut().filter(|diff| diff.file.conflicted) {
        let Ok(path) = gix::path::from_bstr(diff.file.change.path.as_bstr()) else {
            continue;
        };
        let Ok(text) = std::fs::read(workdir.join(path)) else {
            continue;
        };
        let conflicts = marker_conflicts(&diff.file.path, &text);
        if !conflicts.is_empty() {
            diff.body = DiffBody::Empty;
            set_conflicts(diff, conflicts);
        }
    }
}

/// Mark `diff` conflicted with `conflicts`, among its hunks if it has any.
fn set_conflicts(diff: &mut FileDiff, conflicts: Vec<Conflict>) {
    diff.file.conflicted = true;
    let lines = (conflicts.iter()).flat_map(|c| [&c.new_base, &c.commit, &c.before, &c.after]);
    let conflict_columns = (lines.flatten())
        .map(|line| columns(&line.text))
        .max()
        .unwrap_or(0);
    match &mut diff.body {
        DiffBody::Hunks {
            widest,
            conflicts: slot,
            ..
        } => {
            *widest = widest.map(|side| side.max(conflict_columns));
            *slot = conflicts;
        }
        body => {
            *body = DiffBody::Hunks {
                hunks: Vec::new(),
                added: 0,
                removed: 0,
                widest: [conflict_columns; 2],
                conflicts,
            }
        }
    }
}

/// The conflicts a merge left in `text`, the file at `path`, numbered by its lines: each
/// side from the line its markers start at, with up to three lines around it.
fn marker_conflicts(path: &str, text: &[u8]) -> Vec<Conflict> {
    let lines = markers::lines(text);
    let blocks = markers::blocks(&lines);
    let ids = markers::ids(&lines, &blocks);
    let numbered = |range: std::ops::Range<usize>, from: usize| -> Vec<DiffLine> {
        (lines
            .get(range)
            .unwrap_or_default()
            .iter()
            .zip(from as u32..))
        .map(|(raw, new)| {
            context_line(
                new,
                &display_text(raw.to_str_lossy().trim_end_matches('\n')),
            )
        })
        .collect()
    };
    (blocks.iter().enumerate().zip(ids))
        .map(|((index, block), id)| {
            let (start, end) = (block.lines.start, block.lines.end);
            let previous =
                (index.checked_sub(1).and_then(|ix| blocks.get(ix))).map_or(0, |b| b.lines.end);
            let next = blocks.get(index + 1).map_or(lines.len(), |b| b.lines.start);
            let before = start.saturating_sub(3).max(previous)..start;
            let after = end..(end + 3).min(next);
            let mut conflict = Conflict {
                id,
                index,
                at: start as u32 + 1,
                before: numbered(before.clone(), before.start + 1),
                new_base: numbered(block.ours.clone(), start + 1),
                commit: numbered(block.theirs.clone(), start + 1),
                ancestor: (block.ancestor.clone()).map(|range| numbered(range, start + 1)),
                after: numbered(after.clone(), after.start + 1),
                new_base_text: markers::text(&lines, block.ours.clone()),
                commit_text: markers::text(&lines, block.theirs.clone()),
                labels: block.labels.clone(),
            };
            annotate_conflict(path, &mut conflict);
            conflict
        })
        .collect()
}

/// A file's conflicts, numbered as its diff numbers the new side. The diff is of the commit
/// with every conflict left as its new base has it, so each conflict starts as far before
/// where the commit's own lines would put it as the earlier conflicts' lines differ.
fn conflicts_of(file: &but_api::resolve::ConflictedFile) -> Vec<Conflict> {
    let count = |text: &str| text.lines().count() as u32;
    let lines = |text: &str, from: u32| -> Vec<DiffLine> {
        (text.lines().zip(from..))
            .map(|(raw, new)| context_line(new, &display_text(raw)))
            .collect()
    };
    let mut shift = 0i64;
    (file.hunks.iter().enumerate())
        .map(|(index, hunk)| {
            let at = u32::try_from(i64::from(hunk.line) - shift)
                .unwrap_or(1)
                .max(1);
            shift += i64::from(count(&hunk.theirs)) - i64::from(count(&hunk.ours));
            let mut conflict = Conflict {
                id: hunk.id.clone(),
                index,
                at,
                before: lines(
                    &hunk.context_before,
                    at.saturating_sub(count(&hunk.context_before)),
                ),
                new_base: lines(&hunk.ours, at),
                commit: lines(&hunk.theirs, at),
                ancestor: hunk.base.as_deref().map(|base| lines(base, at)),
                after: lines(&hunk.context_after, at + count(&hunk.ours)),
                new_base_text: hunk.ours.as_str().into(),
                commit_text: hunk.theirs.as_str().into(),
                labels: Default::default(),
            };
            annotate_conflict(&file.path, &mut conflict);
            conflict
        })
        .collect()
}

/// Highlight a conflict's lines, each side reading on from the lines before it, and mark
/// the words the two sides differ in.
fn annotate_conflict(path: &str, conflict: &mut Conflict) {
    let Conflict {
        before,
        new_base,
        commit,
        ancestor,
        after,
        ..
    } = conflict;
    let highlight = |lead: &[&[DiffLine]], lines: &mut [DiffLine]| {
        let Some(mut highlighter) = highlight::Highlighter::for_path(path) else {
            return;
        };
        for line in lead.iter().flat_map(|lines| lines.iter()) {
            highlighter.line(&line.text);
        }
        for line in lines {
            line.spans = highlighter.line(&line.text);
        }
    };
    highlight(&[], before);
    highlight(&[before], new_base);
    highlight(&[before], commit);
    if let Some(ancestor) = ancestor {
        highlight(&[before], ancestor);
    }
    highlight(&[before, new_base], after);
    // The sides as a removal and an addition, which marks the words that differ.
    let mut pair: Vec<DiffLine> = (new_base.iter().map(|line| (line, LineKind::Removed)))
        .chain(commit.iter().map(|line| (line, LineKind::Added)))
        .map(|(line, kind)| DiffLine {
            kind,
            ..line.clone()
        })
        .collect();
    annotate::emphasize_run(&mut pair);
    let (base_emph, commit_emph) = pair.split_at(new_base.len());
    for (line, marked) in new_base.iter_mut().zip(base_emph) {
        line.emph = marked.emph.clone();
    }
    for (line, marked) in commit.iter_mut().zip(commit_emph) {
        line.emph = marked.emph.clone();
    }
}

/// One file's diff, reused from `previous` when its patch is the same, else parsed and,
/// with `annotate`, highlighted and given scope names while it changes no more lines than
/// that, and with `draw_svgs`, drawn when it's an SVG.
fn load_file(
    repo: &gix::Repository,
    file: FileChange,
    context_lines: u32,
    previous: Option<&FileDiff>,
    annotate: Option<u32>,
    scope_lines: Option<usize>,
    draw_svgs: bool,
) -> Result<FileDiff> {
    // Annotated as this load would, its scopes no wider or narrower.
    let up_to_date = |old: &FileDiff| old.annotated && old.scope_lines == scope_lines;
    let reuse = |old: &FileDiff, file| FileDiff {
        file: FileChange {
            converted: old.file.converted,
            ..file
        },
        body: old.body.clone(),
        fingerprint: old.fingerprint,
        annotated: up_to_date(old),
        scope_lines,
        drawing: old.drawing.clone(),
        made_by: Vec::new(),
    };
    // Status assigns a new version whenever the worktree patch could have changed.
    if let Some(old) = previous.filter(|old| {
        file.worktree_version != 0
            && old.file.worktree_version == file.worktree_version
            && (up_to_date(old) || annotate.is_none())
            // Conflicts replace the diff, which a file resolved since needs back.
            && !old.file.conflicted
    }) {
        return Ok(reuse(old, file));
    }
    let mut filter = but_core::unified_diff::filter_from_state(
        repo,
        file.change.status.state(),
        but_core::UnifiedPatch::CONVERSION_MODE,
    )?;
    let patch = file
        .change
        .unified_patch_with_filter(repo, context_lines, &mut filter)?;
    let fingerprint = fingerprint(&file, &patch);
    let converted = matches!(
        patch,
        Some(but_core::UnifiedPatch::Patch {
            is_result_of_binary_to_text_conversion: true,
            ..
        })
    );
    if let Some(old) = (previous.filter(|old| old.fingerprint == fingerprint && up_to_date(old)))
        .filter(|old| !old.file.conflicted && old.file.converted == converted)
    {
        return Ok(reuse(old, file));
    }
    let mut body = match patch {
        None => DiffBody::Empty,
        // Images are decoded with the highlighting, so a long diff's first files show sooner.
        Some(but_core::UnifiedPatch::Binary) if annotate.is_some() => {
            image_body(repo, &file).unwrap_or(DiffBody::Binary)
        }
        Some(but_core::UnifiedPatch::Binary) => DiffBody::Binary,
        Some(but_core::UnifiedPatch::TooLarge { size_in_bytes }) => DiffBody::TooLarge {
            bytes: size_in_bytes,
        },
        Some(but_core::UnifiedPatch::Patch {
            hunks,
            lines_added,
            lines_removed,
            ..
        }) => {
            let mut parsed: Vec<Hunk> = hunks.iter().map(parse_hunk).collect();
            let mut sides = filter.resources().and_then(|(old, new)| {
                let side = |data| Some(SideLines::new(side_bytes(data)?));
                Some((side(old.data)?, side(new.data)?))
            });
            for (hunk, engine) in parsed.iter_mut().zip(&hunks) {
                let raw = (sides.as_mut()).and_then(|(old, new)| raw_patch(hunk, old, new));
                // The engine's text, in UTF-8 as the diff shows it, for lines that aren't.
                hunk.patch = match raw {
                    Some(patch) => patch.into(),
                    None => engine.diff.to_str_lossy().into(),
                };
            }
            DiffBody::Hunks {
                widest: widest(&parsed),
                hunks: parsed,
                added: lines_added,
                removed: lines_removed,
                conflicts: Vec::new(),
            }
        }
    };
    let lines = match &body {
        DiffBody::Hunks { added, removed, .. } => added + removed,
        _ => 0,
    };
    if let Some(limit) = annotate
        && let DiffBody::Hunks { hunks, widest, .. } = &mut body
        && lines <= limit
    {
        // First, so the lines a scope adds around a hunk are highlighted with it, in order.
        if let Some(scope_lines) = scope_lines
            && let Some((old, new)) = scope_sides(&filter)
        {
            annotate::label_scopes(hunks, &old, &new, &file.path, scope_lines);
            *widest = self::widest(hunks);
        }
        for hunk in hunks.iter_mut() {
            annotate::emphasize(hunk);
            let Hunk {
                lead, lines, tail, ..
            } = hunk;
            highlight_lines(&file.path, lead.iter_mut().chain(lines).chain(tail));
        }
    }
    // Only lines and images are filled in later, a file the first files' limit left plain
    // among them; other bodies are as they'll stay.
    let annotated = annotate.is_some_and(|limit| lines <= limit || limit >= HIGHLIGHT_LIMIT)
        || !matches!(body, DiffBody::Hunks { .. } | DiffBody::Binary);
    // An SVG is drawn as images are decoded, with the highlighting.
    let drawable = matches!(body, DiffBody::Hunks { .. } | DiffBody::Binary);
    let drawing = (draw_svgs && annotate.is_some() && drawable)
        .then(|| svg_drawing(repo, &file))
        .flatten();
    Ok(FileDiff {
        file: FileChange { converted, ..file },
        body,
        fingerprint,
        annotated,
        scope_lines,
        drawing,
        made_by: Vec::new(),
    })
}

/// `bytes` turned into an image by `decode`, once for the images seen last: one keeps its
/// id, so the GPU texture gpui makes for it the first time it's drawn serves later diffs
/// too. Decoded here rather than by gpui as it's drawn: an image gpui is still decoding
/// stays blank in the cached diff until something else redraws it.
fn decoded(bytes: &[u8], decode: impl FnOnce(&[u8]) -> Option<Picture>) -> Option<Picture> {
    use std::hash::{Hash as _, Hasher as _};
    use std::sync::{LazyLock, Mutex};
    // About this many bytes of pixels, the oldest going first; one image can be 7.7 MB.
    const KEPT_BYTES: usize = 32 << 20;
    type Kept = std::collections::VecDeque<(u64, Picture)>;
    static DECODED: LazyLock<Mutex<Kept>> = LazyLock::new(Default::default);
    let mut hasher = std::hash::DefaultHasher::new();
    bytes.hash(&mut hasher);
    let key = hasher.finish();
    if let Some((_, found)) = DECODED.lock().ok()?.iter().find(|(k, _)| *k == key) {
        return Some(found.clone());
    }
    let render = decode(bytes)?;
    let mut decoded = DECODED.lock().ok()?;
    decoded.push_back((key, render.clone()));
    let bytes = |kept: &Kept| -> usize {
        let sizes = kept.iter().map(|(_, picture)| picture.image.size(0));
        sizes
            .map(|size| (size.width.0 * size.height.0 * 4) as usize)
            .sum()
    };
    while decoded.len() > 1 && bytes(&decoded) > KEPT_BYTES {
        decoded.pop_front();
    }
    Some(render)
}

/// `bytes` decoded as `format`, drawn a point a pixel, with no more pixels than a diff shows.
fn raster(format: image::ImageFormat, bytes: &[u8]) -> Option<Picture> {
    let mut image = image::load_from_memory_with_format(bytes, format).ok()?;
    // As big as it is, however much it shrinks, so both sides are drawn to one scale.
    let (width, height) = (image.width() as f32, image.height() as f32);
    // A diff draws an image at most 600 points tall, 1200 pixels on a Retina screen, and rarely
    // wider than 800; more pixels would only cost memory.
    if image.width() > 1600 || image.height() > 1200 {
        image = image.thumbnail(1600, 1200);
    }
    let mut buffer = image.into_rgba8();
    // gpui draws BGRA.
    for pixel in buffer.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    let image = Arc::new(gpui::RenderImage::new([image::Frame::new(buffer)]));
    Some(Picture {
        image,
        width,
        height,
    })
}

/// What draws SVGs here, off the UI thread: the app's own, which it sets as it starts, so their
/// text has the app's fonts. Without the app, as in tests, their text isn't drawn.
pub static SVG_RENDERER: OnceLock<SvgRenderer> = OnceLock::new();

/// `bytes` drawn as gpui draws an SVG, sharp on a Retina screen from 64 points across up to 800
/// wide and 600 tall.
fn draw_svg(bytes: &[u8]) -> Option<Picture> {
    let renderer = SVG_RENDERER.get_or_init(|| {
        let no_text = gpui::TextSystem::new(Arc::new(gpui::NoopTextSystem::new()));
        SvgRenderer::new(Arc::new(()), Arc::new(no_text))
    });
    let svg = renderer.parse_svg(bytes).ok()?;
    // gpui doesn't say how big an SVG is, but drawing it at a sixteenth does: at twice that
    // for the screen, each pixel stands for eight points of it. One too small to draw so
    // counts as eight points.
    let (width, height) = match renderer.render_parsed(&svg, 1. / 16.) {
        Ok(probe) => {
            let size = probe.size(0);
            let points = |pixels: gpui::DevicePixels| i32::from(pixels).max(1) as f32 * 8.;
            (points(size.width), points(size.height))
        }
        Err(_) => (8., 8.),
    };
    let scale = (64. / width.max(height))
        .max(1.)
        .min(800. / width)
        .min(600. / height);
    let image = renderer.render_parsed(&svg, scale).ok()?;
    let size = image.size(0);
    // Drawn at twice its size in points, for the screen, and as big as it is, as `raster` says.
    let points = |pixels| i32::from(pixels) as f32 / 2. / scale;
    Some(Picture {
        width: points(size.width),
        height: points(size.height),
        image,
    })
}

/// SVGs bigger than this show as text, rather than spend the time drawing them.
const SVG_LIMIT: usize = 1_000_000;

/// The most SVGs one diff draws; with more, all show as text.
const SVGS_DRAWN: usize = 24;

fn is_svg(path: &str) -> bool {
    path.to_ascii_lowercase().ends_with(".svg")
}

/// What `draw` makes of an SVG of up to [`SVG_LIMIT`] bytes, or `None` when it panics, as resvg
/// can. It runs on a thread of its own, as running out of stack would end the app: this
/// one has enough for any that size, short of masks or patterns that lead back to themselves.
/// Only what it uses of that takes memory.
pub(super) fn drawing_svg<T: Send>(draw: impl FnOnce() -> T + Send) -> Option<T> {
    std::thread::scope(|scope| {
        let thread = std::thread::Builder::new().stack_size(256 << 20);
        thread.spawn_scoped(scope, draw).ok()?.join().ok()
    })
}

/// Both sides of `file` drawn, when it's an SVG that draws.
fn svg_drawing(repo: &gix::Repository, file: &FileChange) -> Option<super::Drawing> {
    if !is_svg(&file.path) {
        return None;
    }
    let (mut before, mut after) = both_sides(file, |state, path| {
        let data = read_side(repo, state, path).ok()?;
        (data.len() <= SVG_LIMIT)
            .then(|| decoded(&data, |bytes| drawing_svg(|| draw_svg(bytes))?))
            .flatten()
    })?;
    // An icon is the usual SVG, and too small to compare as it is. Both sides grow alike, so a
    // change in size still shows.
    let sides = || [&before, &after].into_iter().flatten();
    let across = sides().fold(0_f32, |most, side| most.max(side.width).max(side.height));
    let grown = (64. / across).max(1.);
    for side in [&mut before, &mut after].into_iter().flatten() {
        side.width *= grown;
        side.height *= grown;
    }
    Some(super::Drawing { before, after })
}

/// What `side` makes of each of `file`'s sides, the old one at its old path: none before
/// for an added file, none after for a deleted one, and `None` when a side that's there
/// makes nothing.
fn both_sides<T>(
    file: &FileChange,
    side: impl Fn(but_core::ChangeState, &BStr) -> Option<T>,
) -> Option<(Option<T>, Option<T>)> {
    let (status, path) = (&file.change.status, file.change.path.as_bstr());
    let before = match status.previous_state_and_path() {
        Some((state, old_path)) => Some(side(state, old_path.unwrap_or(path))?),
        None => None,
    };
    let after = match status.state() {
        Some(state) => Some(side(state, path)?),
        None => None,
    };
    Some((before, after))
}

/// Images bigger than this show as a binary file, rather than spend the memory.
const IMAGE_LIMIT: usize = 20_000_000;

/// Both sides of an image file, when `file` is one that can be drawn. A side that's there
/// but can't be decoded makes it a binary file, rather than one added or deleted.
fn image_body(repo: &gix::Repository, file: &FileChange) -> Option<DiffBody> {
    use image::ImageFormat as F;
    let extension = file.path.rsplit_once('.')?.1.to_ascii_lowercase();
    let format = match extension.as_str() {
        "png" => F::Png,
        "jpg" | "jpeg" => F::Jpeg,
        "gif" => F::Gif,
        "webp" => F::WebP,
        "bmp" => F::Bmp,
        "tif" | "tiff" => F::Tiff,
        _ => return None,
    };
    let (before, after) = both_sides(file, |state, path| {
        let data = read_side(repo, state, path).ok()?;
        (data.len() <= IMAGE_LIMIT)
            .then(|| decoded(&data, |bytes| raster(format, bytes)))
            .flatten()
    })?;
    Some(DiffBody::Image { before, after })
}

/// The new side of `file` as diff lines, numbered on that side, for showing the unchanged
/// lines around its hunks, with the widest of them in [`columns`]. `None` when it has no new
/// side to show, like a deletion. An uncommitted file is read from the project's linked
/// `worktree` when there is one.
pub fn file_lines(
    path: &Path,
    worktree: Option<&bstr::BStr>,
    file: &FileChange,
) -> Result<Option<(Vec<DiffLine>, u32)>> {
    let Some(state) = file.change.status.state() else {
        return Ok(None);
    };
    let repo = checkout(&open(path)?, worktree)?;
    let bytes = read_side(&repo, state, file.change.path.as_bstr())?;
    if bytes.contains(&0) {
        return Ok(None);
    }
    let text = String::from_utf8_lossy(&bytes);
    let mut highlighter = (text.len() <= WHOLE_HIGHLIGHT_LIMIT)
        .then(|| highlight::Highlighter::for_path(&file.path))
        .flatten();
    let lines: Vec<DiffLine> = text
        .lines()
        .enumerate()
        .map(|(ix, raw)| {
            let text = display_text(raw);
            let spans = highlighter
                .as_mut()
                .map(|h| h.line(&text))
                .unwrap_or_default();
            DiffLine {
                spans,
                ..context_line(ix as u32 + 1, &text)
            }
        })
        .collect();
    let widest = lines.iter().map(|line| columns(&line.text)).max();
    Ok(Some((lines, widest.unwrap_or(0))))
}

/// Files shown whole are highlighted up to this size in bytes.
const WHOLE_HIGHLIGHT_LIMIT: usize = 512 * 1024;

/// The contents of one side of a change at `path`: a side that isn't in the object database
/// is the file in the worktree.
fn read_side(repo: &gix::Repository, state: but_core::ChangeState, path: &BStr) -> Result<Vec<u8>> {
    if state.id.is_null() {
        let workdir = repo.workdir().context("the repository has no worktree")?;
        Ok(std::fs::read(workdir.join(gix::path::from_bstr(path)?))?)
    } else {
        Ok(repo.find_blob(state.id)?.data.clone())
    }
}

/// `f` over `items` on all cores, keeping their order. Each thread gets its own `state`.
fn parallel_map<T: Send, S, R: Send>(
    items: Vec<T>,
    state: impl Fn() -> S + Sync,
    f: impl Fn(&S, usize, T) -> R + Sync,
) -> Vec<R> {
    let threads = std::thread::available_parallelism()
        .map_or(4, |n| n.get())
        .min(items.len());
    let queue = parking_lot::Mutex::new(items.into_iter().enumerate());
    let mut results: Vec<(usize, R)> = std::thread::scope(|scope| {
        let workers: Vec<_> = (0..threads)
            .map(|_| {
                scope.spawn(|| {
                    let state = state();
                    let mut done = Vec::new();
                    loop {
                        // Taken out first, so the lock is free while `f` runs.
                        let next = queue.lock().next();
                        let Some((index, item)) = next else {
                            break done;
                        };
                        done.push((index, f(&state, index, item)));
                    }
                })
            })
            .collect();
        // A panic in `f` goes on to the caller, whose task makes it an error.
        (workers.into_iter())
            .flat_map(|worker| {
                worker
                    .join()
                    .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
            })
            .collect()
    });
    results.sort_unstable_by_key(|(index, _)| *index);
    results.into_iter().map(|(_, result)| result).collect()
}

/// A hash of a file's patch, hunk headers included, so two equal ones have the same lines.
fn fingerprint(file: &FileChange, patch: &Option<but_core::UnifiedPatch>) -> u64 {
    use std::hash::{Hash as _, Hasher as _};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    // Which blobs it's between, so a rebase that keeps the hunks but changes the file around
    // them reads it again; a worktree file has no blob, and goes by its hunks.
    (
        file.base(),
        file.change.status.state().map(|state| state.id),
    )
        .hash(&mut hasher);
    // Content that isn't captured by text hunks, such as images, uses the status observation too.
    if !matches!(patch, Some(but_core::UnifiedPatch::Patch { .. })) || is_svg(&file.path) {
        file.worktree_version.hash(&mut hasher);
    }
    match patch {
        Some(but_core::UnifiedPatch::Patch { hunks, .. }) => {
            hunks.iter().for_each(|hunk| hunk.diff.hash(&mut hasher))
        }
        Some(but_core::UnifiedPatch::TooLarge { size_in_bytes }) => size_in_bytes.hash(&mut hasher),
        Some(but_core::UnifiedPatch::Binary) => "binary".hash(&mut hasher),
        None => "empty".hash(&mut hasher),
    }
    hasher.finish()
}

/// Files bigger than this, both sides together, aren't parsed for scope names: that
/// parses all of both sides, however small the change.
const SCOPE_LIMIT: usize = 1 << 20;

/// Both sides of a text change the patch was computed from, if small enough to parse.
fn scope_sides(filter: &gix::diff::blob::Platform) -> Option<(String, String)> {
    let (old, new) = filter.resources()?;
    let (old, new) = (side_bytes(old.data)?, side_bytes(new.data)?);
    (old.len() + new.len() <= SCOPE_LIMIT).then(|| {
        let text = |bytes| String::from_utf8_lossy(bytes).into_owned();
        (text(old), text(new))
    })
}

/// `hunk`'s patch in the original bytes for `git apply`, before the diff engine converts
/// any detected encoding to UTF-8 for display.
/// `None` if a side lacks a line the hunk numbers, or has one that isn't UTF-8, which no
/// patch on the clipboard can match.
fn raw_patch(hunk: &Hunk, old: &mut SideLines, new: &mut SideLines) -> Option<String> {
    let mut patch = format!("{}\n", hunk.header);
    let push = |patch: &mut String, sign: char, line: &[u8]| {
        patch.push(sign);
        patch.push_str(std::str::from_utf8(line).ok()?);
        if !line.ends_with(b"\n") {
            patch.push_str("\n\\ No newline at end of file\n");
        }
        Some(())
    };
    for line in &hunk.lines {
        match line.kind {
            LineKind::Removed => push(&mut patch, '-', old.line(line.old?)?)?,
            LineKind::Added => push(&mut patch, '+', new.line(line.new?)?)?,
            LineKind::Context => push(&mut patch, ' ', old.line(line.old?)?)?,
        }
    }
    Some(patch)
}

/// One side of a change, read a line at a time in order, each with its ending.
struct SideLines<'a> {
    rest: &'a [u8],
    /// The number of the line `rest` starts with.
    at: u32,
}

impl<'a> SideLines<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { rest: bytes, at: 1 }
    }

    /// Line `n`, past the lines asked for before it.
    fn line(&mut self, n: u32) -> Option<&'a [u8]> {
        while self.at <= n {
            let end = (self.rest.find_byte(b'\n')).map_or(self.rest.len(), |at| at + 1);
            let (line, rest) = self.rest.split_at_checked(end)?;
            if line.is_empty() {
                return None;
            }
            (self.rest, self.at) = (rest, self.at + 1);
            if self.at > n {
                return Some(line);
            }
        }
        None
    }
}

/// One side of a change: empty when it doesn't exist, `None` when binary.
fn side_bytes(data: gix::diff::blob::platform::resource::Data<'_>) -> Option<&[u8]> {
    use gix::diff::blob::platform::resource::Data;
    match data {
        Data::Missing => Some(&[]),
        Data::Buffer { buf, .. } => Some(buf),
        Data::Binary { .. } => None,
    }
}

/// The widest line on each side of `hunks`, old then new, in [`columns`].
fn widest(hunks: &[Hunk]) -> [u32; 2] {
    let mut widest = [0, 0];
    let lines =
        (hunks.iter()).flat_map(|hunk| hunk.lead.iter().chain(&hunk.lines).chain(&hunk.tail));
    for line in lines {
        let columns = columns(&line.text);
        if line.kind != LineKind::Added {
            widest[0] = widest[0].max(columns);
        }
        if line.kind != LineKind::Removed {
            widest[1] = widest[1].max(columns);
        }
    }
    widest
}

/// Files with more changed lines than this aren't highlighted, to keep big diffs fast.
const HIGHLIGHT_LIMIT: u32 = 4000;

/// Among the files that show first, those with more changed lines than this are highlighted
/// with the rest, a moment later, so a long one doesn't hold up the diff. TypeScript takes
/// about 80µs a line to highlight.
const FIRST_HIGHLIGHT_LIMIT: u32 = 500;

/// Lines longer than this, as in minified files, are cut short: shaping and highlighting
/// them costs far more than anyone reads.
const LINE_LIMIT: usize = 2000;

/// An unchanged line numbered `new` on the new side only, showing `text` as it is, so pass
/// it through [`display_text`] first.
pub(super) fn context_line(new: u32, text: &str) -> DiffLine {
    DiffLine::new(LineKind::Context, None, Some(new), text)
}

/// A diff line as shown: tabs as spaces, no carriage return, and cut at [`LINE_LIMIT`].
pub(super) fn display_text(raw: &str) -> String {
    cut(raw.trim_end_matches('\r').replace('\t', "    "), 0)
}

/// `text` from byte `from` on, cut at [`LINE_LIMIT`], each cut marked with an ellipsis.
fn cut(text: String, from: usize) -> String {
    let mut text = match text.get(text.floor_char_boundary(from)..) {
        Some(rest) if from > 0 => format!("…{rest}"),
        _ => text,
    };
    if text.len() > LINE_LIMIT {
        text.truncate(text.floor_char_boundary(LINE_LIMIT));
        text.push('…');
    }
    text
}

/// Where to cut each of `lines` from: a removed line and the added one in its place that
/// first differ past [`LINE_LIMIT`], deep in a minified file or a paragraph, from a little
/// before that, so the change shows rather than two sides that look the same.
fn cut_starts(lines: &[(LineKind, String)]) -> Vec<usize> {
    let mut starts = vec![0; lines.len()];
    let mut at = 0;
    while at < lines.len() {
        let kind_at = |ix: usize| lines.get(ix).map(|(kind, _)| *kind);
        let removed = (at..)
            .take_while(|ix| kind_at(*ix) == Some(LineKind::Removed))
            .count();
        let added = (at + removed..)
            .take_while(|ix| kind_at(*ix) == Some(LineKind::Added))
            .count();
        for pair in 0..removed.min(added) {
            let (old, new) = (at + pair, at + removed + pair);
            let (Some((_, a)), Some((_, b))) = (lines.get(old), lines.get(new)) else {
                continue;
            };
            let same = (a.bytes().zip(b.bytes()))
                .take_while(|(x, y)| x == y)
                .count();
            if a.len().max(b.len()) > LINE_LIMIT && same > LINE_LIMIT - LINE_LIMIT / 4 {
                let from = same - LINE_LIMIT / 4;
                for ix in [old, new] {
                    if let Some(start) = starts.get_mut(ix) {
                        *start = from;
                    }
                }
            }
        }
        at += (removed + added).max(1);
    }
    starts
}

/// Highlight `lines`, consecutive lines of a hunk of `path`.
pub(super) fn highlight_lines<'a>(path: &str, lines: impl Iterator<Item = &'a mut DiffLine>) {
    // One per side, so a removed line's state, as a string it opens, doesn't run on into
    // the added lines: unchanged lines go through both.
    let for_path = || highlight::Highlighter::for_path(path);
    let (Some(mut old), Some(mut new)) = (for_path(), for_path()) else {
        return;
    };
    for line in lines {
        line.spans = match line.kind {
            LineKind::Removed => old.line(&line.text),
            LineKind::Added => new.line(&line.text),
            LineKind::Context => {
                old.line(&line.text);
                new.line(&line.text)
            }
        };
    }
}

pub(super) fn parse_hunk(hunk: &but_core::unified_diff::DiffHunk) -> Hunk {
    let mut old = hunk.old_start;
    let mut new = hunk.new_start;
    let mut lines = Vec::new();
    let mut texts = Vec::new();
    let mut header = String::new();
    for raw in hunk.diff.lines() {
        let text = raw.to_str_lossy();
        let (kind, rest) = match raw.first() {
            Some(b'@') => {
                header = text.into_owned();
                continue;
            }
            Some(b'+') => (LineKind::Added, text.get(1..).unwrap_or_default()),
            Some(b'-') => (LineKind::Removed, text.get(1..).unwrap_or_default()),
            Some(b' ') => (LineKind::Context, text.get(1..).unwrap_or_default()),
            // "\ No newline at end of file"
            Some(b'\\') => continue,
            _ => (LineKind::Context, &*text),
        };
        let (old_no, new_no) = match kind {
            LineKind::Context => (Some(old), Some(new)),
            LineKind::Added => (None, Some(new)),
            LineKind::Removed => (Some(old), None),
        };
        old += u32::from(old_no.is_some());
        new += u32::from(new_no.is_some());
        lines.push((old_no, new_no));
        texts.push((kind, rest.trim_end_matches('\r').replace('\t', "    ")));
    }
    let starts = cut_starts(&texts);
    let lines = (lines.into_iter().zip(texts).zip(starts))
        .map(|(((old_no, new_no), (kind, text)), from)| {
            DiffLine::new(kind, old_no, new_no, &cut(text, from))
        })
        .collect();
    Hunk {
        key: HunkKey(hunk.into()),
        header,
        lines,
        // `load_file` writes it from both sides, which only it has.
        patch: Arc::default(),
        scope: Vec::new(),
        lead: Vec::new(),
        tail: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    #[test]
    fn a_shrunk_image_is_still_as_big_as_it_is() {
        use image::ImageFormat::Png;
        let mut png = Vec::new();
        image::RgbaImage::new(3200, 200)
            .write_to(&mut std::io::Cursor::new(&mut png), Png)
            .unwrap();
        let picture = super::raster(Png, &png).unwrap();
        assert_eq!(
            (picture.width, picture.height),
            (3200., 200.),
            "swipe and onion skin draw both sides to one scale by these"
        );
    }

    #[test]
    fn scoped_status_refresh_invalidates_a_patch_with_the_same_file_stamp() {
        use crate::backend::{ops::tests::repo_with, worktree_files_with_status};

        let dir = repo_with("one\n");
        let path = dir.path().join("file");
        std::fs::write(&path, "two\n").unwrap();
        std::fs::write(dir.path().join("untouched"), "untracked\n").unwrap();
        let file = std::fs::File::options().write(true).open(&path).unwrap();
        // Keep both writes distinct from the index's timestamp.
        let modified = std::time::UNIX_EPOCH + std::time::Duration::from_hours(262_968);
        file.set_modified(modified).unwrap();

        let repo = gix::open_opts(dir.path(), gix::open::Options::isolated()).unwrap();
        let monitor = repo.monitor(Default::default()).unwrap();
        let mut handle = monitor
            .worktree_status(
                &repo,
                but_core::diff::status_monitor_options(&repo).unwrap(),
            )
            .unwrap();
        let roots = super::super::LinkedRoots::new();
        let (first, first_id) = worktree_files_with_status(
            &repo,
            (&[], None),
            Some(handle.refresh(&repo, || false).unwrap()),
            &roots,
        )
        .unwrap();
        let previous =
            super::load_file(&repo, first[0].clone(), 3, None, Some(100), None, false).unwrap();
        assert_eq!(previous.file.path, "file");
        assert!(previous.hunks()[0].patch.contains("+two"));

        std::fs::write(&path, "six\n").unwrap();
        file.set_modified(modified).unwrap();
        handle.invalidate_changes(&gix::notify::Changes::worktree_paths(["file"]));
        let refresh = handle.refresh(&repo, || false).unwrap();
        assert!(
            !refresh.changed(),
            "the edit leaves the status classification unchanged"
        );
        // A write after the refresh belongs to the next observation. Reading its
        // size now would pair the new stamp with the old line count and patch.
        std::fs::write(dir.path().join("untouched"), "later\nedit\n").unwrap();
        let (second, second_id) =
            worktree_files_with_status(&repo, (&first, first_id), Some(refresh), &roots).unwrap();
        assert_eq!(second[1].path, "untouched");
        assert_eq!(second[1].size, first[1].size);
        assert_eq!(second[1].worktree_version, first[1].worktree_version);
        assert_ne!(second[0].worktree_version, first[0].worktree_version);
        assert_eq!(
            (second[0].modified, second[0].size, second[0].lines),
            (
                previous.file.modified,
                previous.file.size,
                previous.file.lines
            ),
        );
        handle.invalidate_changes(&gix::notify::Changes::worktree_paths(["untouched"]));
        let (latest, _) = worktree_files_with_status(
            &repo,
            (&second, second_id),
            Some(handle.refresh(&repo, || false).unwrap()),
            &roots,
        )
        .unwrap();
        assert_eq!(latest[0].worktree_version, second[0].worktree_version);
        assert_eq!(latest[1].size, Some(11));
        assert_eq!(latest[1].lines, Some((2, 0)));
        let current = super::load_file(
            &repo,
            latest[0].clone(),
            3,
            Some(&previous),
            Some(100),
            None,
            false,
        )
        .unwrap();
        assert!(current.hunks()[0].patch.contains("+six"));
    }

    #[test]
    fn a_change_deep_in_a_long_line_shows_on_both_sides() {
        use crate::backend::LineKind;
        let paragraph = "word ".repeat(1000);
        let lines = [
            (LineKind::Context, "# Title".to_owned()),
            (LineKind::Removed, format!("{paragraph}Tokyo court")),
            (LineKind::Added, format!("{paragraph}Osaka court")),
            (LineKind::Removed, format!("Tokyo {paragraph}")),
            (LineKind::Added, format!("Osaka {paragraph}")),
        ];
        let starts = super::cut_starts(&lines);
        let shown = |ix: usize| super::cut(lines[ix].1.clone(), starts[ix]);
        assert!(
            shown(1).starts_with('…') && shown(1).ends_with("Tokyo court"),
            "cut from before where the two sides differ, past 2000 bytes: {}",
            shown(1)
        );
        assert!(
            shown(2).ends_with("Osaka court"),
            "its pair is cut the same"
        );
        assert!(
            shown(3).starts_with("Tokyo") && shown(3).ends_with('…'),
            "a change the head shows keeps the head"
        );
        let fits = [
            (LineKind::Removed, format!("{}Tokyo", "word ".repeat(340))),
            (LineKind::Added, format!("{}Osaka", "word ".repeat(340))),
        ];
        assert_eq!(
            super::cut_starts(&fits),
            [0, 0],
            "lines that fit whole are shown whole, however late they differ"
        );
    }

    #[test]
    fn an_svg_that_cant_be_drawn_leaves_the_app_running() {
        let draw = |inner: &str| {
            let svg = format!(
                r#"<svg xmlns="http://www.w3.org/2000/svg" width="9" height="9">{inner}</svg>"#
            );
            super::drawing_svg(|| super::draw_svg(svg.as_bytes()).is_some())
        };
        assert_eq!(
            super::drawing_svg::<()>(|| panic!("as resvg can")),
            None,
            "a panic while drawing stays on the drawing's thread"
        );
        let nested = format!("{}<path/>{}", "<g>".repeat(5000), "</g>".repeat(5000));
        assert_eq!(draw(&nested), Some(false), "resvg takes no more than 1024");
        // Each mask has the next one masking it.
        let masks: String = (0..3000)
            .map(|n| {
                format!(
                    r#"<mask id="m{n}" mask="url(#m{})"><path d="M0 0h9"/></mask>"#,
                    n + 1
                )
            })
            .collect();
        let masked = format!(r##"{masks}<path mask="url(#m0)" d="M0 0h9v9z"/>"##);
        assert_eq!(draw(&masked), Some(true));
    }

    use snapbox::IntoData as _;

    use crate::backend::DiffSource;
    use crate::backend::ops::tests::{git, head, repo_with};

    #[test]
    fn blame_names_the_last_commit_of_each_line_across_a_rename() {
        but_testsupport::isolated_app_data_dir(|| {
            let dir = repo_with("one\ntwo\nthree\n");
            let path = dir.path();
            let first = head(path);
            git(path, &["mv", "file", "moved"]);
            git(path, &["commit", "-q", "-m", "rename"]);
            std::fs::write(path.join("moved"), "one\nTWO\nthree\n").unwrap();
            git(path, &["commit", "-q", "-am", "edit"]);
            let edit = head(path);

            let blame =
                |lines: &[u32]| super::blame_lines(path, edit, "moved".into(), lines).unwrap();
            assert_eq!(
                blame(&[2]),
                HashMap::from([(edit, "moved".to_owned())]),
                "line 2 counts from 1, the line the edit changed"
            );
            assert_eq!(
                blame(&[1, 3]),
                HashMap::from([(first, "file".to_owned())]),
                "the rename wrote no lines, so the others go back to the commit before it, \
                 where the file had its old name"
            );
        });
    }

    #[test]
    fn a_copied_diff_is_one_git_apply_takes() {
        but_testsupport::isolated_app_data_dir(|| {
            let ten = "one\n\ttwo\nthree\nfour\nfive\nsix\nseven\neight\nnine\nten";
            let dir = repo_with(ten);
            let path = dir.path();
            std::fs::write(path.join("tail"), "a\nb\nc\nd").unwrap();
            let latin1 = b"Le caf\xe9 du matin\nUne cr\xe8me br\xfbl\xe9e\nLa for\xeat \xe9t\xe9\n";
            std::fs::write(path.join("latin1"), latin1).unwrap();
            git(path, &["add", "tail", "latin1"]);
            git(path, &["commit", "-q", "-m", "tail"]);
            let changed = ten.replace("two", "TWO").replace("ten", "TEN");
            std::fs::write(path.join("file"), changed).unwrap();
            std::fs::write(path.join("tail"), "a\nb\nC\nd").unwrap();
            std::fs::write(path.join("new"), "fresh\n").unwrap();
            std::fs::write(path.join("binary"), b"\0\x01").unwrap();
            let edited = b"Le caf\xe9 du soir\nUne cr\xe8me br\xfbl\xe9e\nLa for\xeat \xe9t\xe9\n";
            std::fs::write(path.join("latin1"), edited).unwrap();
            let diff =
                super::load_diff(path, DiffSource::Worktree, None, None, None, None).unwrap();
            let file = |name: &str| diff.iter().find(|f| f.file.path == name).unwrap();

            let whole = file("file").patch(None).unwrap();
            // Tabs and the missing newline at the end are the file's, though the diff shows the
            // one as spaces and leaves the other out.
            snapbox::assert_data_eq!(
                &whole,
                snapbox::str![[r#"
diff --git a/file b/file
--- a/file
+++ b/file
@@ -1,5 +1,5 @@
 one
-	two
+	TWO
 three
 four
 five
@@ -7,4 +7,4 @@
 seven
 eight
 nine
-ten
\ No newline at end of file
+TEN
\ No newline at end of file

"#]]
                .raw()
            );
            let second = file("file").hunks()[1].key;
            snapbox::assert_data_eq!(
                file("file").patch(Some(second)).unwrap(),
                snapbox::str![[r#"
diff --git a/file b/file
--- a/file
+++ b/file
@@ -7,4 +7,4 @@
 seven
 eight
 nine
-ten
\ No newline at end of file
+TEN
\ No newline at end of file

"#]]
                .raw()
            );
            let tail = file("tail").patch(None).unwrap();
            // The last line is the same either side, so it's marked once.
            snapbox::assert_data_eq!(
                &tail,
                snapbox::str![[r#"
diff --git a/tail b/tail
--- a/tail
+++ b/tail
@@ -1,4 +1,4 @@
 a
 b
-c
+C
 d
\ No newline at end of file

"#]]
                .raw()
            );
            let added = file("new").patch(None).unwrap();
            snapbox::assert_data_eq!(
                &added,
                snapbox::str![[r#"
diff --git a/new b/new
new file mode 100644
--- /dev/null
+++ b/new
@@ -1,0 +1,1 @@
+fresh

"#]]
                .raw()
            );
            assert_eq!(
                file("binary").patch(None),
                None,
                "a binary file has no lines to copy"
            );
            let latin1 = file("latin1").patch(None).unwrap();
            assert!(
                latin1.contains("-Le caf\u{FFFD} du matin")
                    && latin1.contains("+Le caf\u{FFFD} du soir"),
                "the copied patch uses the same replacement characters as the ambiguous diff: {latin1}"
            );

            // The index is still at HEAD, so each applies to it as it applies to the commit.
            for patch in [whole, tail, added] {
                std::fs::write(path.join(".git/copied.patch"), patch).unwrap();
                git(path, &["apply", "--cached", "--check", ".git/copied.patch"]);
            }
        });
    }

    #[test]
    fn lines_dragged_out_of_a_hunk_are_a_patch_of_their_own() {
        use std::collections::BTreeSet;
        but_testsupport::isolated_app_data_dir(|| {
            let before =
                "one\n\ttwo\nthree\nfour\nfive\nsix\nseven\neight\nnine\nten\neleven\ntwelve";
            let dir = repo_with(before);
            let path = dir.path();
            let after =
                "one\n\tTWO\nthree\nFOUR\nfive\nsix\nseven\neight\nnine\nten\neleven\nTWELVE";
            std::fs::write(path.join("file"), after).unwrap();
            let diff =
                super::load_diff(path, DiffSource::Worktree, None, None, None, None).unwrap();
            let file = &diff[0];
            // ` one`, `-\ttwo`, `+\tTWO`, ` three`, `-four`, `+FOUR`, ` five`, ` six`,
            // ` seven`, then the last line's hunk: ` nine`, ` ten`, ` eleven`, `-twelve`,
            // `+TWELVE`.
            let [first, last] = file.hunks() else {
                panic!("two hunks, as seven unchanged lines lie between")
            };
            let lines = |hunk: &super::Hunk, picks: &[usize]| {
                let picks = BTreeSet::from_iter(picks.iter().copied());
                let patch = file.part_patch(Some(&hunk.picked(&picks))).unwrap();
                let out = file.part_patch(Some(&hunk.picked_out(&picks))).unwrap();
                assert_eq!(
                    patch, out,
                    "lines taken out of a commit paste as the same lines put in by a commit"
                );
                patch
            };

            let run = lines(first, &[1, 2]);
            snapbox::assert_data_eq!(
                &run,
                snapbox::str![[r#"
diff --git a/file b/file
--- a/file
+++ b/file
@@ -2,1 +2,1 @@
-	two
+	TWO

"#]]
                .raw()
            );
            // A removal not taken stays as an unchanged line, and an addition not taken is
            // left out.
            let apart = lines(first, &[1, 5]);
            snapbox::assert_data_eq!(
                &apart,
                snapbox::str![[r#"
diff --git a/file b/file
--- a/file
+++ b/file
@@ -2,3 +2,3 @@
-	two
 three
 four
+FOUR

"#]]
                .raw()
            );
            let added = lines(first, &[2]);
            snapbox::assert_data_eq!(
                &added,
                snapbox::str![[r#"
diff --git a/file b/file
--- a/file
+++ b/file
@@ -3,0 +3,1 @@
+	TWO

"#]]
                .raw()
            );
            // The last line keeps the marker of its missing newline.
            let end = lines(last, &[3]);
            snapbox::assert_data_eq!(
                &end,
                snapbox::str![[r#"
diff --git a/file b/file
--- a/file
+++ b/file
@@ -12,1 +12,0 @@
-twelve
\ No newline at end of file

"#]]
                .raw()
            );
            // Picked in both hunks, the second numbered after the line the first puts in.
            let picked = [
                first.picked(&BTreeSet::from([2])),
                last.picked(&BTreeSet::from([3])),
            ];
            let across = file.part_patch(Some(&picked.concat())).unwrap();
            snapbox::assert_data_eq!(
                &across,
                snapbox::str![[r#"
diff --git a/file b/file
--- a/file
+++ b/file
@@ -3,0 +3,1 @@
+	TWO
@@ -12,1 +13,0 @@
-twelve
\ No newline at end of file

"#]]
                .raw()
            );

            let applied = [
                (run, "one\n\tTWO\nthree\nfour"),
                (apart, "one\nthree\nfour\nFOUR"),
                (added, "one\n\ttwo\n\tTWO\nthree\nfour"),
            ];
            let rest = "\nfive\nsix\nseven\neight\nnine\nten\neleven\ntwelve";
            let ended = |head: &str| format!("{head}{}", rest.replace("\ntwelve", "\n"));
            let applied = (applied.into_iter())
                .map(|(patch, head)| (patch, format!("{head}{rest}")))
                .chain([
                    (end, ended("one\n\ttwo\nthree\nfour")),
                    (across, ended("one\n\ttwo\n\tTWO\nthree\nfour")),
                ]);
            for (patch, changed) in applied {
                std::fs::write(path.join(".git/dragged.patch"), &patch).unwrap();
                let args = ["apply", "--cached", "--unidiff-zero", ".git/dragged.patch"];
                git(path, &args);
                assert_eq!(
                    git(path, &["show", ":file"]),
                    changed,
                    "the index takes just the lines dragged: {patch}"
                );
                git(path, &["reset", "-q", "file"]);
            }
        });
    }

    #[test]
    fn a_copied_diff_applied_writes_the_file_as_changed() {
        but_testsupport::isolated_app_data_dir(|| {
            // Include files whose final newline is the only change.
            let cases = [
                ("lines_added_after", "a\nb", "a\nb\nc"),
                ("lines_added_after_ended", "a\nb", "a\nb\nc\n"),
                ("newline_added", "x\nd", "y\nd\n"),
                ("newline_dropped", "x\nd\n", "y\nd"),
                ("only_newline_added", "x\nd", "x\nd\n"),
                ("only_newline_dropped", "x\nd\n", "x\nd"),
                ("last_line_removed", "a\nb\nc", "a\nb"),
                ("last_line_dropped", "a\nb", "a"),
                ("bare_line_added", "a\n", "a\nb"),
                ("last_line_changed", "a\nb", "a\nB"),
                ("unchanged_end", "a\nb\nc\nd", "a\nb\nC\nd"),
                ("crlf", "a\r\nb\r\nc\r\n", "a\r\nB\r\nc\r\n"),
                ("crlf_bare_end", "a\r\nb", "a\r\nb\r\nc"),
                ("ending_changed_beside", "a\nb\nc\n", "A\nb\r\nc\n"),
            ];
            let dir = repo_with("");
            let path = dir.path();
            for (name, before, _) in cases {
                std::fs::write(path.join(name), before).unwrap();
            }
            git(path, &["add", "."]);
            git(path, &["commit", "-q", "-m", "before"]);
            for (name, _, after) in cases {
                std::fs::write(path.join(name), after).unwrap();
            }
            let diff =
                super::load_diff(path, DiffSource::Worktree, None, None, None, None).unwrap();

            for (name, _, after) in cases {
                let file = diff.iter().find(|f| f.file.path == name).unwrap();
                std::fs::write(path.join(".git/copied.patch"), file.patch(None).unwrap()).unwrap();
                git(path, &["apply", "--cached", ".git/copied.patch"]);
                let staged = git(path, &["show", &format!(":{name}")]);
                assert_eq!(
                    staged, after,
                    "{name}: the index takes the change as the file has it"
                );
            }
        });
    }

    #[test]
    fn a_copied_diff_says_what_else_changed_about_its_file() {
        but_testsupport::isolated_app_data_dir(|| {
            let dir = repo_with("one\ntwo\nthree\nfour\nfive\n");
            let path = dir.path();
            std::fs::write(path.join("gone"), "bye\n").unwrap();
            std::fs::write(path.join("linked"), "elsewhere\n").unwrap();
            git(path, &["add", "gone", "linked"]);
            git(path, &["commit", "-q", "-m", "gone"]);
            git(path, &["mv", "file", "moved"]);
            std::fs::write(path.join("moved"), "one\ntwo\nTHREE\nfour\nfive\n").unwrap();
            git(path, &["add", "moved"]);
            git(path, &["update-index", "--chmod=+x", "moved"]);
            git(path, &["rm", "-q", "gone"]);
            // A link where a file was, its target written as the index takes it, on any platform.
            std::fs::write(path.join(".git/target"), "other").unwrap();
            let target = git(path, &["hash-object", "-w", ".git/target"]);
            let link = format!("120000,{},linked", target.trim());
            git(path, &["update-index", "--cacheinfo", &link]);
            git(path, &["commit", "-q", "-m", "move"]);
            let source = DiffSource::Commit(head(path));
            let diff = super::load_diff(path, source, None, None, None, None).unwrap();

            let linked = diff.iter().find(|f| f.file.path == "linked").unwrap();
            assert_eq!(linked.file.kind, crate::backend::ChangeKind::Modified);
            assert!(
                !linked.has_patch(),
                "so its menu offers its path, not its diff"
            );
            assert_eq!(
                linked.patch(None),
                None,
                "git says a file turned into a link as a deletion and an addition, which the \
                 diff doesn't have the lines for"
            );

            let patch: String = diff.iter().filter_map(|file| file.patch(None)).collect();
            // Renamed and made executable, and deleted, as git prints them.
            snapbox::assert_data_eq!(
                &patch,
                snapbox::str![[r#"
diff --git a/gone b/gone
deleted file mode 100644
--- a/gone
+++ /dev/null
@@ -1,1 +1,0 @@
-bye
diff --git a/file b/moved
old mode 100644
new mode 100755
rename from file
rename to moved
--- a/file
+++ b/moved
@@ -1,5 +1,5 @@
 one
 two
-three
+THREE
 four
 five

"#]]
                .raw()
            );
            // The index is at the commit, so taking the commit back is what applies.
            std::fs::write(path.join(".git/copied.patch"), patch).unwrap();
            git(
                path,
                &["apply", "-R", "--cached", "--check", ".git/copied.patch"],
            );
        });
    }

    #[test]
    fn a_range_names_the_commits_that_made_each_file() {
        but_testsupport::isolated_app_data_dir(|| {
            let dir = repo_with("one\ntwo\nthree\n");
            let path = dir.path();
            let commit = |message: &str| {
                git(path, &["add", "-A"]);
                git(path, &["commit", "-q", "-m", message]);
                head(path)
            };
            std::fs::write(path.join("file"), "one\nTWO\nthree\n").unwrap();
            std::fs::write(path.join("early"), "early\n").unwrap();
            std::fs::write(path.join("undone"), "soon gone\n").unwrap();
            let oldest = commit("edit, add early and undone");
            std::fs::write(path.join("file"), "one\nTWO\nTHREE\n").unwrap();
            std::fs::write(path.join("late"), "late\n").unwrap();
            std::fs::write(path.join("undone"), "changed\n").unwrap();
            let newest = commit("edit again, add late, change undone");

            let range = DiffSource::Range { oldest, newest };
            let diff = super::load_diff(path, range, None, None, None, None).unwrap();
            let made: Vec<_> = (diff.iter())
                .map(|file| (file.file.path.as_str(), file.made_by.clone()))
                .collect();
            assert_eq!(
                made,
                [
                    ("early", vec![oldest]),
                    ("file", vec![oldest, newest]),
                    ("late", vec![newest]),
                    ("undone", vec![oldest, newest])
                ],
                "a file one commit changed is that commit's, as its diff there is the same; \
                 one that two changed is both's, oldest first"
            );
            let alone = DiffSource::Commit(oldest);
            let alone = super::load_diff(path, alone, None, None, None, None).unwrap();
            let keys = |diff: &[crate::backend::FileDiff]| -> Vec<_> {
                let early = diff.iter().find(|f| f.file.path == "early").unwrap();
                early.hunks().iter().map(|hunk| hunk.key).collect()
            };
            assert_eq!(
                keys(&diff),
                keys(&alone),
                "so its hunks in the range are the ones its commit has, to take from it"
            );
        });
    }

    #[test]
    fn a_range_names_no_commits_for_a_file_whose_change_there_is_another_one() {
        but_testsupport::isolated_app_data_dir(|| {
            let dir = repo_with("one\ntwo\nthree\n");
            let path = dir.path();
            git(path, &["mv", "file", "moved"]);
            git(path, &["commit", "-q", "-m", "rename"]);
            let oldest = head(path);
            std::fs::write(path.join("file"), "another\n").unwrap();
            git(path, &["add", "file"]);
            git(path, &["commit", "-q", "-m", "a new file by the old name"]);
            let newest = head(path);

            let range = DiffSource::Range { oldest, newest };
            let diff = super::load_diff(path, range, None, None, None, None).unwrap();
            let made: Vec<_> = (diff.iter())
                .map(|file| (file.file.path.as_str(), file.made_by.clone()))
                .collect();
            assert_eq!(
                made,
                [("file", Vec::new()), ("moved", Vec::new())],
                "each path has one commit that changes it, but the range changes `file` and \
                 adds `moved`, where the commits rename the one and add the other: a diff \
                 that isn't the commit's own can't be taken from it"
            );
        });
    }
}

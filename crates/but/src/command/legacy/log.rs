use std::{cell::LazyCell, collections::HashMap, num::NonZeroUsize};

use bstr::{BStr, BString, ByteSlice as _};
use but_api::json::{ChangeIdString, HexHash};
use but_core::{
    ChangeState, RepositoryExt as _, branch::is_technical_branch_name,
    commit::padding::is_padding_by_message, ensure_files_available, ui::TreeChange,
};
use but_ctx::Context;
use but_graph::workspace::commit::is_managed_workspace_by_message;
use gix::{
    objs::{
        commit::MessageRef,
        tree::{EntryKind, EntryMode},
    },
    prelude::ObjectIdExt as _,
    refs::{Category, FullName},
    revision::walk::Sorting,
    traverse::commit::simple::CommitTimeOrder,
};

use super::{
    diff::{
        Change, DiffOperation, DiffWriter, FileStat, find_revision, resolve_target, split_range,
        tree_change_to_change, write_stat,
    },
    status::json::gix_time_to_rfc3339,
};
use crate::{
    CLI_DATE, CliResult, IdMap,
    args::{
        atoms::{CliIdArg, Priority},
        log::Platform,
    },
    bad_input,
    id::ChangeIdWithShortId,
    print_err_infallible,
    theme::{Paint as _, Theme},
    utils::{
        CliOutput, CliOutputHuman, WriteWithUtils,
        change_source::{ChangeSourceRepo, InvokedFrom},
        diff_rendering::{
            self, IdGen, WithSyntaxHighlighting, is_change_in, is_file_in, load_syntax_set,
        },
        rejection::shell_quote,
        shorten_object_id,
        string_interning::Strings,
    },
};

/// How many commits to show when neither a limit nor a range says so.
const DEFAULT_LIMIT: usize = 20;

pub fn log<'a>(
    ctx: &'a Context,
    args: Platform,
    invoked_from: &InvokedFrom,
) -> CliResult<LogOutcome<'a>> {
    let guard = ctx.shared_worktree_access();
    let id_map = IdMap::new_from_context(ctx, guard.read_permission(), Some(invoked_from))?;
    let main_repo = ctx.repo.get()?;
    let checkout = ChangeSourceRepo::open(ctx, &invoked_from.checkout())?;
    let repo = checkout.repo(&main_repo);

    let Platform {
        targets,
        paths,
        limit,
        oneline,
        verbose,
        patch,
        json: _,
    } = args;
    let history = resolve(repo, &id_map, targets, paths, limit, invoked_from)?;
    let details = Details {
        oneline,
        verbose,
        patch,
    };
    run(ctx, repo, &id_map, history, details)
}

/// Which commits to show.
struct History {
    /// Show the commits reachable from these, unless they are reachable from `hidden` as well.
    tips: Vec<gix::ObjectId>,
    hidden: Vec<gix::ObjectId>,
    /// If not empty, show only the commits that changed one of these paths from the root.
    paths: Vec<BString>,
    limit: Option<usize>,
    /// Whether `limit` is one that the user didn't ask for.
    is_default_limit: bool,
    /// What to say when there are no such commits.
    empty_message: String,
}

/// What to show of each commit.
#[derive(Clone, Copy)]
struct Details {
    oneline: bool,
    verbose: bool,
    patch: bool,
}

fn resolve(
    repo: &gix::Repository,
    id_map: &IdMap,
    targets: Vec<CliIdArg>,
    paths_after_dashes: Vec<CliIdArg>,
    mut limit: Option<NonZeroUsize>,
    invoked_from: &InvokedFrom,
) -> CliResult<History> {
    let find_commit = |name: &CliIdArg| -> CliResult<Option<gix::ObjectId>> {
        let operation = resolve_target(name, repo, id_map, Some(Priority::BranchAndCommit))?;
        Ok(match operation.filter(DiffOperation::is_revision) {
            Some(revision) => revision.tip(repo)?,
            None => find_revision(name, repo).map(|(commit, _)| commit),
        })
    };
    let mut tips = Vec::new();
    let mut hidden = Vec::new();
    let mut paths = Vec::new();
    let mut empty_message = "No commits".to_owned();

    for target in targets {
        if let Some(count) = target.0.strip_prefix('-').and_then(|n| n.parse().ok()) {
            limit = Some(count);
        } else if let Some(path) = existing_path(&target, repo, invoked_from)
            && repo.rev_parse_single(target.0.as_str()).is_err()
        {
            paths.push(path);
        } else if is_unsupported_set(&target) {
            return Err(bad_input(format!("'{target}' is not supported"))
                .hint("Use `<a>..<b>` for the commits that are in `<b>` but not in `<a>`, and `<commit> -1` for a single one.")
                .into());
        } else if let Some((from, to, _)) = split_range(&target, invoked_from) {
            for (side, commits) in [(from, &mut hidden), (to, &mut tips)] {
                commits.push(find_commit(&side)?.ok_or_else(|| {
                    bad_input(format!("Could not find commit or branch: '{side}'"))
                        .hint("Run `but branch list --all <text>` to search for a branch.")
                })?);
            }
            empty_message.push_str(&format!(" in '{target}'"));
        } else if let Some(commit) = find_commit(&target)? {
            tips.push(commit);
        } else if target.0.contains(['*', '?']) {
            paths.push(path_from_root(&target, invoked_from)?);
        } else {
            return Err(bad_input(format!("Could not find commit, branch or path: '{target}'"))
                .hint(format!("Run `but branch list --all <text>` to search for a branch. If it's a path that no longer exists, run `but log -- {}`.", shell_quote(&target.0)))
                .into());
        }
    }
    for path in paths_after_dashes {
        paths.push(path_from_root(&path, invoked_from)?);
    }

    if tips.is_empty() {
        match repo.head()?.try_into_peeled_id()? {
            Some(head) => tips.push(head.detach()),
            None => empty_message.push_str(" yet"),
        }
    }
    if !paths.is_empty() && !tips.is_empty() {
        empty_message.push_str(&format!(" changed '{}'", paths.join("' or '")));
    }

    let is_default_limit = limit.is_none() && hidden.is_empty();
    Ok(History {
        tips,
        hidden,
        // Names like `[slug]` are more common than such a pattern.
        paths: paths
            .into_iter()
            .map(|path| path.replace('[', "\\[").into())
            .collect(),
        limit: is_default_limit
            .then_some(DEFAULT_LIMIT)
            .or(limit.map(NonZeroUsize::get)),
        is_default_limit,
        empty_message,
    })
}

/// `target` as a path from the root of the checkout, if it exists. As for uncommitted changes, it
/// can be given from there too, not only from the current directory.
fn existing_path(
    target: &CliIdArg,
    repo: &gix::Repository,
    invoked_from: &InvokedFrom,
) -> Option<String> {
    // Don't take an empty shell variable for the current directory.
    if target.0.is_empty() {
        return None;
    }
    let directory = invoked_from.directory.as_ref()?;
    let root = repo.workdir()?;
    [target.0.as_str(), root.join(&target.0).to_str()?]
        .into_iter()
        .filter_map(|path| directory.path_from_root(path))
        .find(|path| root.join(path).symlink_metadata().is_ok())
}

/// `path`, which may not exist any more, as a path from the root of the checkout.
fn path_from_root(path: &CliIdArg, invoked_from: &InvokedFrom) -> CliResult<String> {
    if path.0.starts_with(':') || path.0.is_empty() {
        return Err(bad_input(format!("'{path}' is not a path"))
            .hint(format!(
                "Name files, directories or patterns like `*.rs`, or run `git log <branch> -- '{path}'`."
            ))
            .into());
    }
    let directory = invoked_from.directory.as_ref();
    let path = directory
        .and_then(|directory| directory.path_from_root(&path.0))
        .ok_or_else(|| {
            bad_input(format!("'{path}' is outside of the repository"))
                .hint("Paths are relative to the current directory.")
        })?;
    Ok(path)
}

/// Whether Git reads `target` as a set of commits in another way than `<a>..<b>`. Taken for a
/// single commit, it would show more than asked for.
fn is_unsupported_set(target: &CliIdArg) -> bool {
    let target = &target.0;
    target.starts_with('^') || ["...", "^!", "^@"].iter().any(|it| target.contains(it))
}

fn run<'a>(
    ctx: &'a Context,
    repo: &gix::Repository,
    id_map: &IdMap,
    history: History,
    details: Details,
) -> CliResult<LogOutcome<'a>> {
    let repo = &repo.clone().for_tree_diffing()?;
    let mut branches = branches_by_commit(repo)?;
    let mut commits = Vec::new();
    let mut has_more = false;

    let walk = repo
        .rev_walk(history.tips)
        .with_hidden(history.hidden)
        .sorting(Sorting::ByCommitTime(CommitTimeOrder::NewestFirst))
        .all()?;
    for info in walk {
        let info = info?;
        let commit = but_core::Commit::from_id(info.id())?;
        let message = commit.message.as_bstr();
        if is_managed_workspace_by_message(message) || is_padding_by_message(message) {
            continue;
        }
        let parents = info.parent_ids.to_vec();
        if !history.paths.is_empty() && !changed_paths(repo, info.id, &parents, &history.paths)? {
            continue;
        }
        if history.limit == Some(commits.len()) {
            has_more = true;
            break;
        }

        let changes = if (details.verbose || details.patch) && parents.len() < 2 {
            changes_to_parent(repo, parents.first().copied(), info.id, &history.paths)?
        } else {
            Vec::new()
        };
        commits.push(LogCommit {
            id: info.id,
            short_sha: shorten_object_id(repo, info.id),
            change_id: id_map.change_id_ref(info.id).cloned(),
            branches: branches.remove(&info.id).unwrap_or_default(),
            changes,
            is_conflicted: commit.is_conflicted(),
            parents,
            message: but_core::commit::strip_conflict_markers(message),
            author: commit.inner.author,
        });
    }

    Ok(LogOutcome {
        ctx,
        commits,
        has_more,
        is_default_limit: history.is_default_limit,
        empty_message: history.empty_message,
        details,
    })
}

fn changes_to_parent(
    repo: &gix::Repository,
    parent: Option<gix::ObjectId>,
    commit: gix::ObjectId,
    paths: &[BString],
) -> CliResult<Vec<TreeChange>> {
    let changes = but_core::diff::tree_changes(repo, parent, commit);
    if let (Err(_), Some(parent)) = (&changes, parent) {
        // Detecting renames reads files, which a partial clone may lack.
        ensure_files_available(repo, parent, commit)?;
        ensure_files_available(repo, commit, parent)?;
    }
    let mut changes: Vec<TreeChange> = changes?.into_iter().map(Into::into).collect();
    changes.retain(|change| is_change_in(change, paths));

    // Files that a partial clone lacks would look like files without changed lines.
    let is_missing = |state: ChangeState| {
        state.kind != EntryKind::Commit && !repo.has_object(state.id).unwrap_or(false)
    };
    let missing = changes.iter().find(|change| {
        let status = but_core::TreeStatus::from(change.status.clone());
        let previous = status.previous_state_and_path().map(|(state, _)| state);
        status.state().is_some_and(is_missing) || previous.is_some_and(is_missing)
    });
    if let Some(TreeChange { path_bytes, .. }) = missing {
        let commit = shorten_object_id(repo, commit);
        return Err(bad_input(format!(
            "This partial clone hasn't downloaded '{path_bytes}' of commit {commit}"
        ))
        .hint("Run `git log --stat <branch> -- <path>` to download the files of the commits it shows, then try again.")
        .into());
    }
    Ok(changes)
}

/// The local and remote branches that point at each commit, without those GitButler manages.
fn branches_by_commit(
    repo: &gix::Repository,
) -> anyhow::Result<HashMap<gix::ObjectId, Vec<FullName>>> {
    let mut branches = HashMap::<_, Vec<_>>::new();
    let references = repo.references()?;
    for reference in references
        .local_branches()?
        .chain(references.remote_branches()?)
        .filter_map(Result::ok)
    {
        let name = reference.name();
        // `origin/HEAD` is symbolic and has no ID of its own.
        if let Some(id) = reference.try_id()
            && !is_technical_branch_name(name.shorten())
        {
            branches
                .entry(id.detach())
                .or_default()
                .push(name.to_owned());
        }
    }
    Ok(branches)
}

/// The directory that the pattern `path` looks in, or `path` itself if it isn't a pattern.
fn without_pattern(path: &BStr) -> &BStr {
    match path.find_byteset(b"*?\\") {
        Some(end) => path[..path[..end].rfind_byte(b'/').unwrap_or(0)].as_bstr(),
        None => path,
    }
}

/// What `tree` has at `path`, or itself if that is empty.
fn entry_at(
    tree: &gix::Tree<'_>,
    path: &BStr,
) -> anyhow::Result<Option<(EntryMode, gix::ObjectId)>> {
    let mut entry = (EntryMode::from(EntryKind::Tree), tree.id);
    for name in path.split_str("/").filter(|name| !name.is_empty()) {
        // Nothing is in a file, and what is in a submodule isn't in this repository.
        if !entry.0.is_tree() {
            return Ok(None);
        }
        let tree = tree.repo().find_tree(entry.1)?;
        let Some(next) = tree.find_entry(name) else {
            return Ok(None);
        };
        entry = (next.mode(), next.object_id());
    }
    Ok(Some(entry))
}

/// Whether `commit` has something else at one of `paths` than each of its `parents`.
fn changed_paths(
    repo: &gix::Repository,
    commit: gix::ObjectId,
    parents: &[gix::ObjectId],
    paths: &[BString],
) -> anyhow::Result<bool> {
    let tree_of = |commit: gix::ObjectId| -> anyhow::Result<_> {
        let tree = but_core::Commit::from_id(commit.attach(repo))?.tree_id_or_auto_resolution()?;
        Ok(repo.find_tree(tree)?)
    };
    let tree = tree_of(commit)?;
    let differs_from = |parent: &gix::Tree<'_>| -> anyhow::Result<bool> {
        let mut patterns = Vec::new();
        for path in paths {
            let fixed = without_pattern(path.as_bstr());
            if entry_at(parent, fixed)? == entry_at(&tree, fixed)? {
                continue;
            }
            if fixed == path {
                return Ok(true);
            }
            patterns.push(path);
        }
        if patterns.is_empty() {
            return Ok(false);
        }
        // Detecting renames would read the files.
        let options = gix::diff::Options::default().with_rewrites(None);
        let changes = repo.diff_tree_to_tree(parent, &tree, options)?;
        Ok(changes.iter().any(|change| {
            let file = change.location().to_owned();
            patterns.iter().any(|path| is_file_in(&file, path))
        }))
    };
    if parents.is_empty() {
        return differs_from(&repo.empty_tree());
    }
    for parent in parents {
        if !differs_from(&tree_of(*parent)?)? {
            return Ok(false);
        }
    }
    Ok(true)
}

#[must_use]
pub struct LogOutcome<'a> {
    ctx: &'a Context,
    commits: Vec<LogCommit>,
    /// Whether a limit left out commits.
    has_more: bool,
    is_default_limit: bool,
    empty_message: String,
    details: Details,
}

struct LogCommit {
    id: gix::ObjectId,
    short_sha: String,
    /// Set if the commit is in the workspace.
    change_id: Option<ChangeIdWithShortId>,
    author: gix::actor::Signature,
    message: BString,
    branches: Vec<FullName>,
    is_conflicted: bool,
    parents: Vec<gix::ObjectId>,
    /// The changes to the parent, which only merge commits have more than one of. Empty for those,
    /// and unless `details` need them.
    changes: Vec<TreeChange>,
}

impl LogCommit {
    fn write_header(
        &self,
        details: Details,
        out: &mut dyn WriteWithUtils,
        t: &Theme,
    ) -> anyhow::Result<()> {
        let (id, sha_note) = match &self.change_id {
            Some(change_id) => (
                t.change_id.paint(change_id.padded_short_id()),
                format!(" (sha {})", self.short_sha),
            ),
            None => (t.commit_id.paint(&self.short_sha), String::new()),
        };
        let mut labels = String::new();
        for branch in &self.branches {
            let style = match branch.category() {
                Some(Category::RemoteBranch) => t.remote_branch,
                _ => t.local_branch,
            };
            labels.push_str(&format!(
                " [{}]",
                style.paint(branch.shorten().to_str_lossy())
            ));
        }
        if self.is_conflicted {
            labels.push_str(&format!(" {}", t.error.paint("{conflicted}")));
        }
        let message = self.message.to_str_lossy();
        let title = MessageRef::from_bytes(&self.message).summary();
        let title = if title.is_empty() {
            "(no message)".into()
        } else {
            title.to_str_lossy()
        };

        if details.oneline {
            writeln!(out, "{id}{labels} {title}")?;
        } else {
            let date = self.author.time.format_or_unix(CLI_DATE);
            writeln!(
                out,
                "{} {id} {} {}{labels}",
                t.info.paint("●"),
                self.author.name,
                t.hint.paint(format!("{date}{sha_note}")),
            )?;
            if details.verbose || details.patch {
                if self.parents.len() > 1 {
                    let note = format!("Merge, see `but diff {}`", self.short_sha);
                    writeln!(out, "    {}\n", t.hint.paint(note))?;
                }
                for line in message.trim_end().lines() {
                    writeln!(out, "{}", format!("    {line}").trim_end())?;
                }
            } else {
                writeln!(out, "    {title}")?;
            }
        }
        Ok(())
    }

    fn changes_with_patches(&self, ctx: &Context) -> Vec<Change> {
        self.changes
            .iter()
            .map(|change| tree_change_to_change(ctx, change.clone()))
            .collect()
    }
}

fn file_stats(changes: &[Change]) -> Vec<FileStat> {
    changes.chunks(1).map(FileStat::new).collect()
}

impl CliOutputHuman for LogOutcome<'_> {
    fn on_human(
        self,
        out: &mut dyn WriteWithUtils,
        _agent: bool,
        t: &'static Theme,
    ) -> anyhow::Result<()> {
        if self.commits.is_empty() {
            writeln!(out, "{}", self.empty_message)?;
            return Ok(());
        }

        let count = self.commits.len();
        let strings = Strings::default();
        let syntax_set = LazyCell::new(load_syntax_set);
        let syntax_theme = t.load_syntax_highlighting_theme()?;
        for (index, commit) in self.commits.into_iter().enumerate() {
            if index > 0 && (self.details.verbose || self.details.patch) {
                writeln!(out)?;
            }
            commit.write_header(self.details, out, t)?;
            if commit.changes.is_empty() {
                continue;
            }
            if self.details.verbose {
                writeln!(out)?;
                let files = file_stats(&commit.changes_with_patches(self.ctx));
                write_stat(&files, &[], false, t, &mut DiffWriter { out, theme: t })?;
            }
            if self.details.patch {
                writeln!(out)?;
                diff_rendering::render_changes(
                    commit.changes,
                    self.ctx,
                    t,
                    &mut IdGen::new(strings.clone()),
                    diff_rendering::Options {
                        skip_line_stats: true,
                        ..Default::default()
                    },
                    &mut WithSyntaxHighlighting::new(
                        DiffWriter { out, theme: t },
                        strings.clone(),
                        &syntax_set,
                        &syntax_theme,
                    ),
                )?;
            }
        }

        if self.has_more && self.is_default_limit {
            let notice = format!("Showing the newest {count} commits. Use `-n <count>` for more.");
            // Keep it out of what is piped to other tools.
            if out.is_paged() {
                writeln!(out, "\n{}", t.hint.paint(notice))?;
            } else {
                print_err_infallible(format!("{}\n", t.hint.paint(notice)));
            }
        }
        Ok(())
    }
}

/// The output of `but log --json`.
#[derive(serde::Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct LogJson {
    /// The commits, newest first. A commit can be newer than when it was authored.
    commits: Vec<LogCommitJson>,
    /// Whether there are older commits that the limit left out.
    has_more: bool,
}

/// A commit in the output of `but log --json`.
#[derive(serde::Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
struct LogCommitJson {
    /// The ID to pass to other commands: a CLI ID in the workspace, a short SHA outside of it.
    cli_id: String,
    /// The change ID, only for commits in the workspace.
    #[serde(skip_serializing_if = "Option::is_none")]
    change_id: Option<ChangeIdString>,
    commit_id: HexHash,
    /// More than one for a merge commit.
    parent_ids: Vec<HexHash>,
    /// When the commit was authored, in RFC 3339 format.
    created_at: String,
    /// The whole message.
    message: String,
    author_name: String,
    author_email: String,
    conflicted: bool,
    /// The local and remote branches that point at the commit.
    branches: Vec<String>,
    /// The changed files, only with `--verbose`. Empty for merge commits.
    #[serde(skip_serializing_if = "Option::is_none")]
    files: Option<Vec<FileStat>>,
    /// The changes with their hunks, only with `--patch`. Empty for merge commits.
    #[serde(skip_serializing_if = "Option::is_none")]
    changes: Option<Vec<Change>>,
}

impl CliOutput for LogOutcome<'_> {
    type Json = LogJson;

    fn on_json(self) -> LogJson {
        let commits = self
            .commits
            .into_iter()
            .map(|commit| {
                let changes = commit.changes_with_patches(self.ctx);
                LogCommitJson {
                    files: self.details.verbose.then(|| file_stats(&changes)),
                    changes: self.details.patch.then_some(changes),
                    cli_id: match &commit.change_id {
                        Some(change_id) => change_id.padded_short_id(),
                        None => commit.short_sha,
                    },
                    change_id: commit.change_id.map(|id| ChangeIdString(id.change_id)),
                    commit_id: HexHash(commit.id),
                    parent_ids: commit.parents.into_iter().map(HexHash).collect(),
                    created_at: gix_time_to_rfc3339(&commit.author.time),
                    message: commit.message.to_str_lossy().into_owned(),
                    author_name: commit.author.name.to_string(),
                    author_email: commit.author.email.to_string(),
                    conflicted: commit.is_conflicted,
                    branches: commit
                        .branches
                        .iter()
                        .map(|branch| branch.shorten().to_string())
                        .collect(),
                }
            })
            .collect();
        LogJson {
            commits,
            has_more: self.has_more,
        }
    }
}

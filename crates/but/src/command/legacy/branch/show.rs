use super::super::FileChange;
use bstr::ByteSlice;
use but_ctx::Context;
use but_llm::ChatMessage;
use tracing::instrument;

use crate::{
    CliResult, IdMap,
    args::atoms::{BranchArg, CliIdArg},
    command::legacy::workspace_target,
    theme::{self, Paint},
    utils::{
        CliOutput, CliOutputHuman, WriteWithUtils, get_change_id_for_commit, shorten_object_id,
    },
};

pub fn show(
    ctx: &mut Context,
    branch_arg: CliIdArg,
    review: bool,
    show_files: bool,
    generate_ai_summary: bool,
    check_merge: bool,
) -> CliResult<ShowOutcome> {
    let (branch_arg, id_map) = {
        let guard = ctx.exclusive_worktree_access();
        let id_map = IdMap::new_from_context(ctx, guard.read_permission(), None)?;
        let repo = ctx.repo.get()?;
        let branch_arg = branch_arg
            .try_resolve_branch(&repo, &id_map)?
            .unwrap_or(BranchArg(branch_arg.0));
        (branch_arg, id_map)
    };

    let commits = get_commits_ahead(ctx, &branch_arg, show_files, &id_map)?;

    let uncommitted_files = get_uncommitted_files(ctx, &branch_arg)?;

    let branch_name = &branch_arg.0;

    let reviews = if review {
        crate::command::legacy::forge::review::get_review_map(
            ctx,
            Some(but_forge::CacheConfig::CacheOnly),
        )?
        .get(branch_name)
        .cloned()
        .unwrap_or_default()
    } else {
        Vec::new()
    };

    let ai_summary = if generate_ai_summary {
        let git_config = gix::config(None, &gix::open::Options::default())?;
        Some(generate_branch_summary(branch_name, &commits, &git_config)?)
    } else {
        None
    };

    let merge_check = if check_merge {
        Some(check_merge_conflicts(ctx, branch_name, &id_map)?)
    } else {
        None
    };

    Ok(ShowOutcome {
        branch_name: branch_name.clone(),
        commits,
        uncommitted_files,
        reviews,
        ai_summary,
        merge_check,
    })
}

#[must_use]
pub struct ShowOutcome {
    branch_name: String,
    commits: Vec<CommitInfo>,
    uncommitted_files: Vec<String>,
    reviews: Vec<but_forge::ForgeReview>,
    ai_summary: Option<String>,
    merge_check: Option<MergeCheck>,
}

impl CliOutputHuman for ShowOutcome {
    fn on_human(
        self,
        out: &mut dyn WriteWithUtils,
        _agent: bool,
        _theme: &'static theme::Theme,
    ) -> anyhow::Result<()> {
        output_human(
            &self.branch_name,
            &self.commits,
            &self.uncommitted_files,
            &self.reviews,
            self.ai_summary.as_deref(),
            self.merge_check.as_ref(),
            out,
        )
    }
}

impl CliOutput for ShowOutcome {
    type Json = BranchShowJson;

    fn on_json(self) -> BranchShowJson {
        let ShowOutcome {
            branch_name,
            commits,
            uncommitted_files,
            reviews,
            ai_summary,
            merge_check,
        } = self;
        let reviews = reviews
            .into_iter()
            .map(|r| ReviewJson {
                number: r.number,
                url: r.html_url,
                unit_symbol: r.unit_symbol,
                title: r.title,
                body: r.body,
                draft: r.draft,
            })
            .collect();

        BranchShowJson {
            branch: branch_name,
            commits_ahead: commits.len(),
            commits,
            uncommitted_files,
            reviews,
            ai_summary,
            merge_check,
        }
    }
}

/// The output of `but branch show --json`.
#[derive(serde::Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct BranchShowJson {
    branch: String,
    /// The number of commits on the branch that the target does not have.
    commits_ahead: usize,
    /// The commits on the branch that the target does not have, newest first.
    commits: Vec<CommitInfo>,
    /// The paths of the uncommitted files assigned to the branch.
    uncommitted_files: Vec<String>,
    /// The reviews of the branch, only filled in with `--review`.
    reviews: Vec<ReviewJson>,
    /// An AI summary of the branch, only present with `--ai`.
    #[serde(skip_serializing_if = "Option::is_none")]
    ai_summary: Option<String>,
    /// Whether the branch merges cleanly into the target, only present with `--check`.
    #[serde(skip_serializing_if = "Option::is_none")]
    merge_check: Option<MergeCheck>,
}

/// A review, such as a pull request, of a branch.
#[derive(serde::Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
struct ReviewJson {
    number: i64,
    url: String,
    /// The symbol the forge puts before review numbers, such as `#` for GitHub pull requests.
    unit_symbol: String,
    title: String,
    body: Option<String>,
    draft: bool,
}

/// The result of checking whether a branch merges cleanly into the target.
#[derive(Debug, serde::Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
struct MergeCheck {
    merges_cleanly: bool,
    conflicting_files: Vec<ConflictingFile>,
}

/// A file that conflicts when merging the branch into the target.
#[derive(Debug, serde::Serialize, schemars::JsonSchema)]
struct ConflictingFile {
    path: String,
    /// The commits on the branch that change the file.
    branch_commits: Vec<CommitRef>,
    /// The commits on the target that change the file.
    upstream_commits: Vec<CommitRef>,
}

/// A commit that touches a conflicting file.
#[derive(Debug, serde::Serialize, schemars::JsonSchema)]
struct CommitRef {
    #[serde(skip)]
    #[allow(dead_code)]
    object_id: gix::ObjectId,
    #[serde(skip)]
    change_id: but_core::ChangeId,
    /// The full commit hash.
    sha: String,
    short_sha: String,
    /// The stable change-ID ref shown by `but status`, when the commit has one.
    cli_id: Option<String>,
    /// The first line of the commit message.
    message: String,
    author_name: String,
    /// The commit time in seconds since the Unix epoch.
    timestamp: i64,
}

// TODO(perf): re-write with `gix`, just avoid duplicate work there (get_merge_conflict_paths) isn't needed.
// TODO(perf): re-write this to use a graph that includes all branches from the listing, needs a listing that uses
//             the graph.
fn check_merge_conflicts(
    ctx: &Context,
    branch_name: &str,
    id_map: &IdMap,
) -> CliResult<MergeCheck> {
    use but_core::RepositoryExt;

    let guard = ctx.shared_worktree_access();
    let repo = ctx.repo.get()?;
    let branch = BranchArg(branch_name.to_owned()).resolve_branch(&repo)?;

    let (merge_base, target) = workspace_target::merge_base_with_target_with_perm(
        ctx,
        guard.read_permission(),
        branch.head,
    )?;
    let merge_repo = ctx.clone_repo_for_merging_non_persisting()?;
    let merge_base_tree_id = repo.find_commit(merge_base)?.tree_id()?.detach();
    let target_tree_id = repo.find_commit(target.oid())?.tree_id()?.detach();
    let branch_tree_id = repo.find_commit(branch.head)?.tree_id()?.detach();

    let merges_cleanly =
        merge_repo.merges_cleanly(merge_base_tree_id, target_tree_id, branch_tree_id)?;

    let mut conflicting_files = Vec::new();

    if !merges_cleanly {
        let conflict_paths =
            get_merge_conflict_paths(&repo, merge_base_tree_id, target_tree_id, branch_tree_id)?;

        // For each conflicting file, find which commits on both sides modified it
        for path in conflict_paths {
            let branch_commits =
                find_commits_modifying_file(&repo, id_map, &path, merge_base, branch.head)?;

            let upstream_commits =
                find_commits_modifying_file(&repo, id_map, &path, merge_base, target.oid())?;

            conflicting_files.push(ConflictingFile {
                path,
                branch_commits,
                upstream_commits,
            });
        }
    }

    Ok(MergeCheck {
        merges_cleanly,
        conflicting_files,
    })
}

fn get_merge_conflict_paths(
    gix_repo: &gix::Repository,
    base_tree: gix::ObjectId,
    ours_tree: gix::ObjectId,
    theirs_tree: gix::ObjectId,
) -> Result<Vec<String>, anyhow::Error> {
    use but_core::RepositoryExt;

    let (options, conflict_kind) = gix_repo.merge_options_fail_fast()?;
    let merge_result = gix_repo.merge_trees(
        base_tree,
        ours_tree,
        theirs_tree,
        gix_repo.default_merge_labels(),
        options,
    )?;

    let mut paths = Vec::new();

    if merge_result.has_unresolved_conflicts(conflict_kind) {
        for conflict in merge_result.conflicts.iter() {
            if conflict.is_unresolved(conflict_kind) {
                let path = gix::path::from_bstr(conflict.ours.location())?
                    .to_string_lossy()
                    .to_string();
                paths.push(path);
            }
        }
    }

    Ok(paths)
}

// TODO(perf): we need a common mechanism for doing this and let it create a per-commit cache per repository.
fn find_commits_modifying_file(
    repo: &gix::Repository,
    id_map: &IdMap,
    path: &str,
    from_commit: gix::ObjectId,
    to_commit: gix::ObjectId,
) -> Result<Vec<CommitRef>, anyhow::Error> {
    use gix::prelude::ObjectIdExt as _;

    let traversal = to_commit
        .attach(repo)
        .ancestors()
        .with_hidden(Some(from_commit))
        .all()?;

    let mut commits = Vec::new();
    let path = path.as_bytes().as_bstr();

    for info in traversal {
        let info = info?;
        let commit = repo.find_commit(info.id)?;
        let commit = commit.decode()?;

        let modified_file = but_core::diff::commit_changes(info.id())?
            .into_tree_changes()
            .into_iter()
            .any(|change| {
                change.path.as_bstr() == path
                    || change.previous_path().is_some_and(|prev| prev == path)
            });

        if modified_file {
            let author = commit.author()?;
            commits.push(CommitRef {
                object_id: info.id,
                change_id: match id_map.change_id_ref(info.id).map(|c| c.change_id.clone()) {
                    Some(id) => id,
                    None => get_change_id_for_commit(repo, info.id)?,
                },
                sha: info.id.to_string(),
                short_sha: shorten_object_id(repo, info.id),
                cli_id: id_map
                    .change_id_ref(info.id)
                    .map(|change_id| change_id.padded_short_id()),
                message: super::super::commit_summary(&commit),
                author_name: author.name.to_str_lossy().to_string(),
                timestamp: commit.committer()?.time()?.seconds,
            });
        }
    }

    Ok(commits)
}

fn get_commits_ahead(
    ctx: &Context,
    branch_arg: &BranchArg,
    show_files: bool,
    id_map: &IdMap,
) -> CliResult<Vec<CommitInfo>> {
    use gix::prelude::ObjectIdExt as _;

    let guard = ctx.shared_worktree_access();
    let repo = ctx.repo.get()?;
    let branch = branch_arg.resolve_branch(&repo)?;

    // Workspace branches are buckets, not the entire history back to the target.
    let branch_base = crate::legacy::workspace::applied_stacks(ctx)?
        .iter()
        .find_map(|stack| stack.branch(&branch_arg.0))
        .map(|branch| branch.base_commit);
    let merge_base = match branch_base {
        Some(base) => base,
        None => {
            workspace_target::merge_base_with_target_with_perm(
                ctx,
                guard.read_permission(),
                branch.head,
            )?
            .0
        }
    };

    let traversal = branch
        .head
        .attach(&repo)
        .ancestors()
        .with_hidden(Some(merge_base))
        .all()?;

    let mut commits = Vec::new();
    for info in traversal {
        let info = info?;
        let commit = repo.find_commit(info.id)?;
        let commit = commit.decode()?;
        let author = commit.author()?;
        let changes = but_core::diff::commit_changes(info.id())?;
        let stats = changes.compute_line_stats(&repo)?;

        let files = if show_files {
            changes
                .clone()
                .into_tree_changes()
                .into_iter()
                .map(|change| super::super::file_change_from_tree_change(&repo, change))
                .collect::<Result<Vec<_>, _>>()?
        } else {
            Vec::new()
        };

        commits.push(CommitInfo {
            object_id: info.id,
            change_id: match id_map.change_id_ref(info.id).map(|c| c.change_id.clone()) {
                Some(id) => id,
                None => get_change_id_for_commit(&repo, info.id)?,
            },
            sha: info.id.to_string(),
            short_sha: shorten_object_id(&repo, info.id),
            cli_id: id_map
                .change_id_ref(info.id)
                .map(|change_id| change_id.padded_short_id()),
            message: super::super::commit_summary(&commit),
            author_name: author.name.to_str_lossy().to_string(),
            author_email: author.email.to_str_lossy().to_string(),
            timestamp: commit.committer()?.time()?.seconds,
            files_changed: usize::try_from(stats.files_changed).unwrap_or(usize::MAX),
            insertions: usize::try_from(stats.lines_added).unwrap_or(usize::MAX),
            deletions: usize::try_from(stats.lines_removed).unwrap_or(usize::MAX),
            files,
        });
    }

    Ok(commits)
}

fn get_uncommitted_files(ctx: &mut Context, branch_arg: &BranchArg) -> anyhow::Result<Vec<String>> {
    use std::collections::BTreeMap;

    use bstr::{BString, ByteSlice};
    use but_hunk_assignment::HunkAssignment;

    let stack = branch_arg.try_resolve_stack(ctx)?;

    if let Some(stack) = stack
        && let Some(stack_id) = stack.id
    {
        let worktree_changes = but_api::diff::changes_in_worktree(
            ctx,
            but_api::commit::json::ChangesSource::Head,
            true,
        )?;

        let mut by_file: BTreeMap<BString, Vec<HunkAssignment>> = BTreeMap::new();
        for assignment in worktree_changes.assignments {
            by_file
                .entry(assignment.path_bytes.clone())
                .or_default()
                .push(assignment);
        }

        // Collect files that have hunks assigned to this stack
        // These are the "uncommitted" files for the stack
        let mut uncommitted: Vec<String> = Vec::new();
        for (path, assignments) in &by_file {
            let has_stack_assignment = assignments.iter().any(|a| a.stack_id == Some(stack_id));
            if has_stack_assignment {
                uncommitted.push(path.to_str_lossy().to_string());
            }
        }

        Ok(uncommitted)
    } else {
        // Branch is not in workspace, so no uncommitted files
        Ok(vec![])
    }
}

/// A commit on the branch.
#[derive(Debug, serde::Serialize, schemars::JsonSchema)]
struct CommitInfo {
    #[serde(skip)]
    #[allow(dead_code)]
    object_id: gix::ObjectId,
    #[serde(skip)]
    change_id: but_core::ChangeId,
    /// The full commit hash.
    sha: String,
    short_sha: String,
    /// The stable change-ID ref shown by `but status`, when the commit has one.
    cli_id: Option<String>,
    message: String,
    author_name: String,
    author_email: String,
    timestamp: i64,
    files_changed: usize,
    insertions: usize,
    deletions: usize,
    /// The changed files, only filled in with `--files`.
    files: Vec<FileChange>,
}

#[instrument(skip(commits, git_config))]
fn generate_branch_summary(
    branch_name: &str,
    commits: &[CommitInfo],
    git_config: &gix::config::File,
) -> anyhow::Result<String> {
    use but_llm::LLMProvider;

    let llm = LLMProvider::from_git_config(git_config).ok_or_else(|| {
        anyhow::anyhow!(
            "AI is not configured. Set up a provider with `but config ai` or in the GitButler settings."
        )
    })?;

    let mut prompt = format!(
        "Please provide a concise summary (2-3 sentences) of what this branch '{branch_name}' accomplishes based on the following commits:\n\n"
    );

    for commit in commits {
        prompt.push_str(&format!("- {}: {}\n", commit.short_sha, commit.message));
        if !commit.files.is_empty() {
            prompt.push_str("  Files changed:\n");
            for file in &commit.files {
                prompt.push_str(&format!(
                    "    {} ({}, +{}, -{})\n",
                    file.path, file.status, file.insertions, file.deletions
                ));
            }
        }
        prompt.push('\n');
    }

    prompt.push_str(
        "\nProvide a brief, professional summary focusing on the overall purpose and impact of these changes.",
    );
    prompt.push_str(
        "\nHere is a good example:\n\nAdd an --ai flag to the branch show command to allow generating an \nAI-powered summary of a branch's commits. This allows the user to see\nat a glance what the branch is about without reading all commit messages.\n");

    let system_message = "You are a helpful assistant that summarizes Git branch changes.";
    let chat_messages = vec![ChatMessage::User(prompt)];

    let response = llm.response(system_message, chat_messages, &llm.model_or_default())?;

    let summary = response.unwrap_or_default().trim().to_string();

    Ok(summary)
}

fn output_human(
    branch_name: &str,
    commits: &[CommitInfo],
    uncommitted_files: &[String],
    reviews: &[but_forge::ForgeReview],
    ai_summary: Option<&str>,
    merge_check: Option<&MergeCheck>,
    out: &mut dyn std::fmt::Write,
) -> anyhow::Result<()> {
    use std::fmt::Write;

    let t = theme::get();

    let mut buf = String::new();

    let reviews_str = if !reviews.is_empty() {
        let review_numbers = reviews
            .iter()
            .map(|r| format!("{}{}", r.unit_symbol, r.number))
            .collect::<Vec<String>>()
            .join(", ");
        t.info.paint(format!(" ({review_numbers})"))
    } else {
        t.default.paint("")
    };

    writeln!(
        buf,
        "{} {}{} ({} commits ahead)",
        t.important.paint("Branch:"),
        t.local_branch.paint(branch_name),
        reviews_str,
        t.info.paint(commits.len().to_string()),
    )?;
    writeln!(buf)?;

    if commits.is_empty() {
        writeln!(buf, "No commits ahead of base branch.")?;
    } else {
        for (i, commit) in commits.iter().enumerate() {
            writeln!(
                buf,
                "{} {}",
                theme::Commit(commit.change_id.clone()),
                commit.message
            )?;
            writeln!(
                buf,
                "    {} by {}",
                t.hint.paint(format_timestamp(commit.timestamp)),
                t.hint.paint(&commit.author_name)
            )?;

            let stats_str = format!(
                "{} file{} changed, {} insertion{}, {} deletion{}",
                commit.files_changed,
                if commit.files_changed == 1 { "" } else { "s" },
                commit.insertions,
                if commit.insertions == 1 { "" } else { "s" },
                commit.deletions,
                if commit.deletions == 1 { "" } else { "s" }
            );
            writeln!(buf, "    {}", t.hint.paint(stats_str))?;

            if !commit.files.is_empty() {
                writeln!(buf)?;
                for file in &commit.files {
                    let status_color = match file.status.as_str() {
                        "added" => t.addition.paint(&file.path),
                        "deleted" => t.deletion.paint(&file.path),
                        "modified" => t.modification.paint(&file.path),
                        _ => t.default.paint(&file.path),
                    };

                    let change_str = if file.status == "added" {
                        format!("    {} (new file, +{})", status_color, file.insertions)
                    } else if file.status == "deleted" {
                        format!("    {} (deleted, -{})", status_color, file.deletions)
                    } else {
                        format!(
                            "    {} (+{}, -{})",
                            status_color, file.insertions, file.deletions
                        )
                    };

                    writeln!(buf, "{change_str}")?;
                }
            }

            if i < commits.len() - 1 {
                writeln!(buf)?;
            }
        }
    }

    if !uncommitted_files.is_empty() {
        writeln!(buf)?;
        writeln!(buf)?;
        writeln!(buf, "{}", t.important.paint("Uncommitted Files:"))?;
        for file in uncommitted_files {
            writeln!(buf, "  {}", t.attention.paint(file))?;
        }
    }

    if !reviews.is_empty() {
        writeln!(buf)?;
        writeln!(buf)?;
        writeln!(buf, "{}", t.important.paint("Reviews:"))?;
        for review in reviews {
            writeln!(buf)?;
            writeln!(
                buf,
                "  {} {}{}",
                t.hint.paint("PR/MR:"),
                review.unit_symbol,
                review.number
            )?;
            writeln!(buf, "  {} {}", t.hint.paint("Title:"), review.title)?;
            writeln!(
                buf,
                "  {} {}",
                t.hint.paint("URL:"),
                t.link.paint(&review.html_url)
            )?;

            if let Some(body) = &review.body
                && !body.is_empty()
            {
                writeln!(buf, "  {}", t.hint.paint("Description:"))?;
                for line in body.lines() {
                    writeln!(buf, "    {line}")?;
                }
            }

            if review.draft {
                writeln!(
                    buf,
                    "  {} {}",
                    t.hint.paint("Status:"),
                    t.attention.paint("Draft")
                )?;
            }
        }
    }

    if let Some(summary) = ai_summary {
        writeln!(buf)?;
        writeln!(buf)?;
        writeln!(buf, "{}", t.info.paint("AI Summary:"))?;
        writeln!(buf, "{summary}")?;
        writeln!(buf)?;
    }

    if let Some(check) = merge_check {
        writeln!(buf)?;
        writeln!(buf)?;
        if check.merges_cleanly {
            writeln!(
                buf,
                "{} {}",
                t.important.paint("Merge Check:"),
                t.success.paint("Merges cleanly into upstream")
            )?;
        } else {
            writeln!(
                buf,
                "{} {}",
                t.important.paint("Merge Check:"),
                t.error.paint("Conflicts detected"),
            )?;
            writeln!(buf)?;
            writeln!(
                buf,
                "  {} file{} conflict{}:",
                check.conflicting_files.len(),
                if check.conflicting_files.len() == 1 {
                    ""
                } else {
                    "s"
                },
                if check.conflicting_files.len() == 1 {
                    "s"
                } else {
                    ""
                }
            )?;
            writeln!(buf)?;

            for file in &check.conflicting_files {
                writeln!(buf, "  {}", t.attention.paint(&file.path))?;

                if !file.branch_commits.is_empty() {
                    writeln!(buf, "    Modified by this branch:")?;
                    for commit in &file.branch_commits {
                        writeln!(
                            buf,
                            "      {} {}",
                            theme::Commit(commit.change_id.clone()),
                            commit.message
                        )?;
                        writeln!(
                            buf,
                            "        {} by {}",
                            t.hint.paint(format_timestamp(commit.timestamp)),
                            t.hint.paint(&commit.author_name)
                        )?;
                    }
                    writeln!(buf)?;
                }

                if !file.upstream_commits.is_empty() {
                    writeln!(buf, "    Modified by upstream:")?;
                    for commit in &file.upstream_commits {
                        writeln!(
                            buf,
                            "      {} {}",
                            theme::Commit(commit.change_id.clone()),
                            commit.message
                        )?;
                        writeln!(
                            buf,
                            "        {} by {}",
                            t.hint.paint(format_timestamp(commit.timestamp)),
                            t.hint.paint(&commit.author_name)
                        )?;
                    }
                    writeln!(buf)?;
                }
            }
        }
    }

    out.write_str(&buf)?;
    Ok(())
}

fn format_timestamp(timestamp: i64) -> String {
    use chrono::{DateTime, Local, Utc};

    let datetime = DateTime::<Utc>::from_timestamp(timestamp, 0)
        .unwrap_or_else(Utc::now)
        .with_timezone(&Local);

    datetime.format("%Y-%m-%d %H:%M:%S").to_string()
}

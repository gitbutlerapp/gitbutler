use std::{borrow::Cow, collections::HashMap, path::Path, time::Duration};

use anyhow::Context as _;
use bstr::ByteSlice as _;
use but_api::{
    WorkspaceState,
    json::{ChangeIdString, HexHash},
};
use but_core::{DiffSpec, DryRun, sync::RepoExclusive};
use but_ctx::Context;
use but_graph::Workspace;
use but_transaction::{IntermediateCommitCreateResult, Transaction};
use but_workspace::{
    RefInfo,
    commit::{
        ChangeSource,
        squash_commits::{MessageCombinationStrategy, SquashConflicts},
    },
};
use gitbutler_oplog::entry::{OperationKind, SnapshotDetails};
use gix::{
    ObjectId,
    prelude::ObjectIdExt as _,
    refs::{FullName, FullNameRef},
};
use itertools::{Either, Itertools};
use nonempty::NonEmpty;
use serde::Serialize;

use crate::{
    CliError, CliResult, CliResultExt, IdMap,
    args::{
        OutputFormat,
        atoms::{
            BranchArg, CliIdArg, MessageFileArg, Priority, Purpose, ResolvedCliIdArg,
            ResolvedCliIdArgRef,
        },
        squash::Platform,
    },
    bad_input,
    command::legacy::{commit, reword2::CommitMessageSource},
    id::{CommitId, CommitIdRef, CommittedFileId, CommittedHunk, UncommittedHunkOrFile},
    theme::{self, Theme},
    utils::{
        CliOutput, CliOutputHuman, IntermediateChannel, WriteWithUtils,
        change_source::{self, ChangeSourceId, ChangeSourceRepo, InvokedFrom},
        diff_specs::DiffSpecBuilder,
        merged_upstream::MergedUpstream,
        rejection, shorten_object_id,
    },
};

pub enum SquashOutcome {
    Commits {
        sources: NonEmpty<CommitId>,
        target: CommitId,
        new_commit: CommitId,
    },
    Branch {
        new_commit: CommitId,
        branch_names: NonEmpty<FullName>,
    },
    Hunks {
        target: CommitId,
        new_commit: CommitId,
        /// What the `post-commit` hook printed when it failed.
        post_commit_hook_failure: Option<String>,
    },
    UncommitCommit {
        sources: Vec<CommitId>,
    },
    UncommitHunk {
        source: CommitId,
    },
    UncommitBranch {
        branch_names: NonEmpty<FullName>,
    },
}

impl CliOutputHuman for SquashOutcome {
    fn on_human(
        self,
        out: &mut dyn WriteWithUtils,
        _agent: bool,
        theme: &Theme,
    ) -> anyhow::Result<()> {
        match self {
            SquashOutcome::Commits {
                sources,
                target,
                new_commit: _,
            } => {
                let sources = sources.into_iter().map(theme::Commit).join(", ");

                writeln!(out, "Squashed {} into {}", sources, theme::Commit(target),)?;
            }
            SquashOutcome::Branch {
                new_commit,
                branch_names,
            } => {
                if branch_names.len() == 1 {
                    writeln!(
                        out,
                        "Squashed branch {} into {}",
                        theme::Branch(&branch_names[0]),
                        theme::Commit(new_commit)
                    )?;
                } else {
                    let branch_names = branch_names.into_iter().map(theme::Branch).join(", ");
                    writeln!(
                        out,
                        "Squashed branches {} into {}",
                        branch_names,
                        theme::Commit(new_commit)
                    )?;
                }
            }
            SquashOutcome::Hunks {
                target,
                new_commit: _,
                post_commit_hook_failure,
            } => {
                writeln!(out, "Amended {}", theme::Commit(target),)?;
                commit::write_post_commit_hook_failure(
                    out,
                    theme,
                    post_commit_hook_failure.as_deref(),
                )?;
            }
            SquashOutcome::UncommitCommit { sources } => {
                let commits = sources.into_iter().map(theme::Commit).join(", ");
                writeln!(out, "Uncommitted {commits}")?;
            }
            SquashOutcome::UncommitHunk { source } => {
                writeln!(out, "Uncommitted from {}", theme::Commit(source))?;
            }
            SquashOutcome::UncommitBranch { branch_names } => {
                let branches = branch_names.into_iter().map(theme::Branch).join(", ");
                writeln!(out, "Uncommitted {branches}")?;
            }
        };

        Ok(())
    }
}

/// The output of `but squash --json`, `but amend --json` and `but uncommit --json`.
///
/// It is null when changes were uncommitted.
#[derive(Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SquashJson {
    /// The full hash of the commit the changes ended up in.
    new_commit_id: HexHash,
    /// The change ID of the commit the changes ended up in.
    #[serde(skip_serializing_if = "Option::is_none")]
    new_commit_change_id: Option<ChangeIdString>,
}

impl CliOutput for SquashOutcome {
    type Json = Option<SquashJson>;

    fn on_json(self) -> Option<SquashJson> {
        match self {
            SquashOutcome::Commits { new_commit, .. }
            | SquashOutcome::Branch { new_commit, .. }
            | SquashOutcome::Hunks { new_commit, .. } => Some(SquashJson {
                new_commit_id: new_commit.commit_id.into(),
                new_commit_change_id: new_commit.change_id.map(Into::into),
            }),
            SquashOutcome::UncommitCommit { .. }
            | SquashOutcome::UncommitHunk { .. }
            | SquashOutcome::UncommitBranch { .. } => None,
        }
    }
}

pub fn squash(
    ctx: &mut Context,
    out: IntermediateChannel<'_>,
    args: Platform,
    invoked_from: &InvokedFrom,
    current_dir: &Path,
) -> CliResult<(SquashOutcome, Option<WorkspaceState>)> {
    let mut guard = ctx.exclusive_worktree_access();
    let id_map = IdMap::new_from_context(ctx, guard.read_permission(), Some(invoked_from))?;
    let head_info = but_api::legacy::workspace::head_info(ctx)?;
    let merged = MergedUpstream::new(
        &*ctx.repo.get()?,
        &ctx.project_meta()?,
        &head_info,
        args.allow_merged,
    );

    let run_hooks = !args.no_hooks.no_hooks;
    let (repo, ws, _) = ctx.workspace_and_db_with_perm(guard.read_permission())?;
    let resolved_args = resolve_args(
        &repo,
        args,
        &id_map,
        &head_info,
        out.format(),
        invoked_from,
        current_dir,
    )?;
    let resolved_args = resolved_args.as_ref();

    let squash_op = resolve(resolved_args, &ws, &repo, &merged)?;

    drop(repo);
    drop(ws);

    run(ctx, guard.write_permission(), squash_op, run_hooks)
}

fn resolve_args(
    repo: &gix::Repository,
    args: Platform,
    id_map: &IdMap,
    head_info: &RefInfo,
    format: OutputFormat,
    invoked_from: &InvokedFrom,
    current_dir: &Path,
) -> CliResult<ResolvedSquashArgs> {
    let Platform {
        target,
        sources,
        message,
        no_message,
        file,
        use_target_message,
        use_source_message,
        // Consumed by the caller when building the `MergedUpstream` guard.
        allow_merged: _,
        no_hooks: _,
        json: _,
    } = args;

    // Called once the sources are resolved, as they name what the files have at that point, and the
    // message can take a while to arrive on stdin.
    let resolve_reword = || {
        resolve_reword(
            message,
            no_message,
            file.as_ref(),
            current_dir,
            use_target_message,
            use_source_message,
            format,
        )
    };

    if let Some(target) = target {
        let resolved_sources = if sources.is_empty() {
            Vec::from([ResolvedCliIdArg::Uncommitted(
                invoked_from.managed_source(id_map)?,
            )])
        } else {
            sources
                .iter()
                .map(|source| source.resolve_in_workspace(repo, id_map, Purpose::Source, None))
                .collect::<CliResult<Vec<_>>>()?
        };

        let target_kind_hint = "--target must be an applied commit, branch, or @";
        let hint = format!("{}. {}", target_kind_hint, CliIdArg::TARGET_MISSING_HINT);
        let resolved_target = target
            .resolve_in_workspace(
                repo,
                id_map,
                Purpose::Target,
                Some(Priority::BranchAndCommit),
            )
            .with_hint(|| hint.clone())?;

        let sources = resolved_sources
            .iter()
            .map(ResolvedCliIdArg::as_ref)
            .collect::<Vec<_>>();
        let target = match resolve_target(
            resolved_target.as_ref(),
            &sources,
            resolve_reword()?,
            head_info,
            repo,
        ) {
            Ok(target) => target,
            Err(err) => {
                return Err(match err {
                    ResolveTargetError::CannotBeEmptyBranch => {
                        bad_input("--target cannot be an empty branch").into()
                    }
                    ResolveTargetError::NotFound => bad_input("target not found").hint(hint).into(),
                    ResolveTargetError::UseTargetMessageUnavailable => {
                        bad_input("--use-target-message cannot be used when uncommitting").into()
                    }
                    ResolveTargetError::UseSourceMessageUnavailable => {
                        bad_input("--use-source-message cannot be used when uncommitting").into()
                    }
                    ResolveTargetError::NoMessageUnavailable => {
                        bad_input("--no-message cannot be used when uncommitting").into()
                    }
                    ResolveTargetError::MessageUnavailable => {
                        bad_input("--message and --file cannot be used when uncommitting").into()
                    }
                    ResolveTargetError::AnonymousSegment(id) => {
                        crate::args::atoms::anonymous_segment_error(&id)
                    }
                    ResolveTargetError::OwnedByAnotherWorktree { commit, owner } => {
                        let (place, area) = match &owner {
                            ChangeSourceId::Head => ("the workspace".to_string(), "@".to_string()),
                            ChangeSourceId::Worktree(name) => {
                                (format!("worktree {name}"), format!("{name}:@"))
                            }
                        };
                        bad_input(format!(
                            "Commit {} belongs to {place}, so it can only be uncommitted into {area}",
                            theme::Commit(commit)
                        ))
                        .hint(format!("Use `--target {area}`"))
                        .into()
                    }
                    ResolveTargetError::InvalidTarget => bad_input(target_kind_hint)
                        .hint(CliIdArg::TARGET_MISSING_HINT)
                        .into(),
                    ResolveTargetError::Other(err) => err.into(),
                });
            }
        };

        Ok(ResolvedSquashArgs::Normal {
            sources: resolved_sources,
            target,
        })
    } else {
        match &sources[..] {
            [source] => {
                let branch = source.resolve_branch_in_workspace(repo, id_map)?;
                let reword = resolve_reword()?;
                Ok(ResolvedSquashArgs::SingleBranchSourceAndTarget { branch, reword })
            }
            _ => {
                let mut err =
                    bad_input("When --target isn't used the source must be exactly one branch");
                // The retired `but squash <id>...` form squashed everything
                // into the last ID; suggest the flagged equivalent when the
                // sources can be re-emitted verbatim without being re-parsed
                // as flags.
                if let Some((last, rest)) = sources.split_last()
                    && !rest.is_empty()
                    && sources
                        .iter()
                        .all(|source| crate::retired_syntax::plain(&source.0))
                {
                    let rest: Vec<&str> = rest.iter().map(|source| source.0.as_str()).collect();
                    err = err.hint(format!(
                        "To squash into the last source, use `but squash {} -t {}`",
                        rest.join(" "),
                        last.0
                    ));
                }
                Err(err.into())
            }
        }
    }
}

/// [`resolve`] does a lot of work that we don't wanna duplicate in the TUI but the TUI also
/// shouldn't have to pass [`Platform`] to [`resolve`]. Hence this "pre-resolved" type exists to
/// give clients a bit more flexibility.
///
/// The CLI calls [`resolve_args`] to get `ResolvedCliIdArg` whereas the TUI builds it directly.
///
/// Note the TUI actually uses [`ResolvedSquashArgsRef`] to avoid potentially expensive clones but
/// the serves the same purpose.
enum ResolvedSquashArgs {
    /// The normal squash flow where we squash a list of sources into a target.
    Normal {
        sources: Vec<ResolvedCliIdArg>,
        target: SquashTarget,
    },
    /// The special flow where we squash a single branch into the bottom most commit in that
    /// branch. This corresponds to `but squash some-branch`.
    SingleBranchSourceAndTarget {
        branch: BranchArg,
        reword: HowToRewordTarget,
    },
}

impl ResolvedSquashArgs {
    fn as_ref(&self) -> ResolvedSquashArgsRef<'_> {
        match self {
            ResolvedSquashArgs::Normal { sources, target } => ResolvedSquashArgsRef::Normal {
                sources: sources.iter().map(|s| s.as_ref()).collect(),
                target: target.clone(),
            },
            ResolvedSquashArgs::SingleBranchSourceAndTarget { branch, reword } => {
                ResolvedSquashArgsRef::SingleBranchSourceAndTarget {
                    branch: branch.clone(),
                    reword: reword.clone(),
                }
            }
        }
    }
}

/// See [`ResolvedSquashArgs`].
pub enum ResolvedSquashArgsRef<'a> {
    Normal {
        sources: Vec<ResolvedCliIdArgRef<'a>>,
        target: SquashTarget,
    },
    SingleBranchSourceAndTarget {
        branch: BranchArg,
        reword: HowToRewordTarget,
    },
}

#[derive(Clone, Debug)]
pub(crate) enum CommittedChange {
    Hunk(CommittedHunk),
    File(CommittedFileId),
}

impl CommittedChange {
    fn committed_file(&self) -> &CommittedFileId {
        match self {
            Self::Hunk(hunk) => &hunk.committed_file,
            Self::File(file) => file,
        }
    }
}

pub fn resolve<'a>(
    args: ResolvedSquashArgsRef<'a>,
    ws: &Workspace,
    repo: &gix::Repository,
    merged: &MergedUpstream,
) -> CliResult<SquashOperation<'a>> {
    let resolved_squash = match args {
        ResolvedSquashArgsRef::Normal { sources, target } => {
            let sources = sources
                .iter()
                .map(|source| Squashable::try_from_resolved_id(*source))
                .collect::<CliResult<Vec<_>>>()?;

            let mut commit_sources = Vec::new();
            let mut branch_sources = Vec::new();
            let mut uncommitted_change_sources = Vec::new();
            let mut uncommitted_sources = Vec::new();
            let mut committed_change_sources = Vec::new();

            for source in sources {
                match source {
                    Squashable::Commit(object_id) => commit_sources.push(object_id),
                    Squashable::Branch(branch_arg) => branch_sources.push(branch_arg),
                    Squashable::UncommittedChanges(changes) => {
                        uncommitted_change_sources.extend(changes)
                    }
                    Squashable::Uncommitted(uncommitted) => uncommitted_sources.push(uncommitted),
                    Squashable::CommittedFile(committed_file) => {
                        committed_change_sources.push(CommittedChange::File(committed_file))
                    }
                    Squashable::CommittedHunk(committed_hunk) => {
                        committed_change_sources.push(CommittedChange::Hunk(committed_hunk))
                    }
                }
            }

            match ClassifiedSquashables::try_from_sources(
                commit_sources,
                branch_sources,
                uncommitted_change_sources,
                uncommitted_sources,
                committed_change_sources,
            )? {
                ClassifiedSquashables::Commits(sources) => {
                    ResolvedSquash::Commits { target, sources }
                }
                ClassifiedSquashables::Branches(branch_sources) => {
                    resolve_squash_branch(target, branch_sources, repo, ws)?
                }
                ClassifiedSquashables::UncommittedChanges(sources) => {
                    let (target, reword) = match target {
                        SquashTarget::Commit { commit, reword } => {
                            (commit, reword.try_into_uncommitting()?)
                        }
                        SquashTarget::Uncommitted => {
                            return Err(cannot_uncommit_uncommitted_changes_error());
                        }
                    };
                    ResolvedSquash::UncommittedHunk(AmendUncommittedHunks::new(
                        target, sources, reword,
                    )?)
                }
                ClassifiedSquashables::Uncommitted(source) => {
                    let (target, reword) = match target {
                        SquashTarget::Commit { commit, reword } => {
                            (commit, reword.try_into_uncommitting()?)
                        }
                        SquashTarget::Uncommitted => {
                            return Err(cannot_uncommit_uncommitted_changes_error());
                        }
                    };
                    ResolvedSquash::Uncommitted {
                        target,
                        reword,
                        source,
                    }
                }
                ClassifiedSquashables::CommittedChanges(committed_changes) => {
                    let first = committed_changes.first().clone();

                    let source_commit_id = first.committed_file().commit_id;
                    let source_change_id = first.committed_file().change_id.clone();
                    let mut sources = vec![first];
                    for change in committed_changes.into_iter().skip(1) {
                        let commit_id = change.committed_file().commit_id;

                        if source_commit_id != commit_id {
                            let err = format!(
                                "All committed changes must come from the same commit. Found changes from {} and {}",
                                source_commit_id.to_hex_with_len(7),
                                commit_id.to_hex_with_len(7),
                            );
                            return Err(bad_input(err).into());
                        }

                        sources.push(change);
                    }

                    ResolvedSquash::CommittedChanges {
                        target: MoveCommittedChangesTarget::from_squash_target(target)?,
                        source: CommitId {
                            commit_id: source_commit_id,
                            change_id: source_change_id,
                        },
                        sources,
                    }
                }
            }
        }
        ResolvedSquashArgsRef::SingleBranchSourceAndTarget { branch, reword } => {
            let (source_branch_name, mut sources) = resolve_commits_on_branch(&branch, repo, ws)?;
            let Some(target) = sources.pop() else {
                return Err(bad_input("Cannot squash empty branch into itself").into());
            };

            ResolvedSquash::Branches {
                target: BranchSquashTarget::Commit { target, reword },
                source_commits: sources,
                source_branches: NonEmpty::new(source_branch_name),
                branches_to_remove: Vec::new(),
            }
        }
    };

    let mut squash_op = match resolved_squash {
        ResolvedSquash::Commits { target, sources } => match target {
            SquashTarget::Commit {
                commit: target,
                reword,
            } => {
                if sources.contains(&target) {
                    return Err(bad_input("Cannot squash a commit into itself")
                        .hint("Use a --target that is not also a source")
                        .into());
                }
                SquashOperation::Commits(SquashCommitsOperation {
                    sources,
                    target,
                    reword,
                })
            }
            SquashTarget::Uncommitted => {
                SquashOperation::Uncommit(UncommitOperation::Commits { sources })
            }
        },
        ResolvedSquash::Branches {
            target,
            source_commits,
            source_branches,
            branches_to_remove,
        } => match target {
            BranchSquashTarget::Commit { target, reword } => {
                SquashOperation::Branch(SquashBranchOperation {
                    sources: source_commits,
                    target,
                    reword,
                    source_branches,
                    branches_to_remove,
                })
            }
            BranchSquashTarget::Uncommitted => {
                SquashOperation::Uncommit(UncommitOperation::Branches {
                    source_commits,
                    source_branches,
                    branches_to_remove,
                })
            }
        },
        ResolvedSquash::UncommittedHunk(amend_hunks) => {
            SquashOperation::UncommittedHunks(amend_hunks)
        }
        ResolvedSquash::Uncommitted {
            target,
            reword,
            source,
        } => SquashOperation::Uncommitted {
            target,
            reword,
            source,
        },
        ResolvedSquash::CommittedChanges {
            target,
            source,
            sources,
        } => match target {
            MoveCommittedChangesTarget::Commit {
                commit: target,
                reword,
            } => SquashOperation::MoveCommittedChanges {
                target,
                source,
                sources,
                reword,
            },
            MoveCommittedChangesTarget::Uncommitted => {
                SquashOperation::UncommitCommittedChanges(UncommitChangesOperation {
                    source,
                    sources,
                })
            }
        },
    };

    ensure_not_touching_merged_upstream(&squash_op, merged)?;

    fix_up_unnecessary_reword_via_editor(&mut squash_op, repo)?;

    Ok(squash_op)
}

/// Reject operations whose sources or target have already landed in the
/// target branch. This covers every entrypoint into the squash machinery:
/// `squash`, `amend`, `uncommit`, and the status TUI.
fn ensure_not_touching_merged_upstream(
    op: &SquashOperation<'_>,
    merged: &MergedUpstream,
) -> CliResult<()> {
    match op {
        SquashOperation::Commits(SquashCommitsOperation {
            sources, target, ..
        }) => {
            merged.ensure_commit_not_merged(target.commit_id)?;
            for source in sources {
                merged.ensure_commit_not_merged(source.commit_id)?;
            }
        }
        SquashOperation::Branch(SquashBranchOperation {
            sources, target, ..
        }) => {
            merged.ensure_commit_not_merged(target.commit_id)?;
            for source in sources {
                merged.ensure_commit_not_merged(source.commit_id)?;
            }
        }
        SquashOperation::UncommittedHunks(AmendUncommittedHunks { target, .. })
        | SquashOperation::Uncommitted { target, .. } => {
            merged.ensure_commit_not_merged(target.commit_id)?;
        }
        SquashOperation::MoveCommittedChanges { target, source, .. } => {
            merged.ensure_commit_not_merged(target.commit_id)?;
            merged.ensure_commit_not_merged(source.commit_id)?;
        }
        SquashOperation::Uncommit(op) => match op {
            UncommitOperation::Commits { sources } => {
                for commit in sources {
                    merged.ensure_commit_not_merged(commit.commit_id)?;
                }
            }
            UncommitOperation::Branches {
                source_commits,
                branches_to_remove,
                source_branches: _,
            } => {
                for commit in source_commits {
                    merged.ensure_commit_not_merged(commit.commit_id)?;
                }
                for branch in branches_to_remove {
                    merged.ensure_branch_not_merged(branch.as_ref())?;
                }
            }
        },
        SquashOperation::UncommitCommittedChanges(UncommitChangesOperation { source, .. }) => {
            merged.ensure_commit_not_merged(source.commit_id)?;
        }
    }
    Ok(())
}

fn cannot_uncommit_uncommitted_changes_error() -> CliError {
    bad_input("Cannot uncommit uncommitted changes")
        .hint("When squashing uncommitted changes the --target must be a commit or a branch")
        .into()
}

/// Refuse an uncommit if its `dry_run` leaves commits conflicted that are not conflicted now.
///
/// These commits depend on the changes being uncommitted, so the hint names them as the ones to
/// uncommit first. Uncommitting them can leave further commits conflicted, so it names those too,
/// which means that the hinted command passes this check.
fn ensure_uncommit_causes_no_conflicts(
    ctx: &mut Context,
    perm: &mut RepoExclusive,
    what: &str,
    dry_run: &WorkspaceState,
) -> CliResult<()> {
    let mut dependents = newly_conflicted_commits(ctx, dry_run)?;
    if dependents.is_empty() {
        return Ok(());
    }
    loop {
        let dry_run = dry_run_uncommit(ctx, perm, dependents.clone())?;
        let further = newly_conflicted_commits(ctx, &dry_run)?;
        if further.is_empty() {
            break;
        }
        dependents.extend(further);
    }

    let dependents = short_commit_ids(ctx, perm, dependents)?.join(" ");
    Err(bad_input(format!(
        "Cannot uncommit {what} that would result in merge conflicts"
    ))
    .hint(format!(
        "Later commits depend on these changes. Run `but uncommit {dependents}` first, then retry"
    ))
    .into())
}

/// The IDs that `but status` shows for `commits`, to name them in a hint.
fn short_commit_ids(
    ctx: &Context,
    perm: &RepoExclusive,
    commits: impl IntoIterator<Item = ObjectId>,
) -> anyhow::Result<Vec<String>> {
    let id_map = IdMap::new_from_context(ctx, perm.read_permission(), None)?;
    let repo = ctx.repo.get()?;
    Ok(commits
        .into_iter()
        .map(|id| match id_map.change_id_ref(id) {
            Some(change_id) => change_id.padded_short_id(),
            None => shorten_object_id(&repo, id),
        })
        .collect())
}

/// Refuse a squash that would conflict, and name what to resolve or squash along first.
fn squash_conflicts_error(
    ctx: &mut Context,
    perm: &mut RepoExclusive,
    op: &SquashCommitsOperation,
) -> CliError {
    let err = bad_input("Cannot squash commits that would result in merge conflicts");
    match squash_conflicts_hint(ctx, perm, op) {
        Ok(Some(hint)) => err.hint(hint),
        Ok(None) => err,
        Err(hint_err) => {
            // Explaining the refusal must never mask it.
            tracing::warn!(?hint_err, "Failed to find what the squash conflicts on");
            err
        }
    }
    .into()
}

/// A hint to resolve a commit that is conflicted already. Otherwise one with the command that
/// squashes `op.sources` into `op.target` together with the commits the sources depend on, or
/// `None` if taking all of them along conflicts too. These are ancestors of the sources that the
/// target doesn't have, which on one stack are the commits in between.
///
/// Dry runs choose the commits, so the hinted command works: they start with all of these commits
/// and leave out each one that the squash works without.
fn squash_conflicts_hint(
    ctx: &mut Context,
    perm: &mut RepoExclusive,
    op: &SquashCommitsOperation,
) -> anyhow::Result<Option<String>> {
    let target = op.target.commit_id;
    let sources: Vec<_> = op.sources.iter().map(|source| source.commit_id).collect();
    for id in sources.iter().copied().chain([target]) {
        if but_core::Commit::from_id(id.attach(&*ctx.repo.get()?))?.is_conflicted() {
            let id = short_commit_ids(ctx, perm, [id])?.join(" ");
            return Ok(Some(format!(
                "Start resolving with `but resolve conflicts {id}`, then squash again"
            )));
        }
    }
    let mut along = Vec::new();
    for info in ctx
        .repo
        .get()?
        .rev_walk(sources.clone())
        .with_hidden([target])
        .all()?
    {
        let id = info?.id;
        if !sources.contains(&id) {
            along.push(id);
        }
    }
    if !squash_works(ctx, perm, &sources, &along, target)? {
        return Ok(None);
    }
    for id in along.clone() {
        let without: Vec<_> = along.iter().copied().filter(|other| *other != id).collect();
        if squash_works(ctx, perm, &sources, &without, target)? {
            along = without;
        }
    }

    let mut ids = short_commit_ids(ctx, perm, sources.into_iter().chain(along).chain([target]))?;
    let target = ids.pop().context("BUG: the target is the last ID")?;
    Ok(Some(format!(
        "Earlier commits change the same lines. To squash them along, run `but squash {} -t {target}`",
        ids.join(" ")
    )))
}

/// Whether squashing `sources` and `along` into `target` works, tried in a dry run.
fn squash_works(
    ctx: &mut Context,
    perm: &mut RepoExclusive,
    sources: &[ObjectId],
    along: &[ObjectId],
    target: ObjectId,
) -> anyhow::Result<bool> {
    let outcome = but_transaction::with_transaction_options(
        ctx,
        perm,
        but_transaction::TransactionOptions {
            dry_run: DryRun::Yes,
            ..Default::default()
        },
        |mut tx| {
            tx.squash_commits(
                sources.iter().chain(along).copied(),
                target,
                MessageCombinationStrategy::KeepTarget,
            )?;
            Ok(tx.rollback(()))
        },
    );
    match outcome {
        Ok(_) => Ok(true),
        Err(err) if err.is::<SquashConflicts>() => Ok(false),
        Err(err) => Err(err),
    }
}

/// The commits that `dry_run` leaves conflicted and that are not conflicted now, by their current
/// IDs.
pub(crate) fn newly_conflicted_commits(
    ctx: &Context,
    dry_run: &WorkspaceState,
) -> anyhow::Result<Vec<ObjectId>> {
    let repo = ctx.repo.get()?;
    let originals: HashMap<_, _> = dry_run
        .replaced_commits
        .iter()
        .map(|(original, rewritten)| (*rewritten, *original))
        .collect();
    let mut commits = Vec::new();
    for (rewritten, _) in &dry_run.conflicted_commits {
        if let Some(&original) = originals.get(rewritten)
            && !but_core::Commit::from_id(original.attach(&repo))?.is_conflicted()
        {
            commits.push(original);
        }
    }
    Ok(commits)
}

fn dry_run_uncommit(
    ctx: &mut Context,
    perm: &mut RepoExclusive,
    commits: Vec<ObjectId>,
) -> anyhow::Result<WorkspaceState> {
    let workspace = but_transaction::with_transaction_options(
        ctx,
        perm,
        but_transaction::TransactionOptions {
            dry_run: DryRun::Yes,
            ..Default::default()
        },
        |mut tx| tx.uncommit_commits(commits),
    )?;
    Ok(workspace)
}

/// Changes how the operation rewords the target to avoid unnecessarily opening the editor.
///
/// For example if none of the sources have a message then we should always pick the target
/// message, and vice versa.
///
/// If no editor would have been opened then this function does nothing. So we still respect
/// `--use-source-message` and `--use-target-message` flags.
fn fix_up_unnecessary_reword_via_editor(
    op: &mut SquashOperation,
    repo: &gix::Repository,
) -> anyhow::Result<()> {
    fn obvious_final_message<'a, I>(
        commits: I,
        repo: &gix::Repository,
    ) -> anyhow::Result<Option<String>>
    where
        I: IntoIterator<Item = CommitIdRef<'a>>,
    {
        let mut out = None;
        let mut seen = Vec::new();
        for commit in commits {
            if seen.contains(&commit) {
                continue;
            } else {
                seen.push(commit);
            }

            let commit = repo.find_commit(commit.commit_id)?;
            let msg = commit.message_raw()?;
            if msg.is_empty() {
                continue;
            }
            if out.is_some() {
                return Ok(None);
            }
            if let Ok(msg) = msg.to_str() {
                out = Some(msg.to_owned());
            } else {
                // make sure we don't remove non utf-8 messages
                return Ok(None);
            }
        }
        if let Some(out) = out {
            Ok(Some(out))
        } else {
            // none of the commits have messages so just keep an empty message and dont open an
            // editor
            Ok(Some(String::new()))
        }
    }

    if !op.will_open_editor() {
        return Ok(());
    }

    match op {
        SquashOperation::Commits(op) => {
            let commits = op
                .sources
                .iter()
                .map(|c| c.as_ref())
                .chain([op.target.as_ref()]);
            if let Some(msg) = obvious_final_message(commits, repo)? {
                op.reword = HowToRewordTarget::Reword(CommitMessageSource::Provided(msg));
            }
        }
        SquashOperation::Branch(op) => {
            let commits = op
                .sources
                .iter()
                .map(|c| c.as_ref())
                .chain([op.target.as_ref()]);
            if let Some(msg) = obvious_final_message(commits, repo)? {
                op.reword = HowToRewordTarget::Reword(CommitMessageSource::Provided(msg));
            }
        }
        SquashOperation::UncommittedHunks(op) => {
            if let Some(msg) = obvious_final_message([op.target.as_ref()], repo)? {
                op.reword = HowToRewordTargetNoSource::Reword(CommitMessageSource::Provided(msg));
            }
        }
        SquashOperation::Uncommitted { target, reword, .. } => {
            if let Some(msg) = obvious_final_message([target.as_ref()], repo)? {
                *reword = HowToRewordTargetNoSource::Reword(CommitMessageSource::Provided(msg));
            }
        }
        SquashOperation::MoveCommittedChanges { target, reword, .. } => {
            if let Some(msg) = obvious_final_message([target.as_ref()], repo)? {
                *reword = HowToRewordTargetNoSource::Reword(CommitMessageSource::Provided(msg));
            }
        }
        SquashOperation::Uncommit(..) | SquashOperation::UncommitCommittedChanges(..) => {}
    }

    Ok(())
}

#[derive(Debug)]
pub enum ResolvedSquash<'a> {
    Commits {
        target: SquashTarget,
        sources: NonEmpty<CommitId>,
    },
    Branches {
        target: BranchSquashTarget,
        source_commits: Vec<CommitId>,
        /// This is just used to generate the output.
        source_branches: NonEmpty<FullName>,
        branches_to_remove: Vec<FullName>,
    },
    UncommittedHunk(AmendUncommittedHunks<'a>),
    Uncommitted {
        target: CommitId,
        reword: HowToRewordTargetNoSource,
        source: ChangeSourceId,
    },
    CommittedChanges {
        target: MoveCommittedChangesTarget,
        source: CommitId,
        sources: Vec<CommittedChange>,
    },
}

#[derive(Debug, Clone)]
pub enum BranchSquashTarget {
    Commit {
        target: CommitId,
        reword: HowToRewordTarget,
    },
    Uncommitted,
}

#[derive(Clone, Debug)]
pub struct AmendUncommittedHunks<'a> {
    pub target: CommitId,
    pub sources: NonEmpty<Cow<'a, UncommittedHunkOrFile>>,
    pub reword: HowToRewordTargetNoSource,
    /// The checkout every source was read from, established by [`Self::new`] so
    /// nothing downstream needs to re-derive or re-validate it.
    source: ChangeSourceId,
}

impl<'a> AmendUncommittedHunks<'a> {
    /// Errors when `sources` span several checkouts.
    pub fn new(
        target: CommitId,
        sources: NonEmpty<Cow<'a, UncommittedHunkOrFile>>,
        reword: HowToRewordTargetNoSource,
    ) -> CliResult<Self> {
        let source =
            change_source::single_source(sources.iter().map(|change| change.source().clone()))?;
        Ok(Self {
            target,
            sources,
            reword,
            source,
        })
    }
}

impl AmendUncommittedHunks<'_> {
    pub fn into_fully_owned(self) -> AmendUncommittedHunks<'static> {
        AmendUncommittedHunks {
            target: self.target,
            sources: (self.sources).map(|change| Cow::Owned(change.into_owned())),
            reword: self.reword,
            source: self.source,
        }
    }
}

#[derive(Debug, Clone)]
pub enum SquashTarget {
    Commit {
        commit: CommitId,
        reword: HowToRewordTarget,
    },
    Uncommitted,
}

#[derive(Debug, Clone)]
pub enum MoveCommittedChangesTarget {
    Commit {
        commit: CommitId,
        reword: HowToRewordTargetNoSource,
    },
    Uncommitted,
}

impl MoveCommittedChangesTarget {
    fn from_squash_target(target: SquashTarget) -> CliResult<Self> {
        match target {
            SquashTarget::Commit { commit, reword } => Ok(Self::Commit {
                commit,
                reword: reword.try_into_moving_changes()?,
            }),
            SquashTarget::Uncommitted => Ok(Self::Uncommitted),
        }
    }
}

pub fn resolve_target(
    target: ResolvedCliIdArgRef<'_>,
    sources: &[ResolvedCliIdArgRef<'_>],
    reword: HowToRewordTarget,
    head_info: &RefInfo,
    repo: &gix::Repository,
) -> Result<SquashTarget, ResolveTargetError> {
    match target {
        ResolvedCliIdArgRef::Commit(commit) => Ok(SquashTarget::Commit {
            commit: commit.to_owned(),
            reword,
        }),
        ResolvedCliIdArgRef::Branch(branch_name) => {
            let segment = BranchArg(branch_name.to_owned())
                .try_resolve_segment(head_info)
                .into_internal_error()
                .map_err(ResolveTargetError::Other)?
                .ok_or(ResolveTargetError::NotFound)?;
            // The commit an empty branch points at isn't its own, so amending it would rewrite
            // another segment or the target.
            let commit = segment
                .tip()
                .ok_or(ResolveTargetError::CannotBeEmptyBranch)?;
            Ok(SquashTarget::Commit {
                commit: CommitId::try_from_commit_id(commit, repo)
                    .map_err(ResolveTargetError::Other)?,
                reword,
            })
        }
        ResolvedCliIdArgRef::Uncommitted(source) => {
            resolve_uncommit_target(source.clone(), sources, reword, head_info)
        }
        ResolvedCliIdArgRef::AnonymousSegment(segment) => {
            Err(ResolveTargetError::AnonymousSegment(segment.id.clone()))
        }
        ResolvedCliIdArgRef::UncommittedHunkOrFile(..)
        | ResolvedCliIdArgRef::CommittedFile { .. }
        | ResolvedCliIdArgRef::CommittedHunk { .. }
        | ResolvedCliIdArgRef::PathPrefix { .. }
        | ResolvedCliIdArgRef::Stack { .. } => Err(ResolveTargetError::InvalidTarget),
    }
}

/// An uncommit lands in the worktree that owns the commit, so the area named as the target has
/// to be `worktree`'s.
fn resolve_uncommit_target(
    worktree: ChangeSourceId,
    sources: &[ResolvedCliIdArgRef<'_>],
    reword: HowToRewordTarget,
    head_info: &RefInfo,
) -> Result<SquashTarget, ResolveTargetError> {
    match reword {
        HowToRewordTarget::UseTargetMessage => {
            return Err(ResolveTargetError::UseTargetMessageUnavailable);
        }
        HowToRewordTarget::UseSourceMessage => {
            return Err(ResolveTargetError::UseSourceMessageUnavailable);
        }
        HowToRewordTarget::Reword(reword_op) => match reword_op {
            CommitMessageSource::Empty => {
                return Err(ResolveTargetError::NoMessageUnavailable);
            }
            CommitMessageSource::Provided(_) => {
                return Err(ResolveTargetError::MessageUnavailable);
            }
            CommitMessageSource::Editor { .. } | CommitMessageSource::Keep => {}
        },
    }

    let source_commits = sources.iter().filter_map(|source| match source {
        ResolvedCliIdArgRef::Commit(commit) => Some(commit.commit_id),
        ResolvedCliIdArgRef::CommittedFile(file) => Some(file.commit_id),
        ResolvedCliIdArgRef::CommittedHunk(hunk) => Some(hunk.committed_file.commit_id),
        ResolvedCliIdArgRef::Branch(..)
        | ResolvedCliIdArgRef::AnonymousSegment(..)
        | ResolvedCliIdArgRef::UncommittedHunkOrFile(..)
        | ResolvedCliIdArgRef::PathPrefix { .. }
        | ResolvedCliIdArgRef::Uncommitted(..)
        | ResolvedCliIdArgRef::Stack { .. } => None,
    });
    for commit in source_commits {
        let owner = crate::utils::worktrees::commit_owner(head_info, commit);
        if owner != worktree {
            return Err(ResolveTargetError::OwnedByAnotherWorktree { commit, owner });
        }
    }

    Ok(SquashTarget::Uncommitted)
}

#[derive(Debug)]
pub enum ResolveTargetError {
    CannotBeEmptyBranch,
    NotFound,
    UseTargetMessageUnavailable,
    UseSourceMessageUnavailable,
    NoMessageUnavailable,
    MessageUnavailable,
    InvalidTarget,
    AnonymousSegment(String),
    /// A source commit belongs to `owner`, whose area is not the one named as the target.
    OwnedByAnotherWorktree {
        commit: gix::ObjectId,
        owner: ChangeSourceId,
    },
    Other(anyhow::Error),
}

pub fn resolve_squash_branch(
    target: SquashTarget,
    branch_sources: NonEmpty<BranchArg>,
    repo: &gix::Repository,
    ws: &Workspace,
) -> CliResult<ResolvedSquash<'static>> {
    let target = match target {
        SquashTarget::Commit { commit, reword } => BranchSquashTarget::Commit {
            target: commit,
            reword,
        },
        SquashTarget::Uncommitted => BranchSquashTarget::Uncommitted,
    };

    let mut source_branches = Vec::<FullName>::new();
    let mut branches_to_remove = Vec::<FullName>::new();
    let mut commits_on_branch_sources = Vec::new();
    for branch_name in branch_sources {
        let (source_branch_name, mut commits_on_branch) =
            resolve_commits_on_branch(&branch_name, repo, ws)?;

        match &target {
            BranchSquashTarget::Commit { target, reword: _ } => {
                let mut target_commit_exists_on_branch = false;
                commits_on_branch.retain(|commit| {
                    if *commit == *target {
                        target_commit_exists_on_branch = true;
                        false
                    } else {
                        true
                    }
                });
                commits_on_branch_sources.append(&mut commits_on_branch);

                if !target_commit_exists_on_branch {
                    branches_to_remove.push(source_branch_name.clone());
                }
            }
            BranchSquashTarget::Uncommitted => {
                branches_to_remove.push(source_branch_name.clone());
                commits_on_branch_sources.append(&mut commits_on_branch);
            }
        }
        source_branches.push(source_branch_name);
    }

    let source_branches = NonEmpty::from_vec(source_branches)
        .expect("source branches is already checked to be non-empty");

    Ok(ResolvedSquash::Branches {
        target,
        source_commits: commits_on_branch_sources,
        source_branches,
        branches_to_remove,
    })
}

fn resolve_reword(
    message: Option<Vec<String>>,
    no_message: bool,
    file: Option<&MessageFileArg>,
    current_dir: &Path,
    use_target_message: bool,
    use_source_message: bool,
    format: OutputFormat,
) -> CliResult<HowToRewordTarget> {
    if use_target_message {
        Ok(HowToRewordTarget::UseTargetMessage)
    } else if use_source_message {
        Ok(HowToRewordTarget::UseSourceMessage)
    } else {
        Ok(HowToRewordTarget::Reword(CommitMessageSource::from_args(
            no_message,
            message,
            file,
            current_dir,
            format,
        )?))
    }
}

#[derive(Debug, Clone)]
pub enum HowToRewordTarget {
    UseTargetMessage,
    UseSourceMessage,
    Reword(CommitMessageSource),
}

impl HowToRewordTarget {
    fn will_open_editor(&self) -> bool {
        match self {
            Self::UseTargetMessage | Self::UseSourceMessage => false,
            Self::Reword(op) => op.will_open_editor(),
        }
    }

    fn how_to_combine_messages(&self) -> MessageCombinationStrategy {
        match self {
            Self::UseTargetMessage => MessageCombinationStrategy::KeepTarget,
            Self::UseSourceMessage => MessageCombinationStrategy::KeepSubject,
            Self::Reword(..) => MessageCombinationStrategy::KeepBoth,
        }
    }

    fn execute(self, commit: CommitId, tx: &mut Transaction<'_, '_>) -> anyhow::Result<CommitId> {
        match self {
            Self::UseTargetMessage | Self::UseSourceMessage => Ok(commit),
            Self::Reword(message) => message.execute(commit, tx),
        }
    }

    fn try_into_uncommitting(self) -> CliResult<HowToRewordTargetNoSource> {
        match self {
            HowToRewordTarget::UseSourceMessage => Err(bad_input(
                "--use-source-message cannot be used when squashing uncommitted changes",
            )
            .into()),
            HowToRewordTarget::UseTargetMessage => Ok(HowToRewordTargetNoSource::UseTargetMessage),
            HowToRewordTarget::Reword(op) => Ok(HowToRewordTargetNoSource::Reword(op)),
        }
    }

    fn try_into_moving_changes(self) -> CliResult<HowToRewordTargetNoSource> {
        match self {
            HowToRewordTarget::UseSourceMessage => Err(bad_input(
                "--use-source-message cannot be used when moving committed changes",
            )
            .into()),
            HowToRewordTarget::UseTargetMessage => Ok(HowToRewordTargetNoSource::UseTargetMessage),
            HowToRewordTarget::Reword(op) => Ok(HowToRewordTargetNoSource::Reword(op)),
        }
    }
}

/// Like [`HowToRewordTarget`] except it doesn't allow picking the source message.
///
/// Used when the source is uncommitted, which doesn't have messages.
#[derive(Debug, Clone)]
pub enum HowToRewordTargetNoSource {
    UseTargetMessage,
    Reword(CommitMessageSource),
}

impl HowToRewordTargetNoSource {
    pub fn will_open_editor(&self) -> bool {
        match self {
            Self::UseTargetMessage => false,
            Self::Reword(op) => op.will_open_editor(),
        }
    }

    fn execute(self, commit: CommitId, tx: &mut Transaction<'_, '_>) -> anyhow::Result<CommitId> {
        match self {
            Self::UseTargetMessage => Ok(commit),
            Self::Reword(message) => message.execute(commit, tx),
        }
    }
}

enum Squashable<'a> {
    Commit(CommitId),
    Branch(BranchArg),
    UncommittedChanges(Vec<Cow<'a, UncommittedHunkOrFile>>),
    Uncommitted(ChangeSourceId),
    CommittedFile(CommittedFileId),
    CommittedHunk(CommittedHunk),
}

impl<'a> Squashable<'a> {
    fn try_from_resolved_id(id: ResolvedCliIdArgRef<'a>) -> CliResult<Self> {
        let kind = match id {
            ResolvedCliIdArgRef::Commit(commit) => return Ok(Self::Commit(commit.to_owned())),
            ResolvedCliIdArgRef::Branch(branch_name) => {
                return Ok(Self::Branch(BranchArg(branch_name.to_owned())));
            }
            ResolvedCliIdArgRef::AnonymousSegment(segment) => {
                return Err(crate::args::atoms::anonymous_segment_error(&segment.id));
            }
            ResolvedCliIdArgRef::UncommittedHunkOrFile(hunk) => {
                return Ok(Self::UncommittedChanges(vec![Cow::Borrowed(hunk)]));
            }
            ResolvedCliIdArgRef::Uncommitted(source) => {
                return Ok(Self::Uncommitted(source.clone()));
            }
            ResolvedCliIdArgRef::CommittedFile(file) => {
                return Ok(Self::CommittedFile(file.clone()));
            }
            ResolvedCliIdArgRef::CommittedHunk(committed_hunk) => {
                return Ok(Self::CommittedHunk(committed_hunk.clone()));
            }
            ResolvedCliIdArgRef::PathPrefix { files, .. } => {
                return Ok(Self::UncommittedChanges(
                    files.iter().map(Cow::Borrowed).collect(),
                ));
            }
            ResolvedCliIdArgRef::Stack { .. } => "a stack",
        };
        Err(bad_input(format!(
            "Expected a commit, a branch, or an uncommitted change, got {kind}"
        ))
        .into())
    }
}

enum ClassifiedSquashables<'a> {
    Commits(NonEmpty<CommitId>),
    Branches(NonEmpty<BranchArg>),
    UncommittedChanges(NonEmpty<Cow<'a, UncommittedHunkOrFile>>),
    Uncommitted(ChangeSourceId),
    CommittedChanges(NonEmpty<CommittedChange>),
}

impl<'a> ClassifiedSquashables<'a> {
    fn try_from_sources(
        commit_sources: Vec<CommitId>,
        branch_sources: Vec<BranchArg>,
        uncommitted_change_sources: Vec<Cow<'a, UncommittedHunkOrFile>>,
        uncommitted_sources: Vec<ChangeSourceId>,
        committed_change_sources: Vec<CommittedChange>,
    ) -> CliResult<Self> {
        let has_commits = !commit_sources.is_empty();
        let has_branches = !branch_sources.is_empty();
        let has_uncommitted_changes = !uncommitted_change_sources.is_empty();
        let has_uncommitted = !uncommitted_sources.is_empty();
        let has_committed_change_sources = !committed_change_sources.is_empty();

        let source_type_count = [
            has_commits,
            has_branches,
            has_uncommitted_changes,
            has_uncommitted,
            has_committed_change_sources,
        ]
        .into_iter()
        .filter(|has_source| *has_source)
        .count();

        if source_type_count > 1 {
            return Err(bad_input("Cannot mix different types of sources").into());
        }

        if let Some(commit_sources) = NonEmpty::from_vec(commit_sources) {
            Ok(Self::Commits(commit_sources))
        } else if let Some(branch_sources) = NonEmpty::from_vec(branch_sources) {
            Ok(Self::Branches(branch_sources))
        } else if let Some(sources) = NonEmpty::from_vec(uncommitted_change_sources) {
            Ok(Self::UncommittedChanges(sources))
        } else if has_uncommitted {
            Ok(Self::Uncommitted(change_source::single_source(
                uncommitted_sources,
            )?))
        } else if let Some(committed_change_sources) = NonEmpty::from_vec(committed_change_sources)
        {
            Ok(Self::CommittedChanges(committed_change_sources))
        } else {
            unreachable!("squash resolution always supplies at least one source")
        }
    }
}

/// With `run_hooks`, amending uncommitted changes runs the pre-commit hook, which can refuse, and
/// the post-commit hook. The commit-msg hook doesn't run, as the message stays what it was.
pub fn run(
    ctx: &mut Context,
    perm: &mut RepoExclusive,
    squash_op: SquashOperation,
    run_hooks: bool,
) -> CliResult<(SquashOutcome, Option<WorkspaceState>)> {
    // Owned for the whole operation: the `ChangeSource` handed to the transaction
    // below borrows from it. Opened before any workspace handle is taken.
    let source_repo = ChangeSourceRepo::open(ctx, &squash_op.change_source())?;
    // The transaction below borrows `ctx`, so the hooks get a context of their own. They run in the
    // main worktree, so they can't check changes from a linked one.
    let hooks_ctx = (run_hooks && source_repo.is_head()).then(|| ctx.to_sync().into_thread_local());
    let mut hook_time = Duration::ZERO;
    let executable_op = match squash_op {
        SquashOperation::Commits(SquashCommitsOperation {
            mut sources,
            target,
            reword,
        }) => {
            sources = non_empty_dedup_maintain_sort(sources);

            ExecutableSquashOperation::TransactionCompatible(
                TransactionCompatibleOperation::Commits(SquashCommitsOperation {
                    sources,
                    target,
                    reword,
                }),
            )
        }
        SquashOperation::Branch(SquashBranchOperation {
            mut sources,
            mut source_branches,
            mut branches_to_remove,
            target,
            reword,
        }) => {
            sources = sources.into_iter().unique_by(|c| c.commit_id).collect();

            branches_to_remove.sort();
            branches_to_remove.dedup();

            source_branches = non_empty_dedup_maintain_sort(source_branches);

            ExecutableSquashOperation::TransactionCompatible(
                TransactionCompatibleOperation::Branch(SquashBranchOperation {
                    sources,
                    source_branches,
                    branches_to_remove,
                    target,
                    reword,
                }),
            )
        }
        SquashOperation::UncommittedHunks(AmendUncommittedHunks {
            target,
            sources,
            reword,
            source: _,
        }) => {
            let context_lines = ctx.settings.context_lines;
            let repo = ctx.repo.get()?;
            let mut builder =
                DiffSpecBuilder::for_change_source(&source_repo, &repo, context_lines);
            for source in &sources {
                builder.push_changes_from_uncommitted(source)?;
            }
            builder.reconcile_worktree_diff_specs()?;
            let changes =
                commit::specs_after_pre_commit_hook(hooks_ctx.as_ref(), builder, &mut hook_time)?;

            ExecutableSquashOperation::TransactionCompatible(
                TransactionCompatibleOperation::UncommittedHunks(
                    AmendUncommittedDiffSpecsOperation {
                        target,
                        changes,
                        reword,
                    },
                ),
            )
        }
        SquashOperation::Uncommitted {
            target,
            reword,
            source: _,
        } => {
            let context_lines = ctx.settings.context_lines;
            let repo = ctx.repo.get()?;
            let mut builder =
                DiffSpecBuilder::for_change_source(&source_repo, &repo, context_lines);
            if run_hooks {
                // Each file is amended as the hook leaves it, whatever its hunks are now.
                builder.push_whole_uncommitted_files()?;
            } else {
                builder.push_changes_from_uncommitted_area()?;
            }
            let changes =
                commit::specs_after_pre_commit_hook(hooks_ctx.as_ref(), builder, &mut hook_time)?;

            ExecutableSquashOperation::TransactionCompatible(
                TransactionCompatibleOperation::UncommittedHunks(
                    AmendUncommittedDiffSpecsOperation {
                        target,
                        changes,
                        reword,
                    },
                ),
            )
        }
        SquashOperation::MoveCommittedChanges {
            target,
            source,
            sources,
            reword,
        } => {
            let context_lines = ctx.settings.context_lines;
            let repo = ctx.repo.get()?;
            let mut builder = DiffSpecBuilder::new(&repo, context_lines);
            for change in sources {
                match change {
                    CommittedChange::File(committed_file) => builder
                        .push_changes_from_committed_file(
                            committed_file.commit_id,
                            committed_file.path.as_ref(),
                        )?,
                    CommittedChange::Hunk(hunk) => {
                        builder.push_changes_from_committed_hunk(&hunk)?
                    }
                }
            }
            let changes = builder.into_diff_specs();
            ExecutableSquashOperation::TransactionCompatible(
                TransactionCompatibleOperation::MoveCommittedFiles(MoveCommittedFilesOperation {
                    target,
                    source,
                    changes,
                    reword,
                }),
            )
        }
        SquashOperation::Uncommit(op) => match op {
            UncommitOperation::Commits { mut sources } => {
                sources = non_empty_dedup_maintain_sort(sources);
                ExecutableSquashOperation::Uncommit(UncommitOperation::Commits { sources })
            }
            UncommitOperation::Branches {
                mut source_commits,
                mut source_branches,
                mut branches_to_remove,
            } => {
                source_commits.sort();
                source_commits.dedup();

                branches_to_remove.sort();
                branches_to_remove.dedup();

                source_branches = non_empty_dedup_maintain_sort(source_branches);

                ExecutableSquashOperation::Uncommit(UncommitOperation::Branches {
                    source_commits,
                    source_branches,
                    branches_to_remove,
                })
            }
        },
        SquashOperation::UncommitCommittedChanges(UncommitChangesOperation { source, sources }) => {
            let context_lines = ctx.settings.context_lines;
            let repo = ctx.repo.get()?;
            let mut builder = DiffSpecBuilder::new(&repo, context_lines);
            for change in sources {
                match change {
                    CommittedChange::File(committed_file) => builder
                        .push_changes_from_committed_file(
                            committed_file.commit_id,
                            committed_file.path.as_ref(),
                        )?,
                    CommittedChange::Hunk(hunk) => {
                        builder.push_changes_from_committed_hunk(&hunk)?
                    }
                }
            }
            let changes = builder.into_diff_specs();

            ExecutableSquashOperation::UncommitHunks { source, changes }
        }
    };

    match executable_op {
        ExecutableSquashOperation::TransactionCompatible(op) => {
            let snapshot_details = SnapshotDetails::new(OperationKind::SquashCommit);
            let (new_commit, ws) = but_transaction::with_transaction_with_perm(
                ctx,
                perm,
                snapshot_details,
                &[],
                DryRun::No,
                |mut tx| {
                    let new_commit = match op.clone() {
                        TransactionCompatibleOperation::Commits(op) => op.execute(&mut tx)?,
                        TransactionCompatibleOperation::Branch(op) => op.execute(&mut tx)?,
                        TransactionCompatibleOperation::UncommittedHunks(op) => {
                            op.execute(&mut tx, source_repo.as_change_source())?
                        }
                        TransactionCompatibleOperation::MoveCommittedFiles(op) => {
                            op.execute(&mut tx)?
                        }
                    };

                    Ok(but_transaction::Commit(new_commit))
                },
            )
            .map_err(|err| -> CliError {
                match &op {
                    TransactionCompatibleOperation::UncommittedHunks(
                        AmendUncommittedDiffSpecsOperation {
                            target, changes, ..
                        },
                    ) => {
                        let target = rejection::Target::Amend(target.clone());
                        let retry = changes.clone();
                        rejection::explain_after_rollback(
                            ctx,
                            perm,
                            "amend",
                            target,
                            retry,
                            &source_repo,
                            err,
                        )
                    }
                    TransactionCompatibleOperation::Commits(op) if err.is::<SquashConflicts>() => {
                        squash_conflicts_error(ctx, perm, op)
                    }
                    _ => err.into(),
                }
            })?;

            let outcome = match op.clone() {
                TransactionCompatibleOperation::Commits(SquashCommitsOperation {
                    sources,
                    target,
                    ..
                }) => SquashOutcome::Commits {
                    new_commit,
                    sources,
                    target,
                },
                TransactionCompatibleOperation::Branch(SquashBranchOperation {
                    source_branches,
                    ..
                }) => SquashOutcome::Branch {
                    new_commit,
                    branch_names: source_branches,
                },
                TransactionCompatibleOperation::UncommittedHunks(
                    AmendUncommittedDiffSpecsOperation { target, .. },
                ) => SquashOutcome::Hunks {
                    target,
                    new_commit,
                    post_commit_hook_failure: hooks_ctx
                        .and_then(|ctx| commit::post_commit_hook(&ctx, &mut hook_time)),
                },
                TransactionCompatibleOperation::MoveCommittedFiles(
                    MoveCommittedFilesOperation { target, .. },
                ) => SquashOutcome::Hunks {
                    target,
                    new_commit,
                    post_commit_hook_failure: None,
                },
            };
            Ok((outcome, Some(ws)))
        }
        ExecutableSquashOperation::Uncommit(op) => {
            if op.has_commit_sources() {
                let workspace = dry_run_uncommit(ctx, perm, op.commit_sources().collect())?;
                ensure_uncommit_causes_no_conflicts(ctx, perm, "commits", &workspace)?;
            }

            let snapshot_details = SnapshotDetails::new(OperationKind::UndoCommit);
            let ws = but_transaction::with_transaction_with_perm(
                ctx,
                perm,
                snapshot_details,
                &[],
                DryRun::No,
                |mut tx| {
                    match &op {
                        UncommitOperation::Commits { sources } => {
                            if !sources.is_empty() {
                                tx.uncommit_commits(sources.iter().map(|c| c.commit_id))?;
                            }
                        }
                        UncommitOperation::Branches {
                            source_commits,
                            branches_to_remove,
                            source_branches: _,
                        } => {
                            if !source_commits.is_empty() {
                                tx.uncommit_commits(source_commits.iter().map(|c| c.commit_id))?;
                            }
                            for branch_name in branches_to_remove {
                                tx.remove_reference(branch_name.as_ref())?;
                            }
                        }
                    }

                    Ok(())
                },
            )?;

            let outcome = match op {
                UncommitOperation::Commits { sources } => SquashOutcome::UncommitCommit {
                    sources: sources.into_iter().collect(),
                },
                UncommitOperation::Branches {
                    source_branches,
                    source_commits: _,
                    branches_to_remove: _,
                } => SquashOutcome::UncommitBranch {
                    branch_names: source_branches,
                },
            };
            Ok((outcome, Some(ws)))
        }
        ExecutableSquashOperation::UncommitHunks { source, changes } => {
            let workspace = but_transaction::with_transaction_options(
                ctx,
                perm,
                but_transaction::TransactionOptions {
                    dry_run: DryRun::Yes,
                    ..Default::default()
                },
                |mut tx| {
                    tx.uncommit_changes_from_commit(source.commit_id, changes.clone())?;
                    Ok(())
                },
            )?;
            ensure_uncommit_causes_no_conflicts(ctx, perm, "hunks", &workspace)?;

            let but_api::commit::types::MoveChangesResult { workspace: _ } =
                but_api::commit::uncommit::commit_uncommit_changes_with_perm(
                    ctx,
                    source.commit_id,
                    changes,
                    None,
                    DryRun::No,
                    perm,
                )?;

            Ok((SquashOutcome::UncommitHunk { source }, None))
        }
    }
}

#[derive(Clone)]
pub enum SquashOperation<'a> {
    Commits(SquashCommitsOperation),
    Branch(SquashBranchOperation),
    UncommittedHunks(AmendUncommittedHunks<'a>),
    Uncommitted {
        target: CommitId,
        reword: HowToRewordTargetNoSource,
        source: ChangeSourceId,
    },
    MoveCommittedChanges {
        target: CommitId,
        source: CommitId,
        sources: Vec<CommittedChange>,
        reword: HowToRewordTargetNoSource,
    },
    Uncommit(UncommitOperation),
    UncommitCommittedChanges(UncommitChangesOperation),
}

impl SquashOperation<'_> {
    /// The checkout the uncommitted changes are read from, which is the main
    /// worktree for every operation that sources from commits instead.
    fn change_source(&self) -> ChangeSourceId {
        match self {
            SquashOperation::UncommittedHunks(op) => op.source.clone(),
            SquashOperation::Uncommitted { source, .. } => source.clone(),
            _ => ChangeSourceId::Head,
        }
    }

    pub fn will_open_editor(&self) -> bool {
        match self {
            SquashOperation::Commits(op) => op.reword.will_open_editor(),
            SquashOperation::Branch(op) => op.reword.will_open_editor(),
            SquashOperation::UncommittedHunks(op) => op.reword.will_open_editor(),
            SquashOperation::Uncommitted { reword, .. } => reword.will_open_editor(),
            SquashOperation::MoveCommittedChanges { reword, .. } => reword.will_open_editor(),
            SquashOperation::Uncommit(..) | SquashOperation::UncommitCommittedChanges(..) => false,
        }
    }

    pub fn into_fully_owned(self) -> SquashOperation<'static> {
        match self {
            SquashOperation::Commits(inner) => SquashOperation::Commits(inner),
            SquashOperation::Branch(inner) => SquashOperation::Branch(inner),
            SquashOperation::UncommittedHunks(inner) => {
                SquashOperation::UncommittedHunks(inner.into_fully_owned())
            }
            SquashOperation::Uncommitted {
                target,
                reword,
                source,
            } => SquashOperation::Uncommitted {
                target,
                reword,
                source,
            },
            SquashOperation::MoveCommittedChanges {
                target,
                source,
                sources,
                reword,
            } => SquashOperation::MoveCommittedChanges {
                target,
                source,
                sources,
                reword,
            },
            SquashOperation::Uncommit(inner) => SquashOperation::Uncommit(inner),
            SquashOperation::UncommitCommittedChanges(inner) => {
                SquashOperation::UncommitCommittedChanges(inner)
            }
        }
    }
}

#[derive(Clone)]
enum ExecutableSquashOperation {
    TransactionCompatible(TransactionCompatibleOperation),
    // Uncommitting requires special transaction handling
    Uncommit(UncommitOperation),
    UncommitHunks {
        source: CommitId,
        changes: Vec<DiffSpec>,
    },
}

#[derive(Clone)]
enum TransactionCompatibleOperation {
    Commits(SquashCommitsOperation),
    Branch(SquashBranchOperation),
    UncommittedHunks(AmendUncommittedDiffSpecsOperation),
    MoveCommittedFiles(MoveCommittedFilesOperation),
}

#[derive(Clone)]
pub struct SquashCommitsOperation {
    pub sources: NonEmpty<CommitId>,
    pub target: CommitId,
    pub reword: HowToRewordTarget,
}

impl SquashCommitsOperation {
    fn execute(self, tx: &mut Transaction<'_, '_>) -> anyhow::Result<CommitId> {
        let Self {
            sources,
            target,
            reword,
        } = self;
        let new_commit = tx.squash_commits(
            sources.iter().map(|c| c.commit_id),
            target.commit_id,
            reword.how_to_combine_messages(),
        )?;
        reword.execute(new_commit.into(), tx)
    }
}

#[derive(Clone)]
pub struct SquashBranchOperation {
    pub sources: Vec<CommitId>,
    pub target: CommitId,
    pub reword: HowToRewordTarget,
    pub source_branches: NonEmpty<FullName>,
    pub branches_to_remove: Vec<FullName>,
}

impl SquashBranchOperation {
    fn execute(self, tx: &mut Transaction<'_, '_>) -> anyhow::Result<CommitId> {
        let Self {
            sources,
            target,
            reword,
            source_branches: _,
            branches_to_remove,
        } = self;

        for branch_name in branches_to_remove {
            tx.remove_reference(branch_name.as_ref())?;
        }

        let new_commit = tx.squash_commits(
            sources.iter().map(|c| c.commit_id),
            target.commit_id,
            reword.how_to_combine_messages(),
        )?;
        reword.execute(new_commit.into(), tx)
    }
}

#[derive(Clone)]
struct AmendUncommittedDiffSpecsOperation {
    target: CommitId,
    changes: Vec<DiffSpec>,
    reword: HowToRewordTargetNoSource,
}

impl AmendUncommittedDiffSpecsOperation {
    fn execute(
        self,
        tx: &mut Transaction<'_, '_>,
        source: ChangeSource<'_>,
    ) -> anyhow::Result<CommitId> {
        let Self {
            target,
            changes,
            reword,
        } = self;

        let IntermediateCommitCreateResult {
            new_commit,
            rejected_specs,
        } = tx.amend_commit(
            target.commit_id,
            changes,
            source,
            but_workspace::commit::Conflicts::Reject,
        )?;

        if !rejected_specs.is_empty() {
            return Err(rejection::RejectedChanges(rejected_specs).into());
        }

        let new_commit =
            new_commit.context("BUG: rejected_specs is empty yet nothing was committed")?;

        reword.execute(new_commit.into(), tx)
    }
}

#[derive(Clone)]
struct MoveCommittedFilesOperation {
    target: CommitId,
    source: CommitId,
    changes: Vec<but_core::DiffSpec>,
    reword: HowToRewordTargetNoSource,
}

impl MoveCommittedFilesOperation {
    fn execute(self, tx: &mut Transaction<'_, '_>) -> anyhow::Result<CommitId> {
        let Self {
            target,
            source,
            changes,
            reword,
        } = self;

        let new_commit =
            tx.move_committed_changes_between(source.commit_id, target.commit_id, changes)?;
        reword.execute(new_commit.into(), tx)
    }
}

#[derive(Clone)]
pub enum UncommitOperation {
    Commits {
        sources: NonEmpty<CommitId>,
    },
    Branches {
        source_commits: Vec<CommitId>,
        source_branches: NonEmpty<FullName>,
        branches_to_remove: Vec<FullName>,
    },
}

impl UncommitOperation {
    fn has_commit_sources(&self) -> bool {
        match self {
            UncommitOperation::Commits { sources } => !sources.is_empty(),
            UncommitOperation::Branches { source_commits, .. } => !source_commits.is_empty(),
        }
    }

    fn commit_sources(&self) -> impl Iterator<Item = ObjectId> {
        match self {
            UncommitOperation::Commits { sources } => {
                Either::Right(sources.iter().map(|c| c.commit_id))
            }
            UncommitOperation::Branches { source_commits, .. } => {
                Either::Left(source_commits.iter().map(|c| c.commit_id))
            }
        }
    }
}

#[derive(Clone)]
pub struct UncommitChangesOperation {
    pub source: CommitId,
    pub sources: Vec<CommittedChange>,
}

fn resolve_commits_on_branch(
    branch: &BranchArg,
    repo: &gix::Repository,
    ws: &Workspace,
) -> CliResult<(FullName, Vec<CommitId>)> {
    let branch_name = branch.resolve_local_branch_name()?;
    let commits_in_segment = resolve_commits_on_branch_by_ref(branch_name.as_ref(), repo, ws)?;
    Ok((branch_name, commits_in_segment))
}

pub fn resolve_commits_on_branch_by_ref(
    branch: &FullNameRef,
    repo: &gix::Repository,
    ws: &Workspace,
) -> anyhow::Result<Vec<CommitId>> {
    let segment = ws.try_find_segment_by_refname(branch)?;
    let commits_in_segment = segment
        .commits
        .iter()
        .map(|commit| commit.id)
        .map(|id| CommitId::try_from_commit_id(id, repo))
        .collect::<anyhow::Result<Vec<_>>>()?;
    Ok(commits_in_segment)
}

fn non_empty_dedup_maintain_sort<T>(non_empty: NonEmpty<T>) -> NonEmpty<T>
where
    T: Ord,
{
    let mut out = Vec::new();
    for item in non_empty {
        if !out.contains(&item) {
            out.push(item);
        }
    }
    NonEmpty::from_vec(out).expect("deduping a NonEmpty will never make it empty")
}

use but_error::bail_precondition;
use gix::{
    merge::tree::{ResolutionFailure, TreatAsUnresolved},
    prelude::ObjectIdExt as _,
    refs::Target,
};
use tracing::instrument;

use crate::{RepositoryExt, git_config::FSYNC_CONFIG_OVERRIDES, update_head_reference};

use super::{Options, Outcome, UncommittedChangesInTheWay, write};

/// Perform all file operations necessary to turn the *worktree* of `repo` into
/// `new_head_id^{tree}`.
///
/// If `new_head_id` is a *commit*, we will also set `HEAD` (or the ref it points to if symbolic) to the `new_head_id`.
/// We will also update the `.git/index` to match the `new_head_id^{tree}`.
/// GitButler-conflicted commits are rejected by default before any worktree, index, or ref update.
///
/// We will always handle changes in the worktree safely to avoid loss of uncommitted information. This also means that deletions
/// never cause us to conflict. Conflicted files that would be checked out will cause an error.
///
/// #### Note: No rename tracking
///
/// To keep it simpler, we don't do rename tracking, so deletions and additions are always treated separately.
/// If this changes, then the source sid of a rename could also cause conflicts, maybe? It's a bit unclear what it would mean
/// in practice, but I guess that we bring deleted files back instead of conflicting.
pub fn safe_checkout_from_head(
    new_head_id: gix::ObjectId,
    repo: &gix::Repository,
    options: Options,
) -> anyhow::Result<Outcome> {
    safe_checkout_from_head_and(new_head_id, repo, options, || Ok(|| Ok(())))
}

/// Like [`safe_checkout_from_head()`], with a change that has to go together with the checkout, like
/// moving references. `prepare` it, for instance by locking them, once the files are in place, and
/// return what makes the change, which runs once the index is as well.
///
/// If either fails, the worktree and the index are left as they were. The checkout can still fail
/// after `prepare`, so that must not change anything yet.
#[instrument(skip(repo, prepare), err(Debug))]
pub fn safe_checkout_from_head_and<Commit: FnOnce() -> anyhow::Result<()>>(
    new_head_id: gix::ObjectId,
    repo: &gix::Repository,
    Options {
        skip_head_update,
        merge_base_override,
        allow_conflicted_commit_checkout,
        allow_uncommitted_changes_to_conflict_with_new_head,
    }: Options,
    prepare: impl FnOnce() -> anyhow::Result<Commit>,
) -> anyhow::Result<Outcome> {
    let new_object = new_head_id.attach(repo).object()?;
    if !allow_conflicted_commit_checkout
        && new_object.kind.is_commit()
        && crate::Commit::from_id(new_head_id.attach(repo))?.is_conflicted()
    {
        return Err(
            anyhow::anyhow!(but_error::Code::ConflictedCommitCheckout).context(format!(
                "Refusing to check out conflicted commit {new_head_id}"
            )),
        );
    }

    let mut conflict_occurred = false;
    if let Some(([old_tree, new_tree], mut index, carried)) =
        lock_index(new_head_id, repo, merge_base_override)?
    {
        if old_tree != new_tree {
            conflict_occurred = write_merged_worktree(
                repo,
                [old_tree, new_tree],
                index,
                allow_uncommitted_changes_to_conflict_with_new_head,
                prepare,
            )?;
        } else if carried {
            index.write(prepare)?;
        } else {
            prepare()?()?;
        }
    } else {
        prepare()?()?;
    }

    let mut head_update = None;
    if new_object.kind.is_commit() && !skip_head_update {
        let needs_update = repo
            .head()?
            .id()
            .is_none_or(|actual_head_id| actual_head_id != new_head_id);
        if needs_update {
            // We play it loose here, as we assume a repository lock so we won't interfere with ourselves.
            // Git itself enforces no lock either, so we rely on basic locking ref-locking here. Good enough.
            let edits = update_head_reference(
                repo,
                Target::Object(new_head_id),
                true,
                "safe checkout",
                "GitButler".into(),
                new_object.into_commit().parent_ids().count(),
            )?;
            head_update = Some(edits);
        }
    }

    Ok(Outcome {
        head_update,
        conflict_occurred,
    })
}

/// Fail if [`safe_checkout_from_head()`] would refuse `new_head_id` because another process has the
/// index of `repo` locked, or because the index has unresolved conflicts.
///
/// Call it before the first of several checkouts, as failing at a later one would leave the work
/// half done.
pub fn ensure_index_ready(
    new_head_id: gix::ObjectId,
    repo: &gix::Repository,
    merge_base_override: Option<gix::ObjectId>,
) -> anyhow::Result<()> {
    lock_index(new_head_id, repo, merge_base_override).map(drop)
}

/// The trees that checking out `new_head_id` moves between, the locked index with the changes
/// `merge_base_override` consumed, and whether these changed it. `None` if there is nothing to do.
fn lock_index(
    new_head_id: gix::ObjectId,
    repo: &gix::Repository,
    merge_base_override: Option<gix::ObjectId>,
) -> anyhow::Result<Option<([gix::ObjectId; 2], write::LockedIndex, bool)>> {
    let head_tree = repo.head_tree_id_or_empty()?.detach();
    let old_tree = match merge_base_override {
        Some(id) => repo.find_object(id)?.peel_to_tree()?.id,
        None => head_tree,
    };
    let new_tree = repo.find_object(new_head_id)?.peel_to_tree()?.id;
    if merge_base_override.is_none() && old_tree == new_tree {
        return Ok(None);
    }
    let mut index = write::LockedIndex::acquire(repo)?;
    let carried = merge_base_override.is_some()
        && write::carry_into_index(repo, &mut index.entries, [head_tree, old_tree])?;
    if old_tree != new_tree {
        // Like Git, don't write over an unresolved conflict, as the write would replace its stages.
        let mut conflicted: Vec<_> = index
            .entries
            .entries()
            .iter()
            .filter(|entry| entry.stage() != gix::index::entry::Stage::Unconflicted)
            .map(|entry| format!("{:?}", entry.path(&index.entries)))
            .collect();
        if !conflicted.is_empty() {
            conflicted.dedup();
            bail_precondition!(
                "Unresolved conflicts in the index must be resolved before checkout: {}",
                conflicted.join(", ")
            );
        }
    }
    Ok(Some(([old_tree, new_tree], index, carried)))
}

/// Merge the worktree into the change from `old_tree` to `new_tree`, and write the result to the
/// worktree and `index`. Return `true` if conflicts were written, which `allow_conflicts` permits.
fn write_merged_worktree<Commit: FnOnce() -> anyhow::Result<()>>(
    repo: &gix::Repository,
    [old_tree, new_tree]: [gix::ObjectId; 2],
    index: write::LockedIndex,
    allow_conflicts: bool,
    prepare: impl FnOnce() -> anyhow::Result<Commit>,
) -> anyhow::Result<bool> {
    // Reopen to ensure that there is no "object memory" (i.e. all object
    // writes actually happen on disk).
    let mut repo = gix::open_opts(
        repo.git_dir(),
        gix::open::Options::default().config_overrides(FSYNC_CONFIG_OVERRIDES),
    )?;
    #[allow(deprecated)]
    let wd_tree_id = repo.create_wd_tree(u64::MAX)?;
    repo.config_snapshot_mut()
        .set_value(&gix::config::tree::Merge::RENORMALIZE, "true")?;
    let mut outcome = repo.merge_trees(
        old_tree,
        wd_tree_id,
        new_tree,
        repo.default_merge_labels(),
        repo.tree_merge_options()?.with_rewrites(None),
    )?;
    let checkout_target_id = crate::write_edited_tree(&mut outcome.tree)?;

    let unresolved = TreatAsUnresolved::git();
    if outcome.has_unresolved_conflicts(unresolved) {
        if allow_conflicts {
            for conflict in outcome.conflicts.iter() {
                if !conflict.is_unresolved(unresolved) {
                    continue;
                }
                // The merge doesn't see a directory that holds only ignored files.
                let directory_in_the_way = [&conflict.ours, &conflict.theirs]
                    .iter()
                    .all(|change| change.entry_mode().is_blob_or_symlink())
                    && (repo.workdir_path(conflict.ours.location()))
                        .filter(|path| !path.is_symlink())
                        .and_then(|path| path.read_dir().ok())
                        .is_some_and(|mut files| files.next().is_some());
                if matches!(
                    conflict.resolution,
                    Err(
                        ResolutionFailure::OursModifiedTheirsDirectoryThenOursRenamed { .. }
                            | ResolutionFailure::OursDirectoryTheirsNonDirectoryTheirsRenamed { .. }
                    )
                ) || conflict.ours.entry_mode().is_tree()
                    || conflict.theirs.entry_mode().is_tree()
                    || directory_in_the_way
                {
                    bail_precondition!(
                        "Cannot check out due to a file-directory conflict at '{}': \
                         a file and a directory cannot occupy the same path, and checkout \
                         refuses to relocate either automatically.",
                        conflict.ours.location()
                    );
                }
            }
        } else {
            let mut paths = outcome
                .conflicts
                .iter()
                .filter(|c| c.is_unresolved(unresolved))
                .map(|c| format!("{:?}", c.ours.location()))
                .collect::<Vec<_>>();
            paths.sort();
            paths.dedup();
            return Err(UncommittedChangesInTheWay::refusal(&paths));
        }
    }

    let conflict_occurred = outcome.has_unresolved_conflicts(unresolved);
    let conflicts = conflict_occurred
        .then(|| outcome.index(unresolved, None))
        .transpose()?;
    let trees = write::Trees::new(&repo, old_tree, new_tree, [wd_tree_id, checkout_target_id])?;
    write::write_to_worktree(&repo, trees, conflicts.as_ref(), index, prepare)?;
    Ok(conflict_occurred)
}

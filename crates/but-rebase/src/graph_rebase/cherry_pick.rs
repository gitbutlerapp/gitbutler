//! Cherry picking generalised for N to M cases.

use crate::{commit::DateMode, graph_rebase::merge_tree::MergeTree};
use anyhow::{Context as _, Result};
use bstr::{BString, ByteSlice as _};
use but_core::{
    ChangeId, RepositoryExt as _,
    commit::{
        HEADERS_CONFLICTED_FIELD, Headers, SignCommit, TreeKind,
        conflict_entries_from_merge_outcome,
    },
};
use gix::{objs::tree::EntryKind, prelude::ObjectIdExt as _};

#[derive(Debug, Clone)]
pub enum CherryPickOutcome {
    Commit {
        id: gix::ObjectId,
        change_id: ChangeId,
        conflicted: bool,
    },
    /// No cherry pick was required since all the parents remained the same.
    Identity {
        id: gix::ObjectId,
        change_id: ChangeId,
        conflicted: bool,
    },
    /// Represents the cases where either the source or the target commits failed to
    /// merge cleanly, and [`TreeMergeMode::WithoutRenames`] is used or the target has no parents.
    FailedToMergeBases {
        base_merge_failed: bool,
        /// The shas of the commits that we were trying to cherry pick from.
        bases: Option<Vec<gix::ObjectId>>,
        onto_merge_failed: bool,
        /// The shas of the commits that we were trying to cherry pick onto.
        ontos: Option<Vec<gix::ObjectId>>,
        /// The paths of the unresolved conflicts, as far as the merges got before stopping.
        conflicting_paths: Vec<BString>,
    },
}

/// Controls how parent trees are merged during cherry-pick.
///
/// When cherry-picking a commit with multiple parents, both the old parents
/// (base) and the new parents (ontos) are merged along the history they share.
/// This enum controls the merge options used for those merges.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum TreeMergeMode {
    #[default]
    WithRenames,
    /// Like [`Self::WithRenames`], but as in Git, a file that the `union` merge driver merged has
    /// no conflict.
    ///
    /// That is for rebasing onto a new target. When commits are rewritten, moved or removed,
    /// keeping the lines of both sides brings back the ones that should go.
    WithRenamesAndUnion,
    /// Useful when parents are independent and renames detected across them
    /// would be false positives.
    WithoutRenames,
}

impl TreeMergeMode {
    /// Options for stopping at the first conflict, and the kind of conflict to look for.
    fn fail_fast_options(
        self,
        repo: &gix::Repository,
    ) -> Result<(
        gix::merge::tree::Options,
        gix::merge::tree::TreatAsUnresolved,
    )> {
        match self {
            Self::WithRenames => repo.merge_options_fail_fast(),
            Self::WithRenamesAndUnion => {
                let conflicts = gix::merge::tree::TreatAsUnresolved::git();
                let options = repo.tree_merge_options()?;
                Ok((options.with_fail_on_conflict(Some(conflicts)), conflicts))
            }
            // When parents are independent, rename detection can produce false
            // positives across them, silently swallowing clean file deletions.
            Self::WithoutRenames => repo.merge_options_no_rewrites_fail_fast(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PickMode {
    /// Cherry-picks the commit only if it's necessary because of changes to the commit or its
    /// parents.
    IfChanged,
    /// Forces a cherry-pick on a commit. This is for example useful in combination with
    /// [`SignCommit`] to sign/unsign commits that are otherwise unchanged.
    Force,
}

/// Cherry pick, but supports cherry-picking merge commits.
///
/// When cherry-picking a commit onto two or more commits, we first find the
/// merge of the two "onto" commits, and then cherry-pick onto that.
///
/// When cherry-picking a commit with two or more parents, we first find the
/// merge of the parents, and use that as the "base".
///
/// EG, if I've got commit X, with the parents A and B, and I want to cherry
/// pick onto C and D.
/// - I first find the merge of A and B, which I'll call N.
/// - Then, I find the merge of C and D, which I'll call M.
/// - Then, I do the three way merge where N is the "base", M is "ours", and X
///   is "theirs".
///
/// Except in the case where X is conflicted. In that case we then make use of
/// X's "base" sub-tree as the base.
///
/// If A and B conflict, X is where somebody resolved that. If D is newer than B, and C is
/// built on D, N takes B's side of the conflicts, as M did when A was rebased onto D. The
/// same goes with A and B swapped. A change could get lost or come back unnoticed that way,
/// so N is only used if the pick then gives the same tree as merging D into X. Otherwise, N has
/// conflict markers, and X conflicts there unless M already has its content.
///
/// If C and D conflict, M has the content of X where A and B have the same conflict. X conflicts
/// where C and D have any other one.
///
/// Special case: when a synthetic merge template has no original parents, an
/// empty tree, and exactly two new parents whose trees conflict with each
/// other, we materialize that conflict as a GitButler conflicted merge commit
/// instead of returning [`CherryPickOutcome::FailedToMergeBases`].
///
/// `target`
/// The commit to cherry-pick, possibly including conflicted-tree metadata or a synthetic merge template.
///
/// `ontos`
/// The parent commits that `target` should be replayed onto in the result graph.
///
/// `pick_mode`
/// Controls whether the cherry-pick may short-circuit to identity or must recreate the commit.
///
/// `tree_merge_mode`
/// Controls how parent trees are merged while constructing merge-commit bases and ontos.
pub fn cherry_pick(
    repo: &gix::Repository,
    target: gix::ObjectId,
    ontos: &[gix::ObjectId],
    pick_mode: PickMode,
    tree_merge_mode: TreeMergeMode,
    sign_commit: SignCommit,
) -> Result<CherryPickOutcome> {
    let target = but_core::Commit::from_id(target.attach(repo))?;

    if ontos == target.parents.as_slice() && pick_mode != PickMode::Force {
        return Ok(CherryPickOutcome::Identity {
            id: target.id.detach(),
            change_id: target.change_id(),
            conflicted: target.is_conflicted(),
        });
    }

    let tree_merge_mode = if tree_merge_mode == TreeMergeMode::WithRenamesAndUnion {
        if let Some(tree) = pick_with_union_merge_driver(&target, ontos)? {
            let tree = tree.attach(repo);
            let (id, change_id) = commit_from_unconflicted_tree(ontos, target, tree, sign_commit)?;
            return Ok(CherryPickOutcome::Commit {
                id,
                change_id,
                conflicted: false,
            });
        }
        TreeMergeMode::WithRenames
    } else {
        tree_merge_mode
    };

    let mut base_t = find_base_tree(&target, tree_merge_mode)?;
    // We always want the "theirs-ist" side of the target if it's conflicted.
    let target_t = find_real_tree(&target, TreeKind::Theirs)?;
    // We want to cherry-pick onto the merge result.
    let mut onto_t =
        merged_tree_from_commits(repo, ontos, tree_merge_mode, TreeKind::AutoResolution)?;
    // Only workspace commits are merged without renames, and nobody resolves conflicts in those.
    if tree_merge_mode == TreeMergeMode::WithRenames && !target.parents.is_empty() {
        if matches!(onto_t, MergeOutcome::Conflict { .. }) {
            let (base, onto) = conflicting_base_and_onto(&target, ontos, target_t)?;
            base_t = MergeOutcome::Success(base);
            onto_t = MergeOutcome::Success(onto);
        } else if matches!(base_t, MergeOutcome::Conflict { .. })
            && let Some(onto_t) = onto_t.object_id()
        {
            let tree = match resolved_base_tree(&target, ontos, onto_t)? {
                Some(tree) => tree,
                None => merged_tree(repo, &target.parents, options_with_markers(repo)?)?.detach(),
            };
            base_t = MergeOutcome::Success(tree);
        }
    }

    match (&base_t, &onto_t) {
        (MergeOutcome::NoCommit, MergeOutcome::NoCommit) if pick_mode == PickMode::Force => {
            // We should only end up here when trying to force-pick a parentless commit. At that
            // point, it's safe to simply recreate that commit outright.
            //
            // Currently, the only known use case for this is to forcibly sign/unsign root commits.
            let change_id = target.change_id();
            let commit = crate::commit::create(
                repo,
                target.inner,
                DateMode::CommitterUpdateAuthorKeep,
                sign_commit,
                Some(change_id.clone()),
            )?;
            Ok(CherryPickOutcome::Commit {
                id: commit,
                change_id,
                conflicted: false,
            })
        }
        (MergeOutcome::NoCommit, MergeOutcome::NoCommit) => {
            // We shouldn't actually ever hit this because it should be handled
            // by the ontos & parents comparison or the PickMode::Force case.
            Ok(CherryPickOutcome::Identity {
                id: target.id.detach(),
                change_id: target.change_id(),
                conflicted: target.is_conflicted(),
            })
        }
        (
            MergeOutcome::Conflict {
                commits: bases,
                paths: base_paths,
            },
            MergeOutcome::Conflict {
                commits: ontos,
                paths: onto_paths,
            },
        ) => Ok(CherryPickOutcome::FailedToMergeBases {
            base_merge_failed: true,
            bases: Some(bases.to_vec()),
            onto_merge_failed: true,
            ontos: Some(ontos.to_vec()),
            conflicting_paths: base_paths.iter().chain(onto_paths).cloned().collect(),
        }),
        (MergeOutcome::Conflict { commits, paths }, _) => {
            Ok(CherryPickOutcome::FailedToMergeBases {
                base_merge_failed: true,
                bases: Some(commits.to_vec()),
                onto_merge_failed: false,
                ontos: None,
                conflicting_paths: paths.to_vec(),
            })
        }
        (_, MergeOutcome::Conflict { commits, paths }) => {
            if let Some(outcome) = maybe_materialize_conflicted_onto_merge(
                repo,
                &target,
                ontos,
                &base_t,
                target_t.detach(),
                tree_merge_mode,
                sign_commit,
            )? {
                Ok(outcome)
            } else {
                Ok(CherryPickOutcome::FailedToMergeBases {
                    base_merge_failed: false,
                    bases: None,
                    onto_merge_failed: true,
                    ontos: Some(commits.to_vec()),
                    conflicting_paths: paths.to_vec(),
                })
            }
        }
        (
            MergeOutcome::Success(_) | MergeOutcome::NoCommit,
            MergeOutcome::Success(_) | MergeOutcome::NoCommit,
        ) => {
            let empty_tree = gix::ObjectId::empty_tree(repo.object_hash());
            let base_t = base_t.object_id().unwrap_or(empty_tree);
            let onto_t = onto_t.object_id().unwrap_or(empty_tree);

            let mut outcome = repo.merge_trees_favoring_side(
                base_t,
                onto_t,
                target_t,
                repo.default_merge_labels(),
                repo.merge_options_force_ours()?,
            )?;
            let tree_id = but_core::write_edited_tree(&mut outcome.tree)?.attach(repo);

            let conflict_kind = gix::merge::tree::TreatAsUnresolved::forced_resolution();
            if outcome.has_unresolved_conflicts(conflict_kind) {
                let (id, change_id) = commit_from_conflicted_tree(
                    ontos,
                    target,
                    tree_id,
                    outcome,
                    conflict_kind,
                    base_t,
                    onto_t,
                    target_t.detach(),
                    sign_commit,
                )?;
                Ok(CherryPickOutcome::Commit {
                    id,
                    change_id,
                    conflicted: true,
                })
            } else {
                let (id, change_id) =
                    commit_from_unconflicted_tree(ontos, target, tree_id, sign_commit)?;
                Ok(CherryPickOutcome::Commit {
                    id,
                    change_id,
                    conflicted: false,
                })
            }
        }
    }
}

/// Pick `target` onto `ontos`, and return the tree if Git would find no conflict.
///
/// That includes files that the `union` merge driver merged, but not if `target` is already
/// conflicted, as then it can be due to a commit that was moved or removed.
fn pick_with_union_merge_driver(
    target: &but_core::Commit,
    ontos: &[gix::ObjectId],
) -> Result<Option<gix::ObjectId>> {
    if target.is_conflicted() {
        return Ok(None);
    }
    let repo = target.id.repo();
    let mode = TreeMergeMode::WithRenamesAndUnion;
    let merged = |commits| merged_tree_from_commits(repo, commits, mode, TreeKind::AutoResolution);
    let Some(base) = merged(&target.parents)?.object_id() else {
        return Ok(None);
    };
    let Some(onto) = merged(ontos)?.object_id() else {
        return Ok(None);
    };
    let (options, conflicts) = mode.fail_fast_options(repo)?;
    let labels = repo.default_merge_labels();
    let mut outcome = repo.merge_trees(base, onto, target.tree, labels, options)?;
    if has_conflicts(&outcome, conflicts) {
        return Ok(None);
    }
    but_core::write_edited_tree(&mut outcome.tree).map(Some)
}

/// Whether `outcome` has unresolved `conflicts`, or used the `union` merge driver on a renamed file.
/// `gix` picks the driver by our path, but Git picks it by the new one, which may not have it.
fn has_conflicts(
    outcome: &gix::merge::tree::Outcome<'_>,
    conflicts: gix::merge::tree::TreatAsUnresolved,
) -> bool {
    let union = gix::merge::tree::TreatAsUnresolved::forced_resolution();
    outcome.has_unresolved_conflicts(conflicts)
        || outcome.conflicts.iter().any(|conflict| {
            conflict.is_unresolved(union) && conflict.ours.location() != conflict.theirs.location()
        })
}

/// Materialize the narrow synthetic-merge case where building the merged
/// `onto` tree conflicts before the normal final cherry-pick merge can run.
///
/// This helper only handles parentless, non-conflicted, empty-tree templates
/// that are being replayed onto exactly two commits with rename detection
/// enabled. In that situation we can treat the conflicting `onto` merge itself
/// as the desired result and wrap it in GitButler's conflicted-commit format.
///
/// `target`
/// The synthetic merge template commit that is being replayed onto `ontos`.
///
/// `ontos`
/// The two commits whose full trees should become the merge parents of the result.
///
/// `base_t`
/// The already-computed original-base merge outcome for `target`, used to confirm this is the parentless template case.
///
/// `target_tree_id`
/// The resolved tree of `target`, used to confirm the template starts from the empty tree.
///
/// `tree_merge_mode`
/// The merge mode requested by the caller; only `TreeMergeMode::WithRenames` is handled here.
fn maybe_materialize_conflicted_onto_merge(
    repo: &gix::Repository,
    target: &but_core::Commit<'_>,
    ontos: &[gix::ObjectId],
    base_t: &MergeOutcome,
    target_tree_id: gix::ObjectId,
    tree_merge_mode: TreeMergeMode,
    sign_commit: SignCommit,
) -> Result<Option<CherryPickOutcome>> {
    let empty_tree = gix::ObjectId::empty_tree(repo.object_hash());
    if !matches!(base_t, MergeOutcome::NoCommit)
        || target.is_conflicted()
        || !target.parents.is_empty()
        || target_tree_id != empty_tree
        || ontos.len() != 2
        || tree_merge_mode != TreeMergeMode::WithRenames
    {
        return Ok(None);
    }

    let base_tree_id = peel_to_tree_or_empty(repo, merge_base(repo, ontos[0], ontos[1])?)?.detach();
    let ours_tree_id = but_core::Commit::from_id(ontos[0].attach(repo))?
        .tree_id_or_auto_resolution()?
        .detach();
    let theirs_tree_id = but_core::Commit::from_id(ontos[1].attach(repo))?
        .tree_id_or_auto_resolution()?
        .detach();

    let mut outcome = repo.merge_trees_favoring_side(
        base_tree_id,
        ours_tree_id,
        theirs_tree_id,
        repo.default_merge_labels(),
        repo.merge_options_force_ours()?,
    )?;
    let tree_id = but_core::write_edited_tree(&mut outcome.tree)?.attach(repo);
    let conflict_kind = gix::merge::tree::TreatAsUnresolved::forced_resolution();
    if !outcome.has_unresolved_conflicts(conflict_kind) {
        let (id, change_id) =
            commit_from_unconflicted_tree(ontos, target.clone(), tree_id, sign_commit)?;
        return Ok(Some(CherryPickOutcome::Commit {
            id,
            change_id,
            conflicted: false,
        }));
    }

    let (id, change_id) = commit_from_conflicted_tree(
        ontos,
        target.clone(),
        tree_id,
        outcome,
        conflict_kind,
        base_tree_id,
        ours_tree_id,
        theirs_tree_id,
        sign_commit,
    )?;
    Ok(Some(CherryPickOutcome::Commit {
        id,
        change_id,
        conflicted: true,
    }))
}

#[derive(Debug, Clone)]
enum MergeOutcome {
    Success(gix::ObjectId),
    NoCommit,
    Conflict {
        commits: Vec<gix::ObjectId>,
        /// The paths of the unresolved conflicts of the merge that stopped.
        paths: Vec<BString>,
    },
}

impl MergeOutcome {
    fn object_id(&self) -> Option<gix::ObjectId> {
        match self {
            Self::Success(oid) => Some(*oid),
            _ => None,
        }
    }
}

fn find_base_tree(
    target: &but_core::Commit,
    tree_merge_mode: TreeMergeMode,
) -> Result<MergeOutcome> {
    if target.is_conflicted() {
        Ok(MergeOutcome::Success(
            find_real_tree(target, TreeKind::Base)?.detach(),
        ))
    } else {
        merged_tree_from_commits(
            target.id.repo(),
            &target.parents,
            tree_merge_mode,
            TreeKind::AutoResolution,
        )
    }
}

/// Merge the two conflicting parents of `target` in favor of the one that moved to a newer
/// commit, which all `ontos` are built on.
///
/// Return `None` if there is no such parent, or if picking `target` with this base gives
/// another tree than merging that newer commit into `target`.
fn resolved_base_tree(
    target: &but_core::Commit,
    ontos: &[gix::ObjectId],
    onto_tree: gix::ObjectId,
) -> Result<Option<gix::ObjectId>> {
    let repo = target.id.repo();
    let &[a, b] = &target.parents[..] else {
        return Ok(None);
    };
    let Some(new) = repo
        .merge_base_octopus(ontos.iter().copied())?
        .map(gix::Id::detach)
        .filter(|id| ontos.contains(id) && !target.parents.contains(id))
    else {
        return Ok(None);
    };
    let (kept, replaced) = match (repo.is_ancestor(a, new)?, repo.is_ancestor(b, new)?) {
        (true, false) => (a, b),
        (false, true) => (b, a),
        _ => return Ok(None),
    };

    let tree = |id| peel_to_tree_or_empty(repo, id);
    let resolved = target.tree.attach(repo);
    let (kept, replaced, new) = (tree(Some(kept))?, tree(Some(replaced))?, tree(Some(new))?);
    let base = merge_in_favor_of_ours(tree(merge_base(repo, a, b)?)?, kept, replaced)?;
    let picked = merge_in_favor_of_ours(base, onto_tree.attach(repo), resolved)?;
    let merged = merge_in_favor_of_ours(kept, new, resolved)?;
    Ok((picked == merged).then_some(base.detach()))
}

/// Return the base and ours for merging `target`, whose tree is `theirs`, onto `ontos` which conflict.
/// The merge conflicts where they do, except where the parents of `target` have the same conflict.
fn conflicting_base_and_onto(
    target: &but_core::Commit,
    ontos: &[gix::ObjectId],
    theirs: gix::Id,
) -> Result<(gix::ObjectId, gix::ObjectId)> {
    let repo = target.id.repo();
    let mut base = match target.conflicted_tree_ids()? {
        Some((base, ..)) => base,
        None => merged_tree(repo, &target.parents, options_with_markers(repo)?)?,
    };
    let new = merged_tree(repo, ontos, options_with_markers(repo)?)?;
    // Where the conflict is the same, this has the resolution of `target`. Any other one has markers.
    let resolved = merge_in_favor_of_ours(base, new, theirs)?;

    // Replace these markers with a side of the conflict, as they are only meant for the base. Take the side
    // that `target` doesn't have, or the merge wouldn't conflict.
    let reversed: Vec<_> = ontos.iter().rev().copied().collect();
    let first = merged_tree(repo, ontos, repo.merge_options_force_ours()?)?;
    let last = merged_tree(repo, &reversed, repo.merge_options_force_ours()?)?;
    let side = merge_in_favor_of_ours(theirs, first, last)?;
    let ours = merge_in_favor_of_ours(new, resolved, side)?;

    // Keep the base if the merge conflicts everywhere with it. It has the conflict that `target` resolves,
    // which brings the resolution back once the parents have that conflict again. Otherwise, add the
    // conflicts of `ontos` to it. Their sides are reversed, or `target` would seem to resolve them.
    let unresolved = merged_tree(repo, &reversed, options_with_markers(repo)?)?;
    let unresolved = merge_trees(first, unresolved, base, options_with_markers(repo)?)?;
    let picks = |base| -> Result<_> {
        Ok([
            merge_in_favor_of_ours(base, ours, theirs)?,
            merge_in_favor_of_ours(base, theirs, ours)?,
        ])
    };
    if picks(base)? != picks(unresolved)? {
        base = unresolved;
    }
    Ok((base.detach(), ours.detach()))
}

/// Options for leaving conflict markers in the tree. They are 255 characters long, which is the maximum,
/// so that no line of a file looks like one.
fn options_with_markers(repo: &gix::Repository) -> Result<gix::merge::tree::Options> {
    let mut options = gix::merge::plumbing::tree::Options::from(repo.tree_merge_options()?);
    options.marker_size_multiplier = u8::MAX;
    Ok(options.into())
}

/// Merge `commits` with `options`, whether they conflict or not.
fn merged_tree<'repo>(
    repo: &'repo gix::Repository,
    commits: &[gix::ObjectId],
    options: gix::merge::tree::Options,
) -> Result<gix::Id<'repo>> {
    let merge_tree = MergeTree::new(repo, commits)?.context("BUG: need commits to merge")?;
    let preference = TreeKind::AutoResolution;
    merged_tree_along(repo, commits, &merge_tree, preference, &options, None)?
        .object_id()
        .map(|tree| tree.attach(repo))
        .context("BUG: conflicts are in the tree")
}

fn merge_in_favor_of_ours<'repo>(
    base: gix::Id<'repo>,
    ours: gix::Id<'repo>,
    theirs: gix::Id<'repo>,
) -> Result<gix::Id<'repo>> {
    merge_trees(base, ours, theirs, base.repo().merge_options_force_ours()?)
}

fn merge_trees<'repo>(
    base: gix::Id<'repo>,
    ours: gix::Id<'repo>,
    theirs: gix::Id<'repo>,
    options: gix::merge::tree::Options,
) -> Result<gix::Id<'repo>> {
    let repo = base.repo();
    let mut outcome =
        repo.merge_trees_favoring_side(base, ours, theirs, repo.default_merge_labels(), options)?;
    write_conflicts(repo, &mut outcome)?;
    Ok(but_core::write_edited_tree(&mut outcome.tree)?.attach(repo))
}

/// Merge together many commits, making use of the preferred tree.
fn merged_tree_from_commits(
    repo: &gix::Repository,
    commits: &[gix::ObjectId],
    tree_merge_mode: TreeMergeMode,
    preference: TreeKind,
) -> Result<MergeOutcome> {
    let Some(merge_tree) = MergeTree::new(repo, commits)? else {
        return Ok(MergeOutcome::NoCommit);
    };
    let (options, conflicts) = tree_merge_mode.fail_fast_options(repo)?;
    let conflicts = Some(conflicts);
    merged_tree_along(repo, commits, &merge_tree, preference, &options, conflicts)
}

fn merged_tree_along(
    repo: &gix::Repository,
    commits: &[gix::ObjectId],
    merge_tree: &MergeTree,
    preference: TreeKind,
    options: &gix::merge::tree::Options,
    conflicts: Option<gix::merge::tree::TreatAsUnresolved>,
) -> Result<MergeOutcome> {
    let (base, branches) = match merge_tree {
        MergeTree::Commit(id) => {
            let commit = but_core::Commit::from_id(id.attach(repo))?;
            return Ok(MergeOutcome::Success(
                find_real_tree(&commit, preference)?.detach(),
            ));
        }
        MergeTree::Fork { base, branches } => (peel_to_tree_or_empty(repo, *base)?, branches),
    };
    let mut sum = None;
    for branch in branches {
        let tree = match merged_tree_along(repo, commits, branch, preference, options, conflicts)? {
            MergeOutcome::Success(tree) => tree,
            outcome => return Ok(outcome),
        };
        let Some(ours) = sum else {
            sum = Some(tree);
            continue;
        };
        let mut output = repo.merge_trees_favoring_side(
            base,
            ours,
            tree,
            repo.default_merge_labels(),
            options.clone(),
        )?;
        if let Some(conflicts) = conflicts
            && has_conflicts(&output, conflicts)
        {
            return Ok(MergeOutcome::Conflict {
                commits: commits.into(),
                paths: output
                    .conflicts
                    .iter()
                    .filter(|conflict| conflict.is_unresolved(conflicts))
                    .map(|conflict| conflict.ours.location().to_owned())
                    .collect(),
            });
        }
        write_conflicts(repo, &mut output)?;
        sum = Some(but_core::write_edited_tree(&mut output.tree)?);
    }
    Ok(sum.map_or(MergeOutcome::NoCommit, MergeOutcome::Success))
}

/// Write each unresolved conflict of `outcome` to its tree, so that merging this tree with another one
/// either keeps or replaces the whole conflict. If it's about text, it becomes a single line.
/// Otherwise, a symlink replaces the file.
fn write_conflicts(
    repo: &gix::Repository,
    outcome: &mut gix::merge::tree::Outcome<'_>,
) -> Result<()> {
    for conflict in &outcome.conflicts {
        if !conflict.is_unresolved(gix::merge::tree::TreatAsUnresolved::git()) {
            continue;
        }
        let sides = [&conflict.ours, &conflict.theirs];
        let text = match conflict.content_merge() {
            Some(merge) if conflict.resolution.is_ok() => {
                conflicts_on_one_line(&repo.find_blob(merge.merged_blob_id)?.data)
            }
            _ => None,
        };
        let is_text = text.is_some();
        let blob = repo.write_blob(text.unwrap_or_else(|| {
            let [ours, theirs] = sides.map(|side| {
                let (mode, id) = side.entry_mode_and_id();
                format!("{:o} {id}", mode.value())
            });
            format!("conflict: {ours} {theirs}").into_bytes()
        }))?;
        for side in sides {
            // Don't bring back a path that the merge removed, or replace a directory.
            let entry = outcome.tree.get(side.location());
            let Some(entry) = entry.filter(|entry| !entry.mode().is_tree()) else {
                continue;
            };
            // A merge never changes the content or mode of a symlink, it can only pick one.
            let kind = if is_text {
                entry.mode().kind()
            } else {
                EntryKind::Link
            };
            outcome.tree.upsert(side.location(), kind, blob)?;
        }
    }
    Ok(())
}

/// Join the lines of each conflict in `text`, which has the markers of [`options_with_markers()`].
/// Backslashes are escaped as well, so that different conflicts never become the same line.
///
/// `None` if there are no markers, like in binary files.
fn conflicts_on_one_line(text: &[u8]) -> Option<Vec<u8>> {
    let [start, middle, end] = b"<=>".map(|marker| [marker; u8::MAX as usize]);
    let mut out = Vec::new();
    let mut in_conflict = false;
    for line in text.lines_with_terminator() {
        if line.starts_with(&start) {
            in_conflict = true;
            out.extend(b"conflict: ");
        } else if line.starts_with(&end) {
            in_conflict = false;
            out.push(b'\n');
        } else if !in_conflict {
            out.extend(line);
        } else if line.starts_with(&middle) {
            out.extend(br"\=\n");
        } else {
            out.extend(line.replace(r"\", r"\\").replace("\n", r"\n"));
        }
    }
    text.contains_str(start).then_some(out)
}

fn merge_base(
    repo: &gix::Repository,
    first: gix::ObjectId,
    second: gix::ObjectId,
) -> Result<Option<gix::ObjectId>> {
    Ok(repo.merge_base(first, second)?.map(gix::Id::detach))
}

fn peel_to_tree_or_empty(
    repo: &'_ gix::Repository,
    id: Option<gix::ObjectId>,
) -> Result<gix::Id<'_>> {
    Ok(match id {
        Some(id) => find_real_tree(
            &but_core::Commit::from_id(id.attach(repo))?,
            TreeKind::AutoResolution,
        )?,
        None => gix::ObjectId::empty_tree(repo.object_hash()).attach(repo),
    })
}

fn find_real_tree<'repo>(
    commit: &but_core::Commit<'repo>,
    side: TreeKind,
) -> anyhow::Result<gix::Id<'repo>> {
    Ok(if commit.is_conflicted() {
        let tree = commit.id.repo().find_tree(commit.tree)?;
        let conflicted_side = tree
            .find_entry(side.as_tree_entry_name())
            .context("Failed to get conflicted side of commit")?;
        conflicted_side.id()
    } else {
        commit.tree_id_or_auto_resolution()?
    })
}

fn commit_from_unconflicted_tree<'repo>(
    parents: &[gix::ObjectId],
    to_rebase: but_core::Commit<'repo>,
    resolved_tree_id: gix::Id<'repo>,
    sign_commit: SignCommit,
) -> anyhow::Result<(gix::ObjectId, ChangeId)> {
    let repo = to_rebase.id.repo();

    let change_id = to_rebase.change_id();
    let mut new_commit = to_rebase.inner;
    new_commit.tree = resolved_tree_id.detach();

    new_commit.message = but_core::commit::strip_conflict_markers(new_commit.message.as_ref());
    if let Some(pos) = new_commit
        .extra_headers()
        .find_pos(HEADERS_CONFLICTED_FIELD)
    {
        new_commit.extra_headers.remove(pos);
    }

    new_commit.parents = parents.into();

    Ok((
        crate::commit::create(
            repo,
            new_commit,
            DateMode::CommitterUpdateAuthorKeep,
            sign_commit,
            Some(change_id.clone()),
        )?,
        change_id,
    ))
}

#[expect(clippy::too_many_arguments)]
fn commit_from_conflicted_tree<'repo>(
    parents: &[gix::ObjectId],
    mut to_rebase: but_core::Commit<'repo>,
    resolved_tree_id: gix::Id<'repo>,
    cherry_pick: gix::merge::tree::Outcome<'_>,
    treat_as_unresolved: gix::merge::tree::TreatAsUnresolved,
    base_tree_id: gix::ObjectId,
    ours_tree_id: gix::ObjectId,
    theirs_tree_id: gix::ObjectId,
    sign_commit: SignCommit,
) -> anyhow::Result<(gix::ObjectId, ChangeId)> {
    let repo = resolved_tree_id.repo();

    let conflicted_files = conflict_entries_from_merge_outcome(&cherry_pick, treat_as_unresolved)?;

    let conflicted_files_string = toml::to_string(&conflicted_files)?;
    let conflicted_files_blob = repo.write_blob(conflicted_files_string.as_bytes())?;

    // Git knows the empty tree without an object, but diffing the commit made here needs one.
    repo.write_object(gix::objs::Tree::empty())?;

    let mut tree = repo.find_tree(resolved_tree_id)?.edit()?;

    tree.upsert(
        TreeKind::Ours.as_tree_entry_name(),
        EntryKind::Tree,
        ours_tree_id,
    )?;
    tree.upsert(
        TreeKind::Theirs.as_tree_entry_name(),
        EntryKind::Tree,
        theirs_tree_id,
    )?;
    tree.upsert(
        TreeKind::Base.as_tree_entry_name(),
        EntryKind::Tree,
        base_tree_id,
    )?;
    tree.upsert(
        TreeKind::AutoResolution.as_tree_entry_name(),
        EntryKind::Tree,
        resolved_tree_id,
    )?;
    tree.upsert(".conflict-files", EntryKind::Blob, conflicted_files_blob)?;

    let mut headers = to_rebase
        .headers()
        .unwrap_or_else(|| Headers::from_change_id(to_rebase.change_id()));
    headers.conflicted = None;
    to_rebase.tree = but_core::write_edited_tree(&mut tree).context("failed to write tree")?;
    to_rebase.parents = parents.into();

    to_rebase.inner.message =
        but_core::commit::add_conflict_markers(to_rebase.inner.message.as_ref());
    to_rebase.set_headers(&headers);

    let change_id = to_rebase.change_id();
    Ok((
        crate::commit::create(
            repo,
            to_rebase.inner,
            DateMode::CommitterUpdateAuthorKeep,
            sign_commit,
            Some(change_id.clone()),
        )?,
        change_id,
    ))
}

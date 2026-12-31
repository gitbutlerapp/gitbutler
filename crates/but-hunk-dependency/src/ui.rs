use std::fmt::Display;

use but_core::{
    RepositoryExt, UnifiedPatch,
    ref_metadata::StackId,
    unified_diff::{DiffHunk, filter_from_state},
};
use itertools::Itertools as _;
use serde::{Deserialize, Serialize};

use crate::input::{combine_hunks, merged_hunks};

fn hunk_dependencies_for_changes(
    repo: &gix::Repository,
    workspace: &but_graph::Workspace,
    changes: Vec<but_core::TreeChange>,
) -> anyhow::Result<HunkDependencies> {
    let repo = repo.clone().for_tree_diffing()?.with_object_memory();
    let (merged, shown) = crate::new_stacks_to_input_stacks(&repo, workspace)?;
    let merged = crate::WorkspaceRanges::try_from_stacks(merged)?;
    let shown = crate::WorkspaceRanges::try_from_stacks(shown)?;
    HunkDependencies::try_from_workspace_ranges(&repo, merged, shown, changes)
}

pub fn hunk_dependencies_for_workspace_changes_by_worktree_dir(
    repo: &gix::Repository,
    workspace: &but_graph::Workspace,
    worktree_changes: Option<Vec<but_core::TreeChange>>,
) -> anyhow::Result<HunkDependencies> {
    let worktree_changes = worktree_changes
        .map(Ok)
        .unwrap_or_else(|| but_core::diff::worktree_changes(repo).map(|wtc| wtc.changes))?;
    hunk_dependencies_for_changes(repo, workspace, worktree_changes)
}

/// A way to represent all hunk dependencies that would make it possible to know what can be applied, and were.
///
/// Note that the [`errors`](Self::errors) field may contain information about specific failures, while other paths
/// may have succeeded computing.
#[derive(Debug, Clone, Deserialize, Serialize, Default)]
#[cfg_attr(feature = "export-schema", derive(schemars::JsonSchema))]
pub struct HunkDependencies {
    /// A map from hunk diffs to stack and commit dependencies.
    pub diffs: Vec<(String, DiffHunk, Vec<HunkLock>)>,
    /// Errors that occurred during the calculation that should be presented in some way.
    // TODO: Does the UI really use whatever partial result that there may be? Should this be a real error?
    pub errors: Vec<crate::CalculationError>,
}
#[cfg(feature = "export-schema")]
but_schemars::register_sdk_type!(HunkDependencies);

impl HunkDependencies {
    /// The `merged` ranges say which commits a hunk can't go below, and the `shown` ones which
    /// commits its lines are from.
    pub fn try_from_workspace_ranges(
        repo: &gix::Repository,
        merged: crate::WorkspaceRanges,
        shown: crate::WorkspaceRanges,
        worktree_changes: Vec<but_core::TreeChange>,
    ) -> anyhow::Result<HunkDependencies> {
        let mut diffs = Vec::<(String, DiffHunk, Vec<HunkLock>)>::new();
        for change in worktree_changes {
            let mut filter =
                filter_from_state(repo, change.status.state(), UnifiedPatch::CONVERSION_MODE)?;
            let diff = change.unified_patch_with_filter(repo, 0, &mut filter)?;
            let Some(UnifiedPatch::Patch { hunks, .. }) = diff else {
                continue;
            };
            let as_merged = merged_hunks(&mut filter, false)?;
            let same_changes =
                combine_hunks(as_merged.clone(), hunks.iter().map(Into::into).collect());
            // The locks go with the hunks as they are shown, for clients to match them.
            for hunk in hunks {
                let same_change =
                    (same_changes.iter()).find(|same_change| same_change.contains((&hunk).into()));
                // What merging needs comes first, as absorbing goes by the first stack.
                let locks: Vec<_> = (as_merged.iter())
                    .filter(|part| same_change.is_some_and(|same| same.contains(**part)))
                    .filter_map(|part| {
                        merged.intersection(&change.path, part.old_start, part.old_lines)
                    })
                    .chain(shown.owners(&change.path, hunk.old_start, hunk.old_lines))
                    .flatten()
                    .map(|dependency| HunkLock {
                        commit_id: dependency.commit_id,
                        target: dependency.target,
                    })
                    .unique()
                    .collect();
                if !locks.is_empty() {
                    diffs.push((change.path.to_string(), hunk, locks));
                }
            }
        }

        Ok(HunkDependencies {
            diffs,
            errors: merged.errors,
        })
    }
}

/// A commit that owns this lock, along with the stack that owns it.
/// A hunk is locked when it depends on changes in commits that are in your workspace. A hunk can
/// be locked to more than one branch if it overlaps with more than one committed hunk.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "export-schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct HunkLock {
    /// The ID if available of the stack that contains
    /// [`commit_id`](Self::commit_id).
    pub target: HunkLockTarget,
    /// The commit the hunk applies to.
    #[serde(with = "but_serde::object_id")]
    #[cfg_attr(
        feature = "export-schema",
        schemars(schema_with = "but_schemars::object_id")
    )]
    pub commit_id: gix::ObjectId,
}
#[cfg(feature = "export-schema")]
but_schemars::register_sdk_type!(HunkLock);

/// The target of a hunk lock. If a stack is identifiable, then it's StackId
/// will be provided.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "export-schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase", tag = "type", content = "subject")]
pub enum HunkLockTarget {
    /// References a stack that has a StackId.
    Stack(
        #[cfg_attr(
            feature = "export-schema",
            schemars(schema_with = "but_schemars::stack_id")
        )]
        StackId,
    ),
    /// The hunk is locked to a stack that we can't reference because it didn't
    /// have a StackId. This is likely because the stack that the change is
    /// locked to doesn't have any associated metadata or doesn't have anything
    /// we can use to associate it with metadata.
    Unidentified,
}
#[cfg(feature = "export-schema")]
but_schemars::register_sdk_type!(HunkLockTarget);

impl From<HunkLockTarget> for Option<StackId> {
    fn from(val: HunkLockTarget) -> Self {
        match val {
            HunkLockTarget::Stack(s) => Some(s),
            HunkLockTarget::Unidentified => None,
        }
    }
}

impl Display for HunkLockTarget {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Stack(s) => write!(f, "{s}"),
            Self::Unidentified => write!(f, "unidentified"),
        }
    }
}

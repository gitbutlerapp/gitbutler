use std::collections::{HashMap, HashSet};

use but_core::TreeStatusKind;
use gix::bstr::BString;
use itertools::Itertools;
use serde::{Deserialize, Serialize};

use crate::{InputCommit, InputDiffHunk, InputStack, ui::HunkLockTarget};

mod hunk;
pub use hunk::HunkRange;

mod paths;
use paths::PathRanges;

#[derive(Debug)]
pub struct WorkspaceRanges {
    paths: HashMap<BString, Vec<HunkRange>>,
    pub errors: Vec<CalculationError>,
}

/// An error that can say what went wrong when computing the hunk ranges for a commit in a stack at a given path.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "export-schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct CalculationError {
    pub error_message: String,
    pub target: HunkLockTarget,
    #[serde(serialize_with = "but_serde::object_id::serialize")]
    #[cfg_attr(
        feature = "export-schema",
        schemars(schema_with = "but_schemars::object_id")
    )]
    pub commit_id: gix::ObjectId,
    #[serde(serialize_with = "but_serde::bstring_lossy::serialize")]
    #[cfg_attr(
        feature = "export-schema",
        schemars(schema_with = "but_schemars::bstring_lossy")
    )]
    pub path: BString,
}
#[cfg(feature = "export-schema")]
but_schemars::register_sdk_type!(CalculationError);

#[derive(Debug, Default)]
struct StackRanges {
    paths: HashMap<BString, PathRanges>,
}

/// A struct for collecting hunk ranges by path, before they get merged into a single dimension
/// representing the workspace view.
impl StackRanges {
    fn add(
        &mut self,
        target: HunkLockTarget,
        commit_id: gix::ObjectId,
        path: BString,
        change_type: TreeStatusKind,
        diffs: Vec<InputDiffHunk>,
    ) -> anyhow::Result<()> {
        self.paths
            .entry(path)
            .or_default()
            .add(target, commit_id, change_type, diffs)?;

        Ok(())
    }

    pub fn unique_paths(&self) -> HashSet<BString> {
        self.paths
            .keys()
            .unique()
            .map(|path| path.to_owned())
            .collect::<HashSet<BString>>()
    }
}

/// Provides blame-like functionality for looking up what commit(s) have touched a specific line
/// number range for a given path.
///
/// First it combines changes per branch sequentially by commit, allowing for dependent changes
/// where one commit introduces changes that overwrites previous changes.
///
/// It then combines the changes per branch into a single vector with line numbers that should
/// match the workspace commit. These per branch changes are assumed and required to be
/// independent without overlap.
impl WorkspaceRanges {
    pub fn try_from_stacks(input_stacks: Vec<InputStack>) -> anyhow::Result<WorkspaceRanges> {
        let mut stacks = vec![];
        let mut errors = vec![];
        for input_stack in input_stacks {
            let mut stack_ranges = StackRanges {
                ..Default::default()
            };
            let InputStack {
                target: stack_id,
                commits_from_base_to_tip: commits,
            } = input_stack;
            for commit in commits {
                let InputCommit { commit_id, files } = commit;
                for file in files {
                    if let Some(error) = stack_ranges
                        .add(
                            stack_id,
                            commit_id,
                            file.path.clone(),
                            file.change_type,
                            file.hunks,
                        )
                        .err()
                    {
                        errors.push(CalculationError {
                            error_message: error.to_string(),
                            target: stack_id,
                            commit_id,
                            path: file.path,
                        });
                    }
                }
            }
            stacks.push(stack_ranges);
        }
        let paths = stacks
            .iter()
            .flat_map(StackRanges::unique_paths)
            .unique()
            .collect_vec();
        Ok(WorkspaceRanges {
            paths: paths
                .iter()
                .map(|path| (path.clone(), combine_path_ranges(path, &stacks)))
                .collect(),
            errors,
        })
    }

    /// The ranges of the commits that a hunk with these old lines depends on, as it overlaps or
    /// borders them.
    pub fn intersection(&self, path: &BString, start: u32, lines: u32) -> Option<Vec<&HunkRange>> {
        self.ranges(path, |range| range.touches(start, lines))
    }

    /// The ranges of the commits that last changed the lines a hunk replaces, or the lines next to it
    /// if it only adds some.
    pub(crate) fn owners(&self, path: &BString, start: u32, lines: u32) -> Option<Vec<&HunkRange>> {
        self.ranges(path, |range| match lines {
            0 => range.touches(start, lines),
            _ => range.start < start + lines && start < range.start + range.lines,
        })
    }

    fn ranges(
        &self,
        path: &BString,
        is_match: impl Fn(&HunkRange) -> bool,
    ) -> Option<Vec<&HunkRange>> {
        let ranges = self
            .paths
            .get(path)?
            .iter()
            .filter(|range| {
                // Every hunk depends on a commit that adds or deletes the file.
                range.change_type != TreeStatusKind::Modification || is_match(range)
            })
            .collect_vec();
        (!ranges.is_empty()).then_some(ranges)
    }

    pub fn ranges_by_path_map(&self) -> &HashMap<BString, Vec<HunkRange>> {
        &self.paths
    }
}

/// Combines ranges from multiple branches/stacks into a single vector
/// with adjusted line numbers. For this to work it is required that changes
/// between stacks are not overlapping, which is already a hard requirement.
fn combine_path_ranges(path: &BString, stacks: &[StackRanges]) -> Vec<HunkRange> {
    let mut result: Vec<HunkRange> = vec![];

    let filtered_paths = stacks
        .iter()
        .filter_map(|stack| stack.paths.get(path))
        .collect_vec();

    // Tracks the cumulative lines added/removed.
    let mut line_shifts = vec![0i32; filtered_paths.len()];

    // Next hunk to consider for each branch containing path.
    let mut hunk_indexes: Vec<usize> = vec![0; filtered_paths.len()];

    // Hunks are positioned as if only their own stack was applied, so compare where they end up
    // with the lines that the other stacks added or removed above them.
    while let Some((next_index, hunk)) = filtered_paths
        .iter()
        .enumerate()
        .filter_map(|(i, path_dep)| {
            let hunk = path_dep.hunk_ranges.get(hunk_indexes[i])?;
            let start = hunk.start.saturating_add_signed(line_shifts[i]);
            Some((i, HunkRange { start, ..*hunk }))
        })
        // Lines added above a line come before what another stack makes of that line.
        .min_by_key(|(_, hunk)| {
            (
                hunk.start,
                i64::from(hunk.lines) - i64::from(hunk.line_shift),
            )
        })
    {
        hunk_indexes[next_index] += 1;

        for (i, shift) in line_shifts.iter_mut().enumerate() {
            if i != next_index {
                *shift += hunk.line_shift;
            }
        }
        result.push(hunk);
    }
    result
}

#[cfg(test)]
mod tests;

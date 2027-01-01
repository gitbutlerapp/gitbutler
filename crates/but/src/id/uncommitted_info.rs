use std::collections::HashSet;

use bstr::BString;

use crate::{
    id::id_usage::UintId,
    utils::change_source::{ChangeSourceId, DiffHunks, SourceChanges},
};

pub(crate) struct UncommittedInfo {
    /// Uncommitted changes, each with what splits it into hunks, partitioned by the checkout they
    /// come from and their path.
    ///
    /// Ordered by source and then path, so the same working state always yields the same IDs.
    pub(crate) partitioned_changes: Vec<(ChangeSourceId, but_core::TreeChange, DiffHunks)>,
    /// The short filenames of every source, which all compete for the same short
    /// IDs as branches do.
    pub(crate) uncommitted_short_filenames: HashSet<BString>,
}

impl UncommittedInfo {
    pub(crate) fn from_sources(sources: impl IntoIterator<Item = SourceChanges>) -> Self {
        let mut uncommitted_short_filenames = HashSet::new();
        let mut partitioned_changes: Vec<(ChangeSourceId, but_core::TreeChange, DiffHunks)> =
            vec![];

        for SourceChanges {
            source,
            changes,
            diff_hunks,
        } in sources
        {
            for change in changes {
                if change.path.len() <= UintId::LENGTH_LIMIT {
                    uncommitted_short_filenames.insert(change.path.clone());
                }
                partitioned_changes.push((source.clone(), change, diff_hunks.clone()));
            }
        }

        partitioned_changes.sort_by(
            |(lhs_source_id, lhs_change, _), (rhs_source_id, rhs_change, _)| {
                lhs_source_id
                    .cmp(rhs_source_id)
                    .then_with(|| lhs_change.path.cmp(&rhs_change.path))
            },
        );

        Self {
            partitioned_changes,
            uncommitted_short_filenames,
        }
    }
}

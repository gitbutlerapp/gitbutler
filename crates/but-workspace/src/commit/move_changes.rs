use anyhow::{Result, bail};
use but_core::{DiffSpec, RefMetadata, RepositoryExt};
use but_error::bail_precondition;
use but_rebase::{
    commit::DateMode,
    graph_rebase::{Editor, Selector, SuccessfulRebase, ToCommitSelector},
};

use crate::tree_manipulation::{ChangesSource, create_tree_without_diff};

#[derive(Debug)]
pub struct MoveChangesOutcome<'ws, 'meta, M: RefMetadata> {
    pub rebase: SuccessfulRebase<'ws, 'meta, M>,
    /// Selector pointing to the source commit (with changes removed)
    pub source_selector: Selector,
    /// Selector pointing to the destination commit (with changes added)
    pub destination_selector: Selector,
}

/// Move changes from one commit to another.
///
/// This operation removes the specified changes from the source commit and
/// applies them to the destination commit using a three-way merge.
///
/// ## Parameters
///
/// - `changes_to_move`: The changes to move (as "subtraction" specs)
/// - `context_lines`: Number of context lines for hunk matching
///
/// ## Returns
///
/// Returns the rebase outcome along with selectors pointing to both the
/// modified source and destination commits. The caller should call
/// `outcome.rebase.materialize(Default::default())` to persist the changes.
pub fn move_changes_between_commits<'ws, 'meta, M: RefMetadata>(
    mut editor: Editor<'ws, 'meta, M>,
    source_commit: impl ToCommitSelector,
    destination_commit: impl ToCommitSelector,
    changes_to_move: impl IntoIterator<Item = DiffSpec>,
    context_lines: u32,
) -> Result<MoveChangesOutcome<'ws, 'meta, M>> {
    let (source_selector, source_commit) = editor.find_selectable_commit(source_commit)?;
    let (destination_selector, destination_commit) =
        editor.find_selectable_commit(destination_commit)?;

    if source_commit.id == destination_commit.id {
        // Select the commit to get a valid selector, then just rebase (no-op)
        let outcome = editor.rebase()?;
        return Ok(MoveChangesOutcome {
            rebase: outcome,
            source_selector,
            destination_selector,
        });
    }

    let destination_was_conflicted = destination_commit.attach(editor.repo()).is_conflicted();

    // Step 1: Get the source commit and its tree
    let source_tree_id = {
        let source_commit = source_commit.clone().attach(editor.repo());
        if source_commit.is_conflicted() {
            bail!("Source commit must not be conflicted")
        }
        source_commit.tree
    };

    let (source_tree_without_changes_id, dropped_diffs) = create_tree_without_diff(
        editor.repo(),
        ChangesSource::Commit {
            id: source_commit.id,
        },
        changes_to_move,
        context_lines,
    )?;

    if !dropped_diffs.is_empty() {
        bail!("Failed to extract described changes from source commit");
    }

    let new_source_commit_id = {
        let mut new_source_commit = source_commit;
        new_source_commit.tree = source_tree_without_changes_id;
        editor.new_commit(new_source_commit, DateMode::CommitterUpdateAuthorKeep)?
    };

    editor.amend_pick(source_selector, new_source_commit_id)?;

    // Rebase and get potentially rebased destination commit
    let mut editor = editor.rebase()?.into_editor();
    let (_, rebased_destination_commit) = editor.find_selectable_commit(destination_selector)?;
    let destination_tree_id = {
        let rebased_destination_commit = rebased_destination_commit.clone().attach(editor.repo());
        if rebased_destination_commit.is_conflicted() {
            if destination_was_conflicted {
                bail_precondition!(
                    "The commit to move changes into has conflicts. Resolve them first."
                )
            }
            bail_precondition!(
                "The changes conflict with the destination commit, so they can't move into it"
            )
        }
        rebased_destination_commit.tree
    };

    let destination_tree_with_changes = {
        let repo = editor.repo();
        let (fail_fast_options, conflict_kind) = repo.merge_options_fail_fast()?;
        let mut merge_result = repo.merge_trees(
            source_tree_without_changes_id,
            source_tree_id,
            destination_tree_id,
            Default::default(),
            fail_fast_options,
        )?;

        if merge_result.has_unresolved_conflicts(conflict_kind) {
            bail_precondition!(
                "The changes conflict with the destination commit, so they can't move into it"
            );
        }

        but_core::write_edited_tree(&mut merge_result.tree)?
    };

    let new_destination_commit_id = {
        let mut commit = rebased_destination_commit;
        commit.tree = destination_tree_with_changes;
        editor.new_commit(commit, DateMode::CommitterUpdateAuthorKeep)?
    };

    editor.amend_pick(destination_selector, new_destination_commit_id)?;

    let outcome = editor.rebase()?;

    Ok(MoveChangesOutcome {
        rebase: outcome,
        source_selector,
        destination_selector,
    })
}

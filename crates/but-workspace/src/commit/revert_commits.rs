use bstr::{BString, ByteVec as _};
use but_core::{RefMetadata, commit::SignCommit};
use but_rebase::{
    graph_rebase::{
        Editor, LookupStep as _, Selector, SuccessfulRebase,
        mutate::{InsertSide, RelativeTo},
    },
    merge::ConflictErrorContext,
};
use gix::prelude::ObjectIdExt as _;
use itertools::Itertools as _;

use super::cherry_pick_commits;

/// Why [`revert_commits()`] refused: a source isn't in the history that its revert goes on.
///
/// It sits below the [`but_error::Context`] with the message, for callers to downcast to.
#[derive(Debug)]
pub struct NotInHistory;

impl std::fmt::Display for NotInHistory {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the commit is not in the history that the revert goes on")
    }
}

/// Revert commits above or below a commit, or below a reference, in the workspace graph: each
/// source gets a new commit that undoes its changes, with the message `git revert` would give it.
///
/// Sources may live anywhere in the repository and are placed as [`cherry_pick_commits()`] places
/// its copies, so to revert several commits that build on each other, pass the newest first.
/// Reverting a merge commit undoes everything it brought into its first parent.
///
/// A revert that doesn't apply cleanly becomes a conflicted commit. It fails with
/// [`but_error::Code::PreconditionFailed`] if there is nothing to undo where it goes, if it
/// conflicts with another branch in the workspace, or if the source itself is conflicted.
pub fn revert_commits<'ws, 'meta, M: RefMetadata>(
    editor: Editor<'ws, 'meta, M>,
    source_commits: impl IntoIterator<Item = gix::ObjectId>,
    relative_to: RelativeTo,
    side: InsertSide,
) -> anyhow::Result<(SuccessfulRebase<'ws, 'meta, M>, Vec<Selector>)> {
    let source_commits: Vec<_> = source_commits.into_iter().unique().collect();
    let inverses: Vec<_> = (source_commits.iter())
        .map(|source| inverse_of(&editor, *source))
        .collect::<anyhow::Result<_>>()?;
    let (rebase, reverts) = cherry_pick_commits(editor, inverses, relative_to, side)
        .map_err(refuse_workspace_conflict)?;
    let repo = rebase.repo();
    for (source, revert) in source_commits.iter().zip(&reverts) {
        let revert = but_core::Commit::from_id(rebase.lookup_pick(*revert)?.attach(repo))?;
        let changes_nothing =
            !revert.is_conflicted() && revert.tree == first_parent_tree(repo, &revert.parents)?;
        // A copy of the source, as a rebase leaves, can still be undone.
        if (changes_nothing || revert.is_conflicted()) && !repo.is_ancestor(*source, revert.id)? {
            let refusal = but_error::Context::new(format!(
                "{} isn't in the history the revert goes on. If it landed upstream, update the workspace first",
                source.to_hex_with_len(7),
            ));
            return Err(anyhow::anyhow!(NotInHistory)
                .context(refusal.with_code(but_error::Code::PreconditionFailed)));
        }
        if changes_nothing {
            but_error::bail_precondition!(
                "Nothing to revert: {} has no changes left to undo",
                source.to_hex_with_len(7),
            );
        }
    }
    Ok((rebase, reverts))
}

/// Say what to do about it if `err` is that the revert can't be in the workspace with another branch.
fn refuse_workspace_conflict(err: anyhow::Error) -> anyhow::Error {
    let Some(conflict) = err.downcast_ref::<ConflictErrorContext>() else {
        return err;
    };
    let paths = conflict.paths.iter().join(", ");
    let refusal = but_error::Context::new(format!(
        "The revert conflicts with another branch in the workspace, in {paths}. \
         Unapply that branch, then revert again"
    ));
    err.context(refusal.with_code(but_error::Code::PreconditionFailed))
}

/// A commit on top of `source` that takes the tree back to that of `source`'s first parent.
/// Picked elsewhere, it undoes there what `source` changed.
fn inverse_of<M: RefMetadata>(
    editor: &Editor<'_, '_, M>,
    source: gix::ObjectId,
) -> anyhow::Result<gix::ObjectId> {
    let source = but_core::Commit::from_id(source.attach(editor.repo()))?;
    if source.is_conflicted() {
        but_error::bail_precondition!(
            "{} is conflicted. Resolve it before reverting it",
            source.id.to_hex_with_len(7)
        );
    }
    let mut inverse = editor.empty_commit()?;
    // An empty commit has the committer for its author.
    if let Some(author) = editor.repo().author().transpose()? {
        inverse.inner.author = author.into();
    }
    inverse.inner.tree = first_parent_tree(editor.repo(), &source.parents)?;
    inverse.inner.parents = [source.id.detach()].into();
    inverse.inner.message = revert_message(&source);
    // Unsigned, as only the commit picked from it is kept.
    but_core::commit::create(editor.repo(), inverse.inner, None, SignCommit::No)
}

fn first_parent_tree(
    repo: &gix::Repository,
    parents: &[gix::ObjectId],
) -> anyhow::Result<gix::ObjectId> {
    Ok(match parents.first() {
        Some(parent) => but_core::Commit::from_id(parent.attach(repo))?
            .tree_id_or_auto_resolution()?
            .detach(),
        None => gix::ObjectId::empty_tree(repo.object_hash()),
    })
}

/// The message `git revert` gives the revert of `source`.
fn revert_message(source: &but_core::Commit<'_>) -> BString {
    let title = gix::objs::commit::MessageRef::from_bytes(source.message.as_ref()).summary();
    let mut out = BString::default();
    match title.strip_prefix(b"Revert \"") {
        Some(reverted) if !reverted.starts_with(b"Revert \"") => {
            out.push_str("Reapply \"");
            out.push_str(reverted);
        }
        _ => {
            out.push_str("Revert \"");
            out.push_str(title.as_ref());
            out.push_str("\"");
        }
    }
    out.push_str(format!("\n\nThis reverts commit {}", source.id));
    if let [first_parent, _, ..] = source.parents.as_slice() {
        out.push_str(format!(", reversing\nchanges made to {first_parent}"));
    }
    out.push_str(".\n");
    out
}

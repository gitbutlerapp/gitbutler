#[derive(Default, Debug, Clone)]
pub struct Options {
    /// This is typically to be avoided, but may be used if you want to change the HEAD location yourself.
    pub skip_head_update: bool,
    /// If set, use this tree instead of `HEAD^{tree}` as the merge base when
    /// resolving the worktree snapshot against the new HEAD.
    ///
    /// Set this to `HEAD^{tree}` + consumed changes (additive-only) after a
    /// commit/amend so the consumed hunks cancel in the 3-way merge and don't
    /// reappear as uncommitted changes.
    pub merge_base_override: Option<gix::ObjectId>,
    /// Most callers should keep the default refusal and surface a higher-level
    /// conflict workflow instead. Rebase materialization may opt in when it
    /// intentionally created the conflicted commit it is about to materialize.
    pub allow_conflicted_commit_checkout: bool,
    /// Normally, the 3-way merge between the merge base override, the working
    /// directory, and the new HEAD must not result in a conflict. If this field
    /// is true, such a conflict is allowed; all stages in all conflicts will be
    /// written to the index.
    pub allow_uncommitted_changes_to_conflict_with_new_head: bool,
    /// If set, carry these uncommitted changes to the new HEAD instead of the worktree's own. Can't
    /// be used with [`Self::merge_base_override`].
    pub swap_uncommitted_changes: Option<SwapUncommittedChanges>,
}

/// Uncommitted changes that take the place of the ones in a worktree, like popping a stash after
/// the worktree's own changes were committed, saved or given up.
///
/// They are not staged afterwards, and neither is anything else: what only the index held, like a
/// staged version of a file that was edited again, is dropped. If they conflict with the new HEAD
/// and that is allowed, a file in the way of a directory is moved aside, or the other way around.
#[derive(Debug, Clone, Copy)]
pub struct SwapUncommittedChanges {
    /// The tree of the whole worktree, including untracked files but not ignored ones, whose
    /// changes the caller has committed or saved. Checkout refuses if the worktree holds other
    /// changes. `None` discards what the worktree holds instead, even files that can't be read,
    /// like if their filter fails.
    pub worktree: Option<gix::ObjectId>,
    /// The tree that `changed` was made on.
    pub base: gix::ObjectId,
    /// `base` with the uncommitted changes to carry.
    pub changed: gix::ObjectId,
}

#[derive(Clone)]
pub struct Outcome {
    /// If `new_head_id` was a commit, these are the ref-edits returned after performing the transaction.
    pub head_update: Option<Vec<gix::refs::transaction::RefEdit>>,
    /// True if a conflict occurred during checkout. This is always false if
    /// [Options::allow_uncommitted_changes_to_conflict_with_new_head] is false.
    pub conflict_occurred: bool,
}

/// Why [super::safe_checkout_from_head()] refused: uncommitted changes would be overwritten.
///
/// It sits below the [`but_error::Context`] with the message, so callers can tell this refusal
/// from other preconditions by downcasting to it.
#[derive(Debug)]
pub struct UncommittedChangesInTheWay;

impl std::fmt::Display for UncommittedChangesInTheWay {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("uncommitted changes are in the way")
    }
}

impl UncommittedChangesInTheWay {
    /// The refusal to overwrite the uncommitted changes at `paths`, quoted and sorted.
    pub(in crate::worktree::checkout) fn refusal(paths: &[String]) -> anyhow::Error {
        anyhow::anyhow!(UncommittedChangesInTheWay).context(
            but_error::Context::new(format!(
                "Uncommitted files would be overwritten by checkout: {}",
                paths.join(", ")
            ))
            .with_code(but_error::Code::PreconditionFailed),
        )
    }
}

pub(crate) mod function;
mod utils;
mod write;

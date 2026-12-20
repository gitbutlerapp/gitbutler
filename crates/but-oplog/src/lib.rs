//! The operations log, short: Oplog, is a sequence of restore points, which each restore point implemented as snapshots.
//! Snapshots contain enough information to restore what we are interested in.
//!
//! ### Snapshots
//!
//! For simplicity, snapshots of "what we are interested in" is all state that contributes to the GitButler experience, such as:
//!
//! * where `HEAD` points to
//! * the position of all references in the Workspace
//!     - the positions of stash references
//! * metadata stored in the database
//!
//! Note the absence of uncommitted and untracked files, as it's something we'd not want to track for the user - they have to do this
//! themselves and voluntarily via stashes. We only manipulate data that is stored in Git or that is owned and maintained by GitButler.
//!
//! It's controlled by the caller which of these (or parts) are stored and to what extent just as an optimisation.
//!
//! ### The Log
//!
//! Snapshots are merely Git trees that contain information, and they can be arranged using commits to bring them in order, and to
//! attach metadata about the operation that created them.
//!
//! This is where the Log part comes into play, as it associates commits with these trees, and the parent-child relationships of these commits
//! form the log.
//!
//! #### Undo/Redo
//!
//! Undo can be implemented by keeping track of which position in the Log we are currently in using its Head, and by restoring all relevant state
//! to the snapshot it's pointing to. To support a redo, and if this is the most recent entry in the Log as pointed to by its tip, we'd have to
//! create another snapshot to capture that state so there is something to go back to.
//!
//! From that point on, one can move freely through the log backwards and forwards. Worktree changes complicate this, because it's unclear to me to what
//! extent we should even handle them - my take is to not keep them in oplog snapshots at all and force the user to stash them away.
//!
//! When creating a new snapshot while the head isn't at the tip of the log, for simplicity we "forget" the snapshots between the head and the tip, and
//! move the tip to the new snapshot instead.
//!
//! ### Mode of operation: Side Effect
//!
//! When applying a mutation to the repository, the oplog runs as a side effect. The *effect* itself changes state, and is expected to either fully succeed,
//! or leave no trace of ever running.
//!
//! This means that snapshots have to be recorded in such a way that they can't be observed until they are committed, which happens only when the
//! *effect* succeeds. On failure, there is no entry in the oplog.
//!
//! ### Status of the implementation
//!
//! Right now it's merely a letter of intent with an API sketch that is sufficient to 'record but not persist unless command is successful'.
//! Note that the `gitbutler-oplog` is still the backbone of this implementation, but modified to the extent necessary.
//! Legacy commands will always see their restore point created as their failure might leave partial changes that might still be undoable
//! with the restore point.
//!
//! Non-legacy commands can use the [`UnmaterializedOplogSnapshot`] utility to insert the snapshot into the log on successful effects.
#![forbid(unsafe_code)]

/// This is just a sketch for an in-memory snapshot that isn't observable through the on-disk repository.
/// It will be committed only if the main effect of a function was successfully applied.
/// This works only if that effect is known to only apply in full, or not at all (at least in 99.9% of the cases).
///
/// NOTE: if this utility type should really take a `Context` as parameter, it should be in `but-api`.
pub struct UnmaterializedOplogSnapshot {
    #[cfg(feature = "legacy")]
    tree_id: gix::ObjectId,
    #[cfg(feature = "legacy")]
    details: gitbutler_oplog::entry::SnapshotDetails,
}

#[cfg(feature = "legacy")]
pub use oplog_snapshot::UndescribedOplogSnapshot;

/// legacy types for easy of use, all provided by `gitbutler-oplog`.
#[cfg(feature = "legacy")]
pub mod legacy {
    pub use gitbutler_oplog::entry::{OperationKind, SnapshotDetails, Trailer};
}

#[cfg(feature = "legacy")]
mod oplog_snapshot {
    use but_core::DryRun;
    use but_ctx::{
        Context,
        access::{RepoExclusive, RepoShared},
    };
    use gitbutler_oplog::OplogExt;

    use crate::UnmaterializedOplogSnapshot;

    /// An [`UnmaterializedOplogSnapshot`] for an effect that only says how to describe it, or
    /// whether to record it at all, once it ran. Drop it to record nothing.
    pub struct UndescribedOplogSnapshot {
        tree_id: gix::ObjectId,
    }

    impl UndescribedOplogSnapshot {
        /// Prepare a snapshot that also preserves `ref_names`, with the rules and failures of
        /// [`UnmaterializedOplogSnapshot::from_details_with_refs_and_perm()`].
        pub fn from_refs_with_perm(
            ctx: &Context,
            ref_names: &[&gix::refs::FullNameRef],
            perm: &RepoShared,
            dry_run: DryRun,
        ) -> Option<Self> {
            if dry_run.into() {
                return None;
            }

            match Self::prepare(ctx, ref_names, perm) {
                Ok(snapshot) => Some(snapshot),
                Err(err) => {
                    tracing::warn!(?err, "Failed to prepare unmaterialized oplog snapshot");
                    None
                }
            }
        }

        fn prepare(
            ctx: &Context,
            ref_names: &[&gix::refs::FullNameRef],
            perm: &RepoShared,
        ) -> anyhow::Result<Self> {
            let tree_id = if ref_names.is_empty() {
                ctx.prepare_snapshot(perm)?
            } else {
                ctx.prepare_snapshot_with_refs(ref_names, perm)?
            };
            Ok(Self { tree_id })
        }

        /// Describe the snapshot with `details`, so it can be committed to the oplog.
        pub fn with_details(
            self,
            details: gitbutler_oplog::entry::SnapshotDetails,
        ) -> UnmaterializedOplogSnapshot {
            UnmaterializedOplogSnapshot {
                tree_id: self.tree_id,
                details,
            }
        }
    }

    impl UnmaterializedOplogSnapshot {
        /// Create a new instance from `details`, which is a snapshot that isn't committed to the oplog yet.
        /// When `dry_run` is enabled, return `None` instead of preparing
        /// a snapshot tree. If snapshot preparation fails, the error is logged
        /// as a warning and ignored, and return `None`.
        pub fn from_details_with_perm(
            ctx: &but_ctx::Context,
            details: gitbutler_oplog::entry::SnapshotDetails,
            perm: &RepoShared,
            dry_run: DryRun,
        ) -> Option<Self> {
            Self::from_details_with_refs_and_perm(ctx, details, &[], perm, dry_run)
        }

        /// Create a snapshot that also preserves `ref_names` for undo and redo, restoring or,
        /// if one did not exist yet, deleting each.
        ///
        /// If a linked worktree has one of `ref_names` checked out, undo moves it there too and
        /// leaves that worktree's files alone. Only pass such a ref for an operation that leaves
        /// those files alone too.
        pub fn from_details_with_refs_and_perm(
            ctx: &but_ctx::Context,
            details: gitbutler_oplog::entry::SnapshotDetails,
            ref_names: &[&gix::refs::FullNameRef],
            perm: &RepoShared,
            dry_run: DryRun,
        ) -> Option<Self> {
            UndescribedOplogSnapshot::from_refs_with_perm(ctx, ref_names, perm, dry_run)
                .map(|snapshot| snapshot.with_details(details))
        }
    }

    impl UnmaterializedOplogSnapshot {
        /// Prepare a required checkpoint before a mutation that needs snapshot-based rollback.
        /// Unlike best-effort timeline recording, failure must prevent the mutation from starting.
        /// `ref_names` are recorded too, even those that don't exist yet, so restoring the
        /// checkpoint deletes a reference the mutation created.
        pub fn prepare_checkpoint(
            ctx: &Context,
            details: gitbutler_oplog::entry::SnapshotDetails,
            ref_names: &[&gix::refs::FullNameRef],
            perm: &RepoShared,
        ) -> anyhow::Result<UnmaterializedOplogSnapshot> {
            Ok(UndescribedOplogSnapshot::prepare(ctx, ref_names, perm)?.with_details(details))
        }

        /// Also preserve `ref_names` for undo and redo, restoring or, if one did not exist yet,
        /// deleting each. Call it before the main effect changes them in `repo`. Those the
        /// snapshot lists already stay as they are.
        pub fn add_refs(
            &mut self,
            repo: &gix::Repository,
            ref_names: &[gix::refs::FullName],
        ) -> anyhow::Result<()> {
            self.tree_id = gitbutler_oplog::add_snapshot_refs(repo, self.tree_id, ref_names)?;
            Ok(())
        }

        /// Restore the checkpoint without publishing it or appending a restore operation.
        /// Restore or drop any metadata writers from the failed operation first, so
        /// they cannot write the failed mutation back after rollback.
        pub fn rollback(self, ctx: &mut Context, perm: &mut RepoExclusive) -> anyhow::Result<()> {
            gitbutler_oplog::restore_checkpoint(ctx, self.tree_id, perm)
        }

        /// Call this method only if the main effect succeeded so the snapshot should be added to the operation log,
        /// using `ctx` with granted edit `perm`ission.
        pub fn commit(self, ctx: &Context, perm: &mut RepoExclusive) -> anyhow::Result<()> {
            let _commit_id = ctx.commit_snapshot(self.tree_id, self.details, perm)?;
            Ok(())
        }
    }
}

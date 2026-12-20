use crate::commit::json::ChangesSource;
use but_api_macros::but_api;
use but_core::{DiffSpec, DryRun};
use but_oplog::legacy::{OperationKind, SnapshotDetails};
use but_transaction::{Done, TransactionOptions, with_transaction_options};
use but_workspace::commit::ChangeSource;
use gix::bstr::ByteSlice;
use tracing::instrument;

use super::types::CommitCreateResult;

/// Amend the commit at `commit_id` with the `changes` of `changes_source` and
/// record an oplog snapshot on success.
///
/// This performs the rewrite under exclusive worktree access and creates a
/// best-effort `AmendCommit` oplog entry if the operation succeeds. For a linked
/// worktree `changes_source` it also covers the branch that worktree has checked
/// out, so undo leaves the change uncommitted there. When `dry_run` is enabled,
/// the returned workspace previews the amended commit and no oplog entry is
/// persisted. For lower-level implementation details, see
/// [`but_workspace::commit::commit_amend()`].
#[but_api(try_from = crate::commit::json::CommitCreateResult)]
#[instrument(err(Debug))]
pub fn commit_amend(
    ctx: &mut but_ctx::Context,
    commit_id: gix::ObjectId,
    changes: Vec<DiffSpec>,
    changes_source: ChangesSource,
    dry_run: DryRun,
) -> anyhow::Result<CommitCreateResult> {
    let mut guard = ctx.exclusive_worktree_access();
    let worktree_ref = crate::worktrees::changes_source_ref(ctx, &changes_source)?;
    let worktree = crate::worktrees::open_changes_source(ctx, &changes_source)?;
    let (amended, workspace) = with_transaction_options(
        ctx,
        guard.write_permission(),
        TransactionOptions {
            snapshot_refs: worktree_ref.as_ref().map(|name| name.as_ref()).as_slice(),
            dry_run,
            ..Default::default()
        },
        |mut tx| {
            let source = worktree
                .as_ref()
                .map_or(ChangeSource::Head, |(name, repo)| ChangeSource::Worktree {
                    repo,
                    name: name.as_bstr(),
                });
            let value = tx.amend_commit(
                commit_id,
                changes,
                source,
                but_workspace::commit::Conflicts::Reject,
            )?;
            Ok(Done {
                undo: Some(SnapshotDetails::new(OperationKind::AmendCommit)),
                value,
            })
        },
    )?;

    Ok(CommitCreateResult {
        new_commit: amended.new_commit.map(|commit| commit.id),
        rejected_specs: amended.rejected_specs,
        workspace,
    })
}

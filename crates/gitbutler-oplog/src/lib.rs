pub mod entry;
mod oplog;
pub use oplog::OplogExt;
pub use oplog::RestoreKind;
pub use oplog::{
    BranchInOtherWorktree, OtherWorktreeSwitched, add_snapshot_refs, keep_written_on_undo,
    peel_restore_snapshot, restore_checkpoint,
};
mod reflog;
mod snapshot;
pub use snapshot::SnapshotExt;
mod state;

/// The name of the file holding our state, useful for watching for changes.
const OPLOG_FILE_NAME: &str = "operations-log.toml";

use std::{path::PathBuf, sync::Arc};

use but_ctx::ProjectHandleOrLegacyProjectId;
use gitbutler_operating_modes::OperatingMode;

/// An event telling the receiver something about the state of the application which just changed.
#[derive(Debug, Clone)]
pub enum Change {
    /// Emitted when a fetch updates the repository's fetched state.
    GitFetch(ProjectHandleOrLegacyProjectId),
    /// Emitted when HEAD or the associated edit-mode session may have changed.
    GitHead {
        project_id: ProjectHandleOrLegacyProjectId,
        /// The symbolic ref HEAD points at, or `None` when HEAD is detached.
        head: Option<String>,
        operating_mode: OperatingMode,
    },
    /// Emitted when the commit at the current HEAD changes.
    GitActivity {
        project_id: ProjectHandleOrLegacyProjectId,
        head_sha: String,
    },
    /// Emitted when branches, remote-tracking state, or an external refresh may have changed which
    /// commits and branches compose the GitButler workspace.
    WorkspaceActivity {
        project_id: ProjectHandleOrLegacyProjectId,
        /// An external forge mutation also warrants a live refresh of the review listing.
        forge: bool,
    },
    /// Emitted after worktree files or the index change. Carries freshly computed file diffs
    /// together with hunk assignment and dependency information.
    WorktreeChanges {
        project_id: ProjectHandleOrLegacyProjectId,
        changes: but_hunk_assignment::WorktreeChanges,
        /// Checkout-relative paths whose contents or descendants may have changed.
        /// An empty list means the affected paths are unknown.
        changed_paths: Arc<[PathBuf]>,
    },
    /// Emitted after the files or the index of a linked worktree change. Carries its freshly
    /// computed file diffs, which have neither hunk assignments nor dependencies.
    LinkedWorktreeChanges {
        project_id: ProjectHandleOrLegacyProjectId,
        /// The name of the linked worktree, i.e. its directory name under `$GIT_COMMON_DIR/worktrees/`.
        worktree: String,
        changes: but_hunk_assignment::WorktreeChanges,
        /// Checkout-relative paths whose contents or descendants may have changed.
        /// An empty list means the affected paths are unknown.
        changed_paths: Arc<[PathBuf]>,
    },
}

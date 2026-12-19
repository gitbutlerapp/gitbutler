use std::path::PathBuf;

use anyhow::Result;
use gix::bstr::BStr;

pub use but_db::worktrees::{WorktreeEntry, WorktreeHead};

use crate::Context;

/// Select worktree registrations for monitoring using the reopened repository's storage path.
pub fn active_worktree_git_dirs(repo: &gix::Repository) -> Result<Vec<PathBuf>> {
    let storage = but_project_handle::gitbutler_storage_path(repo)?;
    let mut db = but_db::DbHandle::new_in_directory(storage)?;
    but_db::worktrees::active_worktree_git_dirs(repo, &mut db)
}

impl Context {
    pub fn worktree_head(&self, name: &BStr) -> Result<Option<WorktreeHead>> {
        but_db::worktrees::worktree_head(&*self.repo.get()?, name)
    }

    /// Must not be called while a database handle is borrowed.
    pub fn worktrees_with_state(&self) -> Result<Vec<WorktreeEntry>> {
        let repo = self.repo.get()?;
        let mut db = self.db.get_cache_mut()?;
        but_db::worktrees::worktrees_with_state(&repo, &mut db)
    }

    /// This runs the one-time adoption of [`Self::worktrees_with_state()`] first:
    /// adoption archives every worktree on disk, so letting it run afterwards would
    /// silently revert what was explicitly asked for here.
    ///
    /// This also succeeds for a worktree git doesn't know (any more), but the next
    /// read forgets such a row again.
    ///
    /// Must not be called while a database handle is borrowed.
    pub fn set_worktree_archived(&self, name: &gix::bstr::BStr, archived: bool) -> Result<()> {
        self.worktrees_with_state()?;
        let mut db = self.db.get_cache_mut()?;
        db.worktree_meta_mut().upsert(but_db::WorktreeMeta {
            name: name.to_vec(),
            archived,
        })?;
        Ok(())
    }
}

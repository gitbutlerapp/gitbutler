use anyhow::Result;
use gix::bstr::BStr;

pub use but_db::worktrees::{WorktreeEntry, WorktreeHead};

use crate::Context;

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
        if self
            .db
            .get_cache_mut()?
            .worktree_meta_mut()
            .set_archived(name, archived)?
        {
            but_project_handle::ProjectSignal::Worktrees.write(&self.project_data_dir);
        }
        Ok(())
    }
}

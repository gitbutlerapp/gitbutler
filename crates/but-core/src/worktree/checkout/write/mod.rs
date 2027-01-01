//! Writing a checkout's target tree to the worktree and the index.

mod consumed;
mod plan;
mod protect;
mod transaction;

use anyhow::Context as _;

pub(super) use consumed::carry_into_index;
use plan::Plan;

/// Turn the worktree of `repo`, which matched `trees.baseline` (in Git form) when it was
/// snapshotted, into `trees.target`, writing only the entries that differ.
///
/// Nothing changes if checkout refuses or fails. Files are written through the repository's
/// worktree filters, so clean/smudge drivers like git-crypt or Git LFS see the same conversions
/// as with Git. These drivers are the only filters that can fail, and they run before anything in
/// the worktree is removed. Everything checkout removes is checked against the snapshot after the
/// filters ran, and a failure while writing files into place, or the index after them, is undone
/// before the index is unlocked. A crash in the middle can leave what was moved aside in a
/// `.gitbutler-checkout-*` directory below the Git directory, or in the worktree for objects on
/// another filesystem.
/// `.git/index` is updated for the written and deleted paths only, keeping all other entries as
/// they are. If `conflicts` is set, its unresolved conflicts are recorded as index stages.
/// Paths the worktree already has as `trees.new_head` has them aren't written, but their index
/// entries follow `trees.new_head` unless the user staged something there.
/// `index` is what the index records before the checkout. It is written after the files, and then
/// `finish` runs.
pub(super) fn write_to_worktree(
    repo: &gix::Repository,
    trees: Trees,
    conflicts: Conflicts<'_>,
    mut index: LockedIndex,
    finish: impl FnOnce() -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    let plan = Plan::new(&index.entries, &trees, conflicts);
    plan.refuse_paths_differing_only_in_case(
        &index.entries,
        repo.filesystem_options()?.ignore_case,
    )?;
    let staged = transaction::stage(repo, &trees.target, &plan)?;
    let clearances = protect::worktree(repo, &trees.baseline, &plan)?;
    transaction::commit(repo, staged, &clearances, |placed| {
        plan.edit(&mut index.entries, &placed);
        index.write(finish)
    })
}

/// `.git/index`, locked until this is dropped, and the entries the checkout works with.
pub(super) struct LockedIndex {
    lock: gix::lock::File,
    /// What `.git/index` records, or what it will record once written.
    pub entries: gix::index::File,
}

impl LockedIndex {
    /// Lock `.git/index` and read it. Like Git, checkout then refuses before touching anything
    /// while another process holds the lock, and nothing else changes the index meanwhile.
    pub fn acquire(repo: &gix::Repository) -> anyhow::Result<Self> {
        let lock = gix::lock::File::acquire(
            repo.index_path(),
            gix::lock::acquire::Fail::Immediately,
            None,
            repo.refs.shared_repository_permissions,
            Some(&gix::lock::acquire::resolve_symlink),
        )
        .context("Repository index is locked by another process")?;
        Ok(LockedIndex {
            lock,
            entries: repo.index_or_empty()?.into_owned_or_cloned(),
        })
    }

    /// Replace `.git/index` with `entries`, then run `finish`. If that fails, `.git/index` is put
    /// back. It stays locked either way, so the caller can undo what it did before another process
    /// gets it.
    pub fn write(&mut self, finish: impl FnOnce() -> anyhow::Result<()>) -> anyhow::Result<()> {
        self.entries.write_to(&mut self.lock, Default::default())?;
        let path = self.lock.resource_path();
        // Moving the lock file itself into place would release the lock.
        let new = link_next_to(self.lock.lock_path()).context("Could not prepare the new index")?;
        let old = path
            .try_exists()?
            .then(|| link_next_to(&path).context("Could not keep the index to put it back"))
            .transpose()?;
        replace_file(new, &path).context("Could not replace the index")?;
        finish().map_err(|err| {
            let put_back = match old {
                Some(old) => replace_file(old, &path),
                None => std::fs::remove_file(&path),
            };
            match put_back {
                Ok(()) => err,
                Err(failed) => err.context(format!("Could not put the index back: {failed}")),
            }
        })
    }
}

/// Give the file at `path` another name in the same directory, or copy it if links aren't supported.
fn link_next_to(path: &std::path::Path) -> std::io::Result<tempfile::TempPath> {
    let directory = path.parent().unwrap_or(path);
    let linked = tempfile::Builder::new().make_in(directory, |name| {
        std::fs::hard_link(path, name).or_else(|_| std::fs::copy(path, name).map(drop))
    })?;
    Ok(linked.into_temp_path())
}

/// Move `from` to `to`. Windows refuses that while another program has `to` open, so try for a
/// moment, like `gix` does when it commits a lock file.
fn replace_file(mut from: tempfile::TempPath, to: &std::path::Path) -> std::io::Result<()> {
    let mut retries = if cfg!(windows) { 9 } else { 0 };
    while let Err(err) = from.persist(to) {
        if retries == 0 {
            return Err(err.error);
        }
        retries -= 1;
        from = err.path;
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    Ok(())
}

/// The final index of the merge that produced the target; only its unmerged stages are applied.
pub(super) type Conflicts<'a> = Option<&'a gix::index::State>;

/// The trees a checkout moves between, as index states.
pub(super) struct Trees {
    /// The tree the checkout leaves.
    pub head: gix::index::State,
    /// The tree the checkout moves to.
    pub new_head: gix::index::State,
    /// The worktree in Git form, as snapshotted before the checkout.
    pub baseline: gix::index::State,
    /// `new_head` with the worktree's changes merged in: what the worktree becomes.
    pub target: gix::index::State,
}

impl Trees {
    pub fn new(
        repo: &gix::Repository,
        head: gix::ObjectId,
        new_head: gix::ObjectId,
        [baseline, target]: [gix::ObjectId; 2],
    ) -> anyhow::Result<Self> {
        repo.workdir().context("checkout needs a worktree")?;
        Ok(Trees {
            head: repo.index_from_tree(&head)?.into(),
            new_head: repo.index_from_tree(&new_head)?.into(),
            baseline: repo.index_from_tree(&baseline)?.into(),
            target: repo.index_from_tree(&target)?.into(),
        })
    }
}

/// Every stat field that changes when a file does, which includes the ctime when its mode or
/// owner changes.
const ALL_FIELDS: gix::index::entry::stat::Options = gix::index::entry::stat::Options {
    trust_ctime: true,
    check_stat: true,
    use_nsec: true,
    use_stdev: false,
};

/// Whether `path` is a directory, not a symlink to one, that is known to have nothing in it. One
/// that can't be listed isn't.
fn is_empty_dir(path: &std::path::Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|md| md.is_dir())
        && std::fs::read_dir(path).is_ok_and(|mut entries| entries.next().is_none())
}

#[cfg(all(test, unix))]
mod tests {
    use gix::object::tree::EntryKind;

    use super::Trees;

    #[test]
    fn deletions_do_not_follow_a_symlinked_parent_directory() -> anyhow::Result<()> {
        let tmp = but_testsupport::gix_testtools::tempfile::TempDir::new()?;
        let outside = tmp.path().join("outside");
        std::fs::create_dir(&outside)?;
        std::fs::write(outside.join("f"), "outside")?;
        let repo = gix::init(tmp.path().join("repo"))?;

        let blob = repo.write_blob("tracked")?.detach();
        let mut editor = repo.empty_tree().edit()?;
        editor.upsert("dir/f", EntryKind::Blob, blob)?;
        let baseline = editor.write()?.detach();
        let target = repo.empty_tree().id;
        // The worktree had `dir/f` when it was snapshotted, then `dir` was replaced by a symlink.
        std::os::unix::fs::symlink("../outside", repo.workdir().unwrap().join("dir"))?;

        let trees = Trees::new(&repo, baseline, target, [baseline, target])?;
        super::write_to_worktree(
            &repo,
            trees,
            None,
            super::LockedIndex::acquire(&repo)?,
            || Ok(()),
        )?;

        assert!(
            outside.join("f").is_file(),
            "like Git, a file behind a symlinked directory isn't in the worktree, so it isn't deleted"
        );
        Ok(())
    }
}

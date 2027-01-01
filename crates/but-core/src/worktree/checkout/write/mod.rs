//! Writing a checkout's target tree to the worktree and the index.

mod consumed;
mod plan;
mod protect;
mod transaction;

use std::collections::BTreeSet;

use anyhow::Context as _;
use bstr::BString;

pub(super) use consumed::{carry_into_index, reset_index};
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
/// `index` is what the index records before the checkout, or `trees.new_head` if `leave_unstaged`,
/// which keeps it that way. It is written after the files, and then `finish` runs.
pub(super) fn write_to_worktree(
    repo: &gix::Repository,
    trees: Trees,
    conflicts: Conflicts<'_>,
    mut index: LockedIndex,
    leave_unstaged: bool,
    finish: impl FnOnce() -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    let plan = Plan::new(&index.entries, &trees, conflicts, leave_unstaged);
    plan.refuse_paths_differing_only_in_case(
        &index.entries,
        repo.filesystem_options()?.ignore_case,
    )?;
    let staged = transaction::stage(repo, &trees.target, &plan)?;
    let clearances = protect::worktree(repo, &trees.baseline, trees.discards, &plan)?;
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

    /// Write `entries` to a temporary file in the Git directory, for reads that need them before
    /// [`Self::write()`].
    pub fn write_copy(&self, repo: &gix::Repository) -> anyhow::Result<tempfile::NamedTempFile> {
        let mut file = tempfile::NamedTempFile::new_in(repo.git_dir())?;
        self.entries.write_to(&mut file, Default::default())?;
        Ok(file)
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
    /// The worktree in Git form, as snapshotted before the checkout. A null id stands for content
    /// that wasn't read, as it's discarded.
    pub baseline: gix::index::State,
    /// Whether whatever the worktree holds is given up, so nothing in it has to be as in `baseline`.
    pub discards: bool,
    /// `new_head` with the worktree's changes merged in: what the worktree becomes.
    pub target: gix::index::State,
}

impl Trees {
    pub fn new(
        repo: &gix::Repository,
        head: gix::ObjectId,
        new_head: gix::ObjectId,
        (baseline, discards): (gix::index::State, bool),
        target: gix::ObjectId,
    ) -> anyhow::Result<Self> {
        repo.workdir().context("checkout needs a worktree")?;
        Ok(Trees {
            head: repo.index_from_tree(&head)?.into(),
            new_head: repo.index_from_tree(&new_head)?.into(),
            baseline,
            discards,
            target: repo.index_from_tree(&target)?.into(),
        })
    }
}

/// The untracked files of a worktree that Git could track.
#[derive(Default)]
struct Untracked(Vec<BString>);

impl gix::dir::walk::Delegate for Untracked {
    fn should_interrupt(&self) -> bool {
        gix::interrupt::is_triggered()
    }

    /// Skip what fails, like because its `.gitignore` can't be read. It may be ignored, so it stays.
    fn visit_error(
        &mut self,
        path: &std::path::Path,
        _operation: gix::dir::walk::Operation<'_>,
        err: gix::Error,
    ) -> Result<(), gix::Error> {
        tracing::warn!(?path, ?err, "leaving an untracked file alone");
        Ok(())
    }

    fn emit(
        &mut self,
        entry: gix::dir::EntryRef<'_>,
        _collapsed: Option<gix::dir::entry::Status>,
    ) -> gix::dir::walk::Action {
        use gix::dir::entry::{Kind, Status};
        if entry.status == Status::Untracked && entry.disk_kind != Some(Kind::Untrackable) {
            self.0.push(entry.rela_path.into_owned());
        }
        std::ops::ControlFlow::Continue(())
    }

    fn can_recurse(&mut self, _entry: gix::dir::EntryRef<'_>, default: bool) -> bool {
        default
    }
}

/// What the worktree of `repo` holds, except that files have a null id unless their stat shows that
/// they are like in the index.
///
/// Nothing is read, neither files, as their filter can fail or hang, nor `.gitmodules`, which can have
/// conflict markers. That's why this doesn't use `gix`'s status.
pub(super) fn unread_worktree(repo: &gix::Repository) -> anyhow::Result<gix::index::State> {
    use gix::index::entry::{Flags, Mode, Stage};

    let workdir = repo.workdir().context("checkout needs a worktree")?;
    let index = repo.index_or_empty()?;
    let fs = repo.filesystem_options()?;
    let stat_options = repo
        .checkout_options(gix::worktree::stack::state::attributes::Source::IdMapping)?
        .stat_options;
    let (mut unread, mut gone) = (BTreeSet::new(), BTreeSet::new());
    for entry in index.entries() {
        let rela_path = entry.path(&index);
        let path = workdir.join(gix::path::from_bstr(rela_path)?);
        let unchanged = match transaction::metadata_in_worktree(workdir, &path) {
            Ok(Some(md)) => {
                !protect::type_or_mode_changed(entry, &md, &fs)
                    && (entry.mode == Mode::COMMIT
                        || !entry.stat.is_racy(index.timestamp(), stat_options)
                            && gix::index::entry::Stat::from_fs(&md)
                                .is_ok_and(|stat| entry.stat.matches(&stat, stat_options)))
            }
            Ok(None) if entry.flags.contains(Flags::SKIP_WORKTREE) => true,
            Ok(None) => {
                gone.insert(rela_path.to_owned());
                continue;
            }
            Err(_) => false,
        };
        if !unchanged || entry.stage() != Stage::Unconflicted {
            unread.insert(rela_path.to_owned());
        }
    }

    let untracked = repo
        .dirwalk_options()?
        .emit_ignored(None)
        .emit_tracked(false)
        .emit_untracked(gix::dir::walk::EmissionMode::Matching);
    let mut walked = Untracked::default();
    repo.dirwalk(&index, None::<&bstr::BStr>, untracked, &mut walked)?;
    unread
        .extend((walked.0.into_iter()).filter(|path| index.entry_by_path(path.as_ref()).is_none()));

    let mut worktree: gix::index::State = (**index).clone().into();
    worktree
        .remove_entries(|_, rela_path, _| unread.contains(rela_path) || gone.contains(rela_path));
    for rela_path in &unread {
        worktree.dangerously_push_entry(
            Default::default(),
            repo.object_hash().null(),
            Flags::empty(),
            Mode::FILE,
            rela_path.as_ref(),
        );
    }
    worktree.sort_entries();
    Ok(worktree)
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

        let worktree = repo.index_from_tree(&baseline)?.into();
        let trees = Trees::new(&repo, baseline, target, (worktree, false), target)?;
        super::write_to_worktree(
            &repo,
            trees,
            None,
            super::LockedIndex::acquire(&repo)?,
            false,
            || Ok(()),
        )?;

        assert!(
            outside.join("f").is_file(),
            "like Git, a file behind a symlinked directory isn't in the worktree, so it isn't deleted"
        );
        Ok(())
    }
}

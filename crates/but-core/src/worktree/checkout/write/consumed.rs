//! Moving the index forward by the changes a commit consumed from the worktree, see
//! [`carry_into_index()`].

use anyhow::Context as _;
use bstr::{BStr, BString, ByteSlice as _};
use gix::{index::entry::Mode, objs::Write as _};

use super::plan::Content;
use crate::{
    RepositoryExt as _,
    index::{Edit, Stat},
};

/// Move `index` forward by the changes from `head_tree` to `override_tree`, which a commit or an
/// amend consumed from the worktree, and return `true` if it changed.
///
/// A path with `head_tree`'s entry takes `override_tree`'s, and one with `override_tree`'s keeps
/// it. Other staged content is merged with the change if both are files and the merge is clean,
/// and otherwise replaced by `override_tree`'s entry. Entries at other paths keep their stats.
pub(in crate::worktree::checkout) fn carry_into_index(
    repo: &gix::Repository,
    index: &mut gix::index::State,
    [head_tree, override_tree]: [gix::ObjectId; 2],
) -> anyhow::Result<bool> {
    let mut edit = Edit::new(index);
    let mut merger = BlobMerger::new(repo);
    for (path, sides) in changes(repo, [head_tree, override_tree])? {
        let path = path.as_ref();
        match carried(&mut merger, path, staged(edit.state(), path), sides)? {
            Carry::Keep => {}
            Carry::Set(Some(Content { id, mode })) => edit.upsert(path, id, mode, Stat::Unknown),
            Carry::Set(None) => edit.remove(path),
        }
    }
    let changed = edit.finish();
    if changed {
        forget_racily_clean_stats(repo, index)?;
    }
    Ok(changed)
}

/// The index of `tree`, with the stat and flags of the entries that `index` holds already, like
/// after `git reset`. Whatever else `index` has staged is dropped.
pub(in crate::worktree::checkout) fn reset_index(
    repo: &gix::Repository,
    index: &gix::index::File,
    tree: gix::ObjectId,
) -> anyhow::Result<gix::index::File> {
    let mut reset = repo.index_from_tree(&tree)?;
    reset.copy_metadata_from(index)?;
    Ok(reset)
}

/// Clear the stat of every entry that is racy against the timestamp `index` was read with and
/// whose file can't be shown to hold the entry's content, like Git does before writing an index. Rewriting the index
/// moves its timestamp past such a stat, which then vouches for an edit made within the same
/// tick.
fn forget_racily_clean_stats(
    repo: &gix::Repository,
    index: &mut gix::index::State,
) -> anyhow::Result<()> {
    use gix::index::entry::{Stage, Stat};
    let (timestamp, options) = (index.timestamp(), repo.stat_options()?);
    let racy: Vec<usize> = index
        .entries()
        .iter()
        .enumerate()
        .filter(|(_, entry)| {
            entry.stage() == Stage::Unconflicted
                && entry.mode != Mode::COMMIT
                && entry.stat != Stat::default()
                && entry.stat.is_racy(timestamp, options)
        })
        .map(|(idx, _)| idx)
        .collect();
    if racy.is_empty() {
        return Ok(());
    }
    let workdir = repo
        .workdir()
        .context("moving the index forward needs a worktree")?;
    let (mut pipeline, _) = repo.filter_pipeline(None)?;
    let mut path_check = gix::status::plumbing::SymlinkCheck::new(
        workdir.to_owned(),
        gix::fs::symlink::Junctions::Reject,
    );
    for idx in racy {
        let entry = &index.entries()[idx];
        let rela_path = entry.path(index).to_owned();
        // A path beneath a symlink, or one without metadata, can't vouch for the content.
        let Some((path, md)) = path_check
            .verified_path(rela_path.as_bstr())
            .ok()
            .map(ToOwned::to_owned)
            .and_then(|path| {
                let md = gix::index::fs::Metadata::from_path_no_follow(&path).ok()?;
                Some((path, md))
            })
        else {
            index.entries_mut()[idx].stat = Stat::default();
            continue;
        };
        if !entry.stat.matches(&Stat::from_fs(&md)?, options) {
            continue;
        }
        // Never open what isn't a file or symlink, like a FIFO, and keep a stat only if the
        // content proves it.
        let holds_entry = (md.is_file() || md.is_symlink())
            && crate::worktree::hash_worktree_file_in_git_form(
                &md,
                rela_path.as_bstr(),
                &path,
                &mut pipeline,
                index,
            )
            .is_ok_and(|id| id == entry.id);
        if !holds_entry {
            index.entries_mut()[idx].stat = Stat::default();
        }
    }
    Ok(())
}

/// What the index holds at a path.
enum Staged {
    Entry(Option<Content>),
    /// A placeholder from `git add -N`, which stages no content but must not outlive the change.
    IntentToAdd,
    Conflicted,
}

/// What the index should hold at a path.
enum Carry {
    /// What it holds already.
    Keep,
    Set(Option<Content>),
}

/// The files, symlinks and submodules that differ from `old` to `new`, with what each tree holds.
fn changes(
    repo: &gix::Repository,
    [old, new]: [gix::ObjectId; 2],
) -> anyhow::Result<Vec<(BString, [Option<Content>; 2])>> {
    use gix::diff::tree::recorder::Change;
    let (old, new) = (repo.find_tree(old)?, repo.find_tree(new)?);
    let mut recorder = gix::diff::tree::Recorder::default();
    gix::diff::tree(
        gix::objs::TreeRefIter::from_bytes(&old.data, repo.object_hash()),
        gix::objs::TreeRefIter::from_bytes(&new.data, repo.object_hash()),
        gix::diff::tree::State::default(),
        &repo.objects,
        &mut recorder,
    )
    .context("diffing HEAD's tree against the consumed changes")?;
    let side = |mode: gix::objs::tree::EntryMode, id| {
        (!mode.is_tree()).then(|| Content {
            id,
            mode: mode.into(),
        })
    };
    Ok(recorder
        .records
        .into_iter()
        .map(|change| match change {
            Change::Addition {
                entry_mode,
                oid,
                path,
                ..
            } => (path, [None, side(entry_mode, oid)]),
            Change::Deletion {
                entry_mode,
                oid,
                path,
                ..
            } => (path, [side(entry_mode, oid), None]),
            Change::Modification {
                previous_entry_mode,
                previous_oid,
                entry_mode,
                oid,
                path,
            } => (
                path,
                [
                    side(previous_entry_mode, previous_oid),
                    side(entry_mode, oid),
                ],
            ),
        })
        .filter(|(_, [old, new])| old.is_some() || new.is_some())
        .collect())
}

fn staged(index: &gix::index::State, path: &BStr) -> Staged {
    let entries = index
        .entry_range(path)
        .and_then(|range| index.entries().get(range))
        .unwrap_or_default();
    match entries {
        [] => Staged::Entry(None),
        [entry]
            if entry
                .flags
                .contains(gix::index::entry::Flags::INTENT_TO_ADD) =>
        {
            Staged::IntentToAdd
        }
        [entry] if entry.stage() == gix::index::entry::Stage::Unconflicted => {
            Staged::Entry(Some(Content::of(entry)))
        }
        _ => Staged::Conflicted,
    }
}

/// What the index should hold at `path`, which holds `staged`, given what the head tree and the
/// override tree hold there. An entry that holds it already keeps its stat.
fn carried(
    merger: &mut BlobMerger<'_>,
    path: &BStr,
    staged: Staged,
    [head, overridden]: [Option<Content>; 2],
) -> anyhow::Result<Carry> {
    let Staged::Entry(entry) = staged else {
        return Ok(Carry::Set(overridden));
    };
    let merged = match (head, entry, overridden) {
        (Some(base), Some(ours), Some(theirs)) => merge_files(merger, path, [base, ours, theirs])?,
        _ => None,
    };
    let carried = merged.or(overridden);
    Ok(match carried == entry {
        true => Carry::Keep,
        false => Carry::Set(carried),
    })
}

/// The staged `ours` with the change from `base` to `theirs`, if all are files and they merge
/// cleanly.
fn merge_files(
    merger: &mut BlobMerger<'_>,
    path: &BStr,
    [base, ours, theirs]: [Content; 3],
) -> anyhow::Result<Option<Content>> {
    let is_file = |content: &Content| matches!(content.mode, Mode::FILE | Mode::FILE_EXECUTABLE);
    if ![base, ours, theirs].iter().all(is_file) {
        return Ok(None);
    }
    let Some(mode) = merged([base.mode, ours.mode, theirs.mode]) else {
        return Ok(None);
    };
    let id = match merged([base.id, ours.id, theirs.id]) {
        Some(id) => id,
        None => match merger.merge(path, [base, ours, theirs])? {
            Some(id) => id,
            None => return Ok(None),
        },
    };
    Ok(Some(Content { id, mode }))
}

/// The side that changed from `base`, if only one did or both changed alike.
fn merged<T: PartialEq>([base, ours, theirs]: [T; 3]) -> Option<T> {
    if ours == base {
        Some(theirs)
    } else if theirs == base || theirs == ours {
        Some(ours)
    } else {
        None
    }
}

/// Merges blobs with one merge platform for all paths, as setting one up reads the attributes of
/// the whole index.
struct BlobMerger<'repo> {
    repo: &'repo gix::Repository,
    platform: Option<gix::merge::blob::Platform>,
}

impl<'repo> BlobMerger<'repo> {
    fn new(repo: &'repo gix::Repository) -> Self {
        BlobMerger {
            repo,
            platform: None,
        }
    }

    fn platform(&mut self) -> anyhow::Result<&mut gix::merge::blob::Platform> {
        if self.platform.is_none() {
            let mut platform = self
                .repo
                .merge_resource_cache(Default::default())
                .context("setting up the merge of staged content")?;
            // Merge what's stored, like the patch libgit2 applied, even with `merge.renormalize`.
            platform.filter_mode = gix::merge::blob::pipeline::Mode::ToGit;
            self.platform = Some(platform);
        }
        Ok(self.platform.as_mut().expect("just set"))
    }

    /// The clean merge of the blobs `ours` and `theirs` at `path` from `base`, written to the
    /// object database on disk, as the index needs it there.
    fn merge(&mut self, path: &BStr, sides: [Content; 3]) -> anyhow::Result<Option<gix::ObjectId>> {
        use gix::merge::blob::{Resolution, ResourceKind};
        let repo = self.repo;
        let platform = self.platform()?;
        let kinds = [
            ResourceKind::CommonAncestorOrBase,
            ResourceKind::CurrentOrOurs,
            ResourceKind::OtherOrTheirs,
        ];
        for (Content { id, mode }, kind) in sides.into_iter().zip(kinds) {
            let entry_kind = mode.to_tree_entry_mode().expect("a file").kind();
            platform
                .set_resource(Some(id), entry_kind, path, kind, &repo.objects)
                .with_context(|| format!("loading {path:?} to merge"))?;
        }
        let prepared = platform
            .prepare_merge(&repo.objects, repo.blob_merge_options()?)
            .with_context(|| format!("preparing the merge of {path:?}"))?;
        // Like the patch libgit2 applied, never run an external merge driver.
        let driver = prepared.configured_driver().err().unwrap_or_default();
        let mut buf = Vec::new();
        let mut input = gix::diff::blob::InternedInput::new(&[][..], &[][..]);
        let (pick, resolution) =
            prepared.builtin_merge(driver, &mut buf, &mut input, repo.default_merge_labels());
        if resolution != Resolution::Complete {
            return Ok(None);
        }
        let mut on_disk = repo.objects.clone();
        on_disk.take_object_memory();
        prepared
            .id_by_pick(pick, &buf, |data| {
                on_disk.write_buf(gix::object::Kind::Blob, data)
            })
            .with_context(|| format!("writing the merge of {path:?}"))
    }
}

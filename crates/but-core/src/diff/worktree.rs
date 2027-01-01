use std::{
    borrow::Borrow,
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use anyhow::{Context as _, bail};
use bstr::{BStr, BString, ByteSlice, ByteVec};
use gix::{
    dir::{
        entry,
        walk::{EmissionMode, Operation},
    },
    object::tree::EntryKind,
    status,
    status::{
        index_worktree,
        index_worktree::RewriteSource,
        plumbing::{
            EntryError,
            index_as_worktree::{self, EntryStatus},
        },
        tree_index::TrackRenames,
    },
};
use tracing::instrument;

use crate::{
    ChangeState, IgnoredWorktreeChange, IgnoredWorktreeTreeChangeStatus, ModeFlags, TreeChange,
    TreeStatus, UnifiedPatch, WorktreeChanges,
};

enum Origin {
    /// The change was detected when doing a diff between a tree (`HEAD^{tree}`) and an index (`.git/index`).
    TreeIndex,
    /// The change was detected when doing a diff between an index (`.git/index`) and a worktree (working tree, working copy or current checkout).
    IndexWorktree,
}

/// Return [`WorktreeChanges`] that live in the worktree of `repo` that changed and thus can become part of a commit.
///
/// It's equivalent to a `git status` which is "boiled down" into all the changes that one would have to add into `HEAD^{tree}`
/// to get a commit with a tree equal to the current worktree.
#[instrument(skip(repo), err(Debug))]
pub fn worktree_changes(repo: &gix::Repository) -> anyhow::Result<WorktreeChanges> {
    worktree_changes_inner(repo, RenameTracking::Always)
}

/// Just like [`worktree_changes()`], but don't do any rename tracking for performance.
#[instrument(skip(repo), err(Debug))]
pub fn worktree_changes_no_renames(repo: &gix::Repository) -> anyhow::Result<WorktreeChanges> {
    worktree_changes_inner(repo, RenameTracking::Disabled)
}

enum RenameTracking {
    Always,
    Disabled,
}

fn worktree_changes_inner(
    repo: &gix::Repository,
    renames: RenameTracking,
) -> anyhow::Result<WorktreeChanges> {
    let (tree_index_rewrites, worktree_rewrites) = rename_tracking(renames);
    let status_changes = repo
        .status(gix::progress::Discard)?
        .tree_index_track_renames(tree_index_rewrites)
        .index_worktree_rewrites(worktree_rewrites)
        // Learn about submodule changes, but only do the cheap checks, showing only what we could commit.
        .index_worktree_submodules(submodule_status(repo)?)
        .index_worktree_options_mut(|opts| {
            if let Some(opts) = opts.dirwalk_options.as_mut() {
                opts.set_emit_ignored(None)
                    .set_emit_pruned(false)
                    .set_emit_tracked(false)
                    // Don't collapse directories of untracked files, we need each match
                    // (relevant if we had a pathspec), so that we can do rename tracking
                    // on a per-file basis.
                    .set_emit_untracked(EmissionMode::Matching)
                    .set_emit_collapsed(false);
            }
        })
        .into_iter(None)?;
    changes_from_status(repo, status_changes)
}

/// Convert the items in a status snapshot into the changes that can become part of a commit.
///
/// The items must describe `repo` with the settings from [`status_monitor_options()`].
/// Staged and worktree changes are merged exactly as in [`worktree_changes()`], including
/// conflicts and changes that cancel out. Merging can read and hash current worktree files.
#[instrument(skip(repo, status_changes), err(Debug))]
pub fn worktree_changes_from_status<'a>(
    repo: &gix::Repository,
    status_changes: impl IntoIterator<Item = &'a status::Item>,
) -> anyhow::Result<WorktreeChanges> {
    changes_from_status(repo, status_changes.into_iter().map(Ok))
}

/// Status snapshot options matching [`worktree_changes()`], including rename and submodule policy.
/// Set application-specific repository monitoring options before constructing the monitor.
pub fn status_monitor_options(repo: &gix::Repository) -> anyhow::Result<status::monitor::Options> {
    let (tree_index_track_renames, worktree_rewrites) = rename_tracking(RenameTracking::Always);
    let key = &gix::config::tree::Status::SHOW_UNTRACKED_FILES;
    let configured =
        (repo.config_snapshot().string(key)).map(|value| key.try_into_show_untracked_files(value));
    Ok(status::monitor::Options {
        // As `worktree_changes()`, which lists every file unless Git is told to show none.
        untracked_files: match configured {
            Some(Ok(status::UntrackedFiles::None)) => status::UntrackedFiles::None,
            _ => status::UntrackedFiles::Files,
        },
        submodules: submodule_status(repo)?,
        tree_index_track_renames,
        worktree_rewrites,
        ..Default::default()
    })
}

fn rename_tracking(renames: RenameTracking) -> (TrackRenames, Option<gix::diff::Rewrites>) {
    match renames {
        RenameTracking::Always => {
            let rewrites = gix::diff::Rewrites::default(); /* standard Git rewrite handling for everything */
            debug_assert!(
                rewrites.copies.is_none(),
                "TODO: copy tracking needs specific support wherever 'previous_path()' is called."
            );
            (TrackRenames::Given(rewrites), Some(rewrites))
        }
        RenameTracking::Disabled => (TrackRenames::Disabled, None),
    }
}

fn submodule_status(repo: &gix::Repository) -> anyhow::Result<status::Submodule> {
    let has_submodule_ignore_configuration = repo.modules()?.is_some_and(|modules| {
        modules
            .names()
            .any(|name| modules.ignore(name).ok().flatten().is_some())
    });
    Ok(if has_submodule_ignore_configuration {
        status::Submodule::AsConfigured { check_dirty: true }
    } else {
        status::Submodule::Given {
            ignore: gix::submodule::config::Ignore::Dirty,
            check_dirty: true,
        }
    })
}

fn changes_from_status(
    repo: &gix::Repository,
    status_changes: impl IntoIterator<Item = gix::Result<impl Borrow<status::Item>>>,
) -> anyhow::Result<WorktreeChanges> {
    let work_dir = repo.workdir().context("need non-bare repository")?;
    let (mut filter, index) = repo.filter_pipeline(None)?;
    let mut path_check = gix::status::plumbing::SymlinkCheck::new(
        work_dir.to_owned(),
        gix::fs::symlink::Junctions::Reject,
    );
    let mut tree_index_changes = Vec::new();
    let mut index_worktree_changes = Vec::new();
    let mut ignored_changes = Vec::new();
    let mut index_conflicts = Vec::new();
    let mut index_changes = Vec::new();
    for change in status_changes {
        let change = match change {
            Ok(change) => change,
            Err(err) => {
                index_worktree_changes.extend(change_of_unchecked_file(
                    err,
                    repo,
                    &mut filter,
                    &index,
                    &mut path_check,
                    &mut ignored_changes,
                )?);
                continue;
            }
        };
        let change = match change.borrow() {
            status::Item::TreeIndex(
                change @ gix::diff::index::Change::Deletion {
                    location,
                    id,
                    entry_mode,
                    ..
                },
            ) => {
                index_changes.push(change.clone());
                (
                    Origin::TreeIndex,
                    TreeChange {
                        status: TreeStatus::Deletion {
                            previous_state: ChangeState {
                                id: id.clone().into_owned(),
                                kind: into_tree_entry_kind(*entry_mode)?,
                            },
                        },
                        path: location.clone().into_owned(),
                    },
                )
            }
            status::Item::TreeIndex(
                change @ gix::diff::index::Change::Addition {
                    location,
                    entry_mode,
                    id,
                    ..
                },
            ) => {
                index_changes.push(change.clone());
                (
                    Origin::TreeIndex,
                    TreeChange {
                        path: location.clone().into_owned(),
                        status: TreeStatus::Addition {
                            is_untracked: false,
                            state: ChangeState {
                                id: id.clone().into_owned(),
                                kind: into_tree_entry_kind(*entry_mode)?,
                            },
                        },
                    },
                )
            }
            status::Item::TreeIndex(
                change @ gix::diff::index::Change::Modification {
                    location,
                    previous_entry_mode,
                    entry_mode,
                    previous_id,
                    id,
                    ..
                },
            ) => {
                let previous_state = ChangeState {
                    id: previous_id.clone().into_owned(),
                    kind: into_tree_entry_kind(*previous_entry_mode)?,
                };
                let state = ChangeState {
                    id: id.clone().into_owned(),
                    kind: into_tree_entry_kind(*entry_mode)?,
                };
                index_changes.push(change.clone());
                (
                    Origin::TreeIndex,
                    TreeChange {
                        path: location.clone().into_owned(),
                        status: TreeStatus::Modification {
                            previous_state,
                            state,
                            flags: ModeFlags::calculate(&previous_state, &state),
                        },
                    },
                )
            }
            status::Item::IndexWorktree(index_worktree::Item::Modification {
                rela_path,
                entry,
                status: EntryStatus::Change(index_as_worktree::Change::Removed),
                ..
            }) => (
                Origin::IndexWorktree,
                TreeChange {
                    path: rela_path.clone(),
                    status: TreeStatus::Deletion {
                        previous_state: ChangeState {
                            id: entry.id,
                            kind: into_tree_entry_kind(entry.mode)?,
                        },
                    },
                },
            ),
            status::Item::IndexWorktree(index_worktree::Item::Modification {
                rela_path,
                entry,
                status: EntryStatus::Change(index_as_worktree::Change::Type { worktree_mode }),
                ..
            }) => {
                let previous_state = ChangeState {
                    id: entry.id,
                    kind: into_tree_entry_kind(entry.mode)?,
                };
                let state = ChangeState {
                    // actual state unclear, type changed to something potentially unhashable
                    id: repo.object_hash().null(),
                    kind: into_tree_entry_kind(*worktree_mode)?,
                };
                (
                    Origin::IndexWorktree,
                    TreeChange {
                        path: rela_path.clone(),
                        status: TreeStatus::Modification {
                            previous_state,
                            state,
                            flags: ModeFlags::calculate(&previous_state, &state),
                        },
                    },
                )
            }
            status::Item::IndexWorktree(index_worktree::Item::Modification {
                rela_path,
                entry,
                status:
                    EntryStatus::Change(index_as_worktree::Change::Modification {
                        executable_bit_changed,
                        ..
                    }),
                ..
            }) => {
                let kind = into_tree_entry_kind(entry.mode)?;
                let previous_state = ChangeState { id: entry.id, kind };
                let state = ChangeState {
                    id: repo.object_hash().null(),
                    kind: if *executable_bit_changed {
                        if kind == EntryKind::BlobExecutable {
                            EntryKind::Blob
                        } else {
                            EntryKind::BlobExecutable
                        }
                    } else {
                        kind
                    },
                };
                (
                    Origin::IndexWorktree,
                    TreeChange {
                        path: rela_path.clone(),
                        status: TreeStatus::Modification {
                            previous_state,
                            state,
                            flags: ModeFlags::calculate(&previous_state, &state),
                        },
                    },
                )
            }
            status::Item::IndexWorktree(index_worktree::Item::Modification {
                rela_path,
                entry,
                status: EntryStatus::IntentToAdd,
                ..
            }) => (
                Origin::IndexWorktree,
                TreeChange {
                    path: rela_path.clone(),
                    // Because `IntentToAdd` stores an empty blob in the index, it's exactly the same diff-result
                    // as if the whole file was added to the index.
                    status: TreeStatus::Addition {
                        state: ChangeState {
                            id: repo.object_hash().null(), /* hash unclear for working tree file */
                            kind: into_tree_entry_kind(entry.mode)?,
                        },
                        is_untracked: false,
                    },
                },
            ),
            status::Item::IndexWorktree(index_worktree::Item::DirectoryContents {
                entry:
                    gix::dir::Entry {
                        rela_path,
                        disk_kind,
                        index_kind,
                        status: gix::dir::entry::Status::Untracked,
                        ..
                    },
                ..
            }) => {
                let kind = disk_kind_to_entry_kind(
                    *disk_kind,
                    *index_kind,
                    work_dir.join(gix::path::from_bstr(rela_path.as_bstr())?),
                )?;
                (
                    Origin::IndexWorktree,
                    TreeChange {
                        path: rela_path.clone(),
                        status: TreeStatus::Addition {
                            state: match kind {
                                None => continue,
                                Some(kind) => ChangeState {
                                    id: repo.object_hash().null(),
                                    kind,
                                },
                            },
                            is_untracked: true,
                        },
                    },
                )
            }
            status::Item::IndexWorktree(index_worktree::Item::Modification {
                rela_path,
                entry,
                status:
                    EntryStatus::Change(index_as_worktree::Change::SubmoduleModification(
                        submodule_change,
                    )),
                ..
            }) => {
                let Some(checked_out_head_id) = submodule_change.checked_out_head_id else {
                    continue;
                };
                // We can arrive here if the user configures to `ignore = none`, and there are
                // only worktree changes.
                // As we can't do anything with that unless submodules become first-class citizens,
                // we ignore this case for now.
                if entry.id == checked_out_head_id {
                    continue;
                }
                let previous_state = ChangeState {
                    id: entry.id,
                    kind: into_tree_entry_kind(entry.mode)?,
                };
                let state = ChangeState {
                    id: checked_out_head_id,
                    kind: into_tree_entry_kind(entry.mode)?,
                };
                (
                    Origin::IndexWorktree,
                    TreeChange {
                        path: rela_path.clone(),
                        status: TreeStatus::Modification {
                            previous_state,
                            state,
                            flags: ModeFlags::calculate(&previous_state, &state),
                        },
                    },
                )
            }
            status::Item::IndexWorktree(index_worktree::Item::Rewrite {
                source,
                dirwalk_entry,
                // `dirwalk_entry_id` is usually null, but might be set if used for comparisons.
                // However, this wouldn't mean the object exists.
                ..
            }) => {
                let previous_path: BString = source.rela_path().into();
                let previous_state = match source {
                    RewriteSource::RewriteFromIndex { source_entry, .. } => ChangeState {
                        id: source_entry.id,
                        kind: into_tree_entry_kind(source_entry.mode)?,
                    },
                    RewriteSource::CopyFromDirectoryEntry {
                        source_dirwalk_entry,
                        source_dirwalk_entry_id,
                        ..
                    } => ChangeState {
                        id: source_dirwalk_entry_id.unwrap_or_else(|| repo.object_hash().null()),
                        kind: match disk_kind_to_entry_kind(
                            source_dirwalk_entry.disk_kind,
                            source_dirwalk_entry.index_kind,
                            work_dir.join(gix::path::from_bstr(previous_path.as_bstr())?),
                        )? {
                            None => continue,
                            Some(kind) => kind,
                        },
                    },
                };
                let state = ChangeState {
                    // Use the worktree version
                    id: repo.object_hash().null(),
                    kind: match disk_kind_to_entry_kind(
                        dirwalk_entry.disk_kind,
                        dirwalk_entry.index_kind,
                        work_dir.join(gix::path::from_bstr(dirwalk_entry.rela_path.as_bstr())?),
                    )? {
                        None => continue,
                        Some(kind) => kind,
                    },
                };
                (
                    Origin::IndexWorktree,
                    TreeChange {
                        path: dirwalk_entry.rela_path.clone(),
                        status: TreeStatus::Rename {
                            previous_path,
                            previous_state,
                            state,
                            flags: ModeFlags::calculate(&previous_state, &state),
                        },
                    },
                )
            }
            status::Item::TreeIndex(gix::diff::index::Change::Rewrite {
                source_location,
                location,
                source_entry_mode,
                source_id,
                entry_mode,
                id,
                ..
            }) => {
                let previous_state = ChangeState {
                    id: source_id.clone().into_owned(),
                    kind: into_tree_entry_kind(*source_entry_mode)?,
                };
                let state = ChangeState {
                    id: id.clone().into_owned(),
                    kind: into_tree_entry_kind(*entry_mode)?,
                };
                (
                    Origin::TreeIndex,
                    TreeChange {
                        path: location.clone().into_owned(),
                        status: TreeStatus::Rename {
                            previous_path: source_location.clone().into_owned(),
                            previous_state,
                            state,
                            flags: ModeFlags::calculate(&previous_state, &state),
                        },
                    },
                )
            }
            status::Item::IndexWorktree(index_worktree::Item::Modification {
                rela_path,
                status: EntryStatus::Conflict { entries, .. },
                ..
            }) => {
                index_conflicts.push((rela_path.clone(), entries.clone()));
                ignored_changes.push(IgnoredWorktreeChange {
                    path: rela_path.clone(),
                    status: IgnoredWorktreeTreeChangeStatus::Conflict,
                });
                continue;
            }

            status::Item::IndexWorktree(
                index_worktree::Item::Modification {
                    status: EntryStatus::NeedsUpdate(_),
                    ..
                }
                | index_worktree::Item::DirectoryContents {
                    entry:
                        gix::dir::Entry {
                            status:
                                gix::dir::entry::Status::Tracked
                                | gix::dir::entry::Status::Pruned
                                | gix::dir::entry::Status::Ignored(_),
                            ..
                        },
                    ..
                },
            ) => {
                unreachable!(
                    "we never return these as the status iteration is configured accordingly"
                )
            }
        };
        let (origin, change) = change;
        match origin {
            Origin::TreeIndex => tree_index_changes.push(change),
            Origin::IndexWorktree => index_worktree_changes.push(change),
        }
    }

    // gix emits index/worktree status in thread-pool completion order; sort to make claims
    // deterministic. Deletions go first as merging them can put a freed path back on the
    // claim map, and additions last so they can claim any path freed before them — which
    // also keeps a recreated rename source from claiming a rename away from the change
    // that continues its destination.
    index_worktree_changes.sort_unstable_by(|a, b| {
        let rank = |change: &TreeChange| match change.status {
            TreeStatus::Deletion { .. } => 0,
            TreeStatus::Modification { .. } | TreeStatus::Rename { .. } => 1,
            TreeStatus::Addition { .. } => 2,
        };
        rank(a).cmp(&rank(b)).then_with(|| a.path.cmp(&b.path))
    });
    let mut rename_dest_by_source: Vec<(BString, BString)> = tree_index_changes
        .iter()
        .filter_map(|change| {
            change
                .previous_path()
                .map(|source| (source.to_owned(), change.path.clone()))
        })
        .collect();
    rename_dest_by_source.sort_unstable();
    let mut tree_index_by_path: BTreeMap<BString, TreeChange> = tree_index_changes
        .into_iter()
        .map(|change| (change.path.clone(), change))
        .collect();

    let mut changes =
        Vec::<TreeChange>::with_capacity(tree_index_by_path.len() + index_worktree_changes.len());
    for index_wt_change in index_worktree_changes {
        // Claim the tree/index change this one continues: the entry at its index-side path,
        // or for an untracked file, the rename that left its path behind. A claim removes
        // the entry, so every tree/index change merges at most once.
        let index_side_path = index_wt_change
            .previous_path()
            .unwrap_or(index_wt_change.path.as_bstr());
        let claimed = match tree_index_by_path.remove(index_side_path) {
            Some(tree_index_change) => Some(tree_index_change),
            None if matches!(
                index_wt_change.status,
                TreeStatus::Addition {
                    is_untracked: true,
                    ..
                }
            ) =>
            {
                rename_dest_by_source
                    .binary_search_by(|(source, _)| {
                        source.as_bstr().cmp(index_wt_change.path.as_bstr())
                    })
                    .ok()
                    .and_then(|pos| tree_index_by_path.remove(&rename_dest_by_source[pos].1))
            }
            None => None,
        };
        let was_claimed = claimed.is_some();
        let mut merged = match claimed {
            Some(tree_index_change) => merge_pair(
                tree_index_change,
                index_wt_change,
                &mut changes,
                &mut ignored_changes,
                &mut filter,
                &index,
                &mut path_check,
            )?,
            None => Some(index_wt_change),
        };
        // A rename (or the addition it merges into) can land on a path whose own staged
        // deletion is still unclaimed; fold that deletion in so each path keeps a single change.
        while let Some(change) = merged.take() {
            match &change.status {
                // A merge that nets out to a deletion freed its path from index and
                // worktree alike, so a file observed later — an untracked recreation —
                // may claim and continue it.
                TreeStatus::Deletion { .. } if was_claimed => {
                    tree_index_by_path.insert(change.path.clone(), change);
                }
                TreeStatus::Rename { .. } | TreeStatus::Addition { .. }
                    if tree_index_by_path
                        .get(change.path.as_bstr())
                        .is_some_and(|ti| matches!(ti.status, TreeStatus::Deletion { .. })) =>
                {
                    let deletion = tree_index_by_path
                        .remove(change.path.as_bstr())
                        .expect("presence just checked");
                    merged = merge_pair(
                        deletion,
                        change,
                        &mut changes,
                        &mut ignored_changes,
                        &mut filter,
                        &index,
                        &mut path_check,
                    )?;
                }
                _ => changes.push(change),
            }
        }
    }
    changes.extend(tree_index_by_path.into_values());
    changes.sort_by(|a, b| a.path.cmp(&b.path));
    ignored_changes.sort_unstable_by(|a, b| (&a.path, a.status).cmp(&(&b.path, b.status)));
    ignored_changes.dedup();

    Ok(WorktreeChanges {
        changes,
        ignored_changes,
        index_changes,
        index_conflicts,
    })
}

/// Whether `path` is in a directory without permission to search it, like the data of a container.
///
/// While it's locked, nothing there can be compared, committed or deleted.
pub fn is_inaccessible(path: &Path) -> bool {
    path.symlink_metadata()
        .is_err_and(|err| err.kind() == std::io::ErrorKind::PermissionDenied)
}

/// Return the change of the file that `gix` failed to check with `err`, or `None` if it has none.
///
/// This happens if the file can't be read, or if its filter can't run. Git and our `filter` take the
/// file as it is in the latter case, unless the filter is required.
///
/// What can't be accessed is recorded in `ignored_changes`.
fn change_of_unchecked_file(
    err: gix::Error,
    repo: &gix::Repository,
    filter: &mut gix::filter::Pipeline<'_>,
    index: &gix::index::State,
    path_check: &mut gix::status::plumbing::SymlinkCheck,
    ignored_changes: &mut Vec<IgnoredWorktreeChange>,
) -> anyhow::Result<Option<TreeChange>> {
    let Some(EntryError {
        path,
        relative_path: Some(rela_path),
        entry_index,
        operation,
    }) = err.error().downcast_ref()
    else {
        return Err(err.into());
    };
    let unreadable_dir = Operation::ReadDirectory {
        relative_path: rela_path.as_bstr(),
    };
    let unclassified = Operation::ClassifyEntry {
        relative_path: Some(rela_path.as_bstr()),
    };
    if *operation == unreadable_dir.as_str() || is_inaccessible(path) {
        // Git skips it as well, but still lists the names of untracked files if it can.
        tracing::warn!(?err, "skipping what can't be accessed");
        ignored_changes.push(IgnoredWorktreeChange {
            path: rela_path.clone(),
            status: IgnoredWorktreeTreeChangeStatus::Inaccessible,
        });
        return Ok(None);
    } else if *operation == unclassified.as_str() {
        // It's untracked, and unclear if it's ignored.
        return Err(err.into());
    }
    let entry = entry_index.and_then(|_| index.entry_by_path(rela_path.as_bstr()));
    let previous_state = match entry {
        Some(entry) => Some(ChangeState {
            id: entry.id,
            kind: into_tree_entry_kind(entry.mode)?,
        }),
        None => None,
    };
    let status = match (
        gix::index::fs::Metadata::from_path_no_follow(path),
        previous_state,
    ) {
        (Ok(md), previous_state) if md.is_file() || md.is_symlink() => {
            let fs = repo.filesystem_options()?;
            let mode = entry.map_or(gix::index::entry::Mode::FILE, |entry| entry.mode);
            let mode = mode
                .change_to_match_fs(&md, fs.symlink, fs.executable_bit)
                .map_or(mode, |change| change.apply(mode));
            let state = ChangeState {
                id: repo.object_hash().null(),
                kind: into_tree_entry_kind(mode)?,
            };
            match previous_state {
                None => TreeStatus::Addition {
                    state,
                    is_untracked: true,
                },
                Some(previous_state) => {
                    let rela_path = rela_path.as_bstr();
                    if state.kind == previous_state.kind
                        && id_or_hash_from_worktree(
                            Some(state),
                            rela_path,
                            filter,
                            index,
                            path_check,
                        )
                        .is_ok_and(|id| id == previous_state.id)
                    {
                        return Ok(None);
                    }
                    TreeStatus::Modification {
                        previous_state,
                        state,
                        flags: ModeFlags::calculate(&previous_state, &state),
                    }
                }
            }
        }
        (Err(err), Some(previous_state))
            if gix::fs::io_err::is_not_found(err.kind(), err.raw_os_error()) =>
        {
            TreeStatus::Deletion { previous_state }
        }
        (_, Some(_)) => return Err(err.into()),
        // It was deleted or replaced since it was found.
        (_, None) => return Ok(None),
    };
    Ok(Some(TreeChange {
        path: rela_path.clone(),
        status,
    }))
}

/// Merge the pair into a single tree/worktree change, returned for the caller to place, or
/// pushed straight into `changes` when the merge splits the pair into two changes again.
/// What was absorbed is recorded in `ignored_changes`.
fn merge_pair(
    tree_index_change: TreeChange,
    index_wt_change: TreeChange,
    changes: &mut Vec<TreeChange>,
    ignored_changes: &mut Vec<IgnoredWorktreeChange>,
    filter: &mut gix::filter::Pipeline<'_>,
    index: &gix::index::State,
    path_check: &mut gix::status::plumbing::SymlinkCheck,
) -> anyhow::Result<Option<TreeChange>> {
    let change_path = tree_index_change.path.clone();
    let (merged, status) = match merge_changes(
        tree_index_change,
        index_wt_change,
        filter,
        index,
        path_check,
    )? {
        [None, None] => (
            None,
            IgnoredWorktreeTreeChangeStatus::TreeIndexWorktreeChangeIneffective,
        ),
        [Some(mut merged), None] | [None, Some(mut merged)] => {
            recalculate_mode_flags(&mut merged);
            (Some(merged), IgnoredWorktreeTreeChangeStatus::TreeIndex)
        }
        [Some(mut first), Some(mut second)] => {
            recalculate_mode_flags(&mut first);
            recalculate_mode_flags(&mut second);
            ignored_changes.push(IgnoredWorktreeChange {
                path: first.path.clone(),
                status: IgnoredWorktreeTreeChangeStatus::TreeIndex,
            });
            changes.push(first);
            ignored_changes.push(IgnoredWorktreeChange {
                path: second.path.clone(),
                status: IgnoredWorktreeTreeChangeStatus::TreeIndex,
            });
            changes.push(second);
            return Ok(None);
        }
    };
    ignored_changes.push(IgnoredWorktreeChange {
        path: change_path,
        status,
    });
    Ok(merged)
}

/// Merging rewrites one side of a change's state pair while keeping the flags computed for
/// the pair it was collected with; recompute them so they describe the final pair.
fn recalculate_mode_flags(change: &mut TreeChange) {
    match &mut change.status {
        TreeStatus::Modification {
            previous_state,
            state,
            flags,
        }
        | TreeStatus::Rename {
            previous_state,
            state,
            flags,
            ..
        } => *flags = ModeFlags::calculate(previous_state, state),
        TreeStatus::Addition { .. } | TreeStatus::Deletion { .. } => {}
    }
}

/// Merge changes from tree/index into changes of `index_wt` and assure the merged result isn't a no-op,
/// which is when `[None, None]` is returned. Otherwise, `[Some(_), None]` or `[Some(_), Some(_)]` are returned.
/// Note that this case is more expensive as we have to hash the worktree version to check for a no-op.
/// `diff_filter` is used to obtain hashes of worktree content.
fn merge_changes(
    mut tree_index: TreeChange,
    mut index_wt: TreeChange,
    filter: &mut gix::filter::Pipeline<'_>,
    index: &gix::index::State,
    path_check: &mut gix::status::plumbing::SymlinkCheck,
) -> anyhow::Result<[Option<TreeChange>; 2]> {
    fn single(change: TreeChange) -> [Option<TreeChange>; 2] {
        [Some(change), None]
    }
    let merged = match (&mut tree_index.status, &mut index_wt.status) {
        (TreeStatus::Modification { .. }, TreeStatus::Addition { .. })
        | (TreeStatus::Deletion { .. }, TreeStatus::Deletion { .. })
        | (TreeStatus::Deletion { .. }, TreeStatus::Modification { .. })
        | (
            TreeStatus::Deletion { .. },
            TreeStatus::Addition {
                is_untracked: false,
                ..
            },
        )
        | (TreeStatus::Addition { .. }, TreeStatus::Addition { .. }) => {
            bail!(
                "BUG: entered unreachable code with tree_index_change = {:?} and index_wt_change = {:?}",
                tree_index.status.kind(),
                index_wt.status.kind()
            );
        }
        (TreeStatus::Addition { .. }, wt_status) => {
            // The tree never had the path, so only what the worktree holds now counts:
            // an untracked addition wherever the file ended up, or nothing if it is gone.
            return Ok(match wt_status.state() {
                Some(state) => single(TreeChange {
                    path: index_wt.path,
                    status: TreeStatus::Addition {
                        state,
                        is_untracked: true,
                    },
                }),
                None => [None, None],
            });
        }
        (
            TreeStatus::Deletion { previous_state, .. },
            TreeStatus::Addition {
                is_untracked: true,
                state,
            },
        ) => {
            index_wt.status = TreeStatus::Modification {
                previous_state: *previous_state,
                state: *state,
                flags: None, /* recalculated after the merge */
            };
            index_wt
        }
        (
            TreeStatus::Deletion { previous_state },
            TreeStatus::Rename {
                previous_path,
                previous_state: previous_state_wt,
                state,
                ..
            },
        ) => {
            // A file was deleted from the index while a worktree rename moved another file
            // onto the deleted path: the source is gone, and the destination now holds
            // the renamed content in place of the deleted file.
            let source_deletion = TreeChange {
                path: std::mem::take(previous_path),
                status: TreeStatus::Deletion {
                    previous_state: *previous_state_wt,
                },
            };
            let destination = TreeChange {
                path: index_wt.path,
                status: TreeStatus::Modification {
                    previous_state: *previous_state,
                    state: *state,
                    flags: None, /* recalculated after the merge */
                },
            };
            return Ok(
                if merged_change_is_effective(&destination, filter, index, path_check)? {
                    [Some(destination), Some(source_deletion)]
                } else {
                    single(source_deletion)
                },
            );
        }
        (
            TreeStatus::Modification { previous_state, .. },
            TreeStatus::Modification {
                previous_state: ps_wt,
                ..
            },
        ) => {
            *ps_wt = *previous_state;
            index_wt
        }
        (
            TreeStatus::Modification { previous_state, .. },
            TreeStatus::Deletion {
                previous_state: ps_wt,
            },
        ) => {
            *ps_wt = *previous_state;
            return Ok(single(index_wt));
        }
        (
            TreeStatus::Modification { previous_state, .. },
            TreeStatus::Rename {
                previous_state: ps_wt,
                ..
            },
        ) => {
            *ps_wt = *previous_state;
            index_wt
        }
        (
            TreeStatus::Rename {
                state: state_index, ..
            },
            TreeStatus::Modification {
                state: state_wt, ..
            },
        ) => {
            *state_index = *state_wt;
            return Ok(single(tree_index));
        }
        (
            TreeStatus::Rename {
                previous_path,
                previous_state,
                ..
            },
            TreeStatus::Rename {
                previous_path: pp_wt,
                previous_state: ps_wt,
                state,
                ..
            },
        ) => {
            if *previous_path == index_wt.path {
                // Renamed back to where the tree has it: at most a modification remains.
                index_wt.status = TreeStatus::Modification {
                    previous_state: *previous_state,
                    state: *state,
                    flags: None, /* recalculated after the merge */
                };
                index_wt
            } else {
                // The worktree-rename is dominating, but we can combine both
                // so there is the indexed version as source, and the one in the worktree
                // as destination.
                *pp_wt = std::mem::take(previous_path);
                *ps_wt = *previous_state;
                return Ok(single(index_wt));
            }
        }
        (
            TreeStatus::Rename {
                previous_path,
                previous_state,
                ..
            },
            TreeStatus::Deletion { .. },
        ) => {
            // Destination is deleted as well, so what's left is a deletion of the source.
            return Ok(single(TreeChange {
                path: std::mem::take(previous_path),
                status: TreeStatus::Deletion {
                    previous_state: *previous_state,
                },
            }));
        }
        (
            TreeStatus::Rename {
                state: state_index, ..
            },
            TreeStatus::Addition {
                state: state_wt, ..
            },
        ) => {
            return Ok([
                Some(TreeChange {
                    path: tree_index.path,
                    status: TreeStatus::Addition {
                        state: *state_index,
                        // It's untracked as we know the destination isn't in the tree yet.
                        // It's just in the index, which to us doesn't exist.
                        is_untracked: true,
                    },
                }),
                Some(TreeChange {
                    path: index_wt.path,
                    status: TreeStatus::Addition {
                        state: *state_wt,
                        // In theory, this should be considered tracked even though it's object file isn't
                        // in the index (but in the tree) as this is the source of the rename.
                        // However, doing so would trip up diffing code that uses this flag to know where to
                        // read the initial state of a file from.
                        is_untracked: true,
                    },
                }),
            ]);
        }
    };

    Ok(
        if merged_change_is_effective(&merged, filter, index, path_check)? {
            single(merged)
        } else {
            [None, None]
        },
    )
}

/// A merged change is ineffective when its current state matches its previous state in both
/// kind and content, where content may have to be hashed from the worktree as ids can be
/// null there.
fn merged_change_is_effective(
    merged: &TreeChange,
    filter: &mut gix::filter::Pipeline<'_>,
    index: &gix::index::State,
    path_check: &mut gix::status::plumbing::SymlinkCheck,
) -> anyhow::Result<bool> {
    let state = merged.status.state();
    let (prev_state, prev_path) = merged
        .status
        .previous_state_and_path()
        .map(|(a, b)| (Some(a), b))
        .unwrap_or((None, None));
    if state.map(|s| s.kind) != prev_state.map(|s| s.kind) {
        return Ok(true);
    }
    let current =
        id_or_hash_from_worktree(state, merged.path.as_bstr(), filter, index, path_check)?;
    let previous = id_or_hash_from_worktree(
        prev_state,
        prev_path.unwrap_or(merged.path.as_bstr()),
        filter,
        index,
        path_check,
    )?;
    Ok(current != previous)
}

// TODO(gix): worktree-status already can do hashing and to-git conversions while dealing with links, but it's not exposed.
//            Make this easier in Gix.
/// Produces hashes for comparing states, or produce a hash from what's on disk if no hash is available.
/// Note that null-hash will be returned if no directory entry is available.
fn id_or_hash_from_worktree(
    change: Option<ChangeState>,
    rela_path: &BStr,
    filter: &mut gix::filter::Pipeline<'_>,
    index: &gix::index::State,
    path_check: &mut gix::status::plumbing::SymlinkCheck,
) -> anyhow::Result<gix::ObjectId> {
    let Some(change) = change else {
        return Ok(index.object_hash().null());
    };
    if !change.id.is_null() {
        return Ok(change.id);
    }

    let path = path_check.verified_path_allow_nonexisting(rela_path)?;
    let md = gix::index::fs::Metadata::from_path_no_follow(&path)?;
    if !(md.is_file() || md.is_symlink()) {
        bail!("Cannot hash directory entries that aren't files or symlinks");
    }
    crate::worktree::hash_worktree_file_in_git_form(&md, rela_path, &path, filter, index)
}

fn into_tree_entry_kind(mode: gix::index::entry::Mode) -> anyhow::Result<EntryKind> {
    Ok(mode
        .to_tree_entry_mode()
        .with_context(|| format!("Entry contained invalid entry mode: {mode:?}"))?
        .kind())
}

/// Most importantly, this function allows to skip over untrackable entries, like named pipes, sockets and character devices, just like Git.
/// `path` is needed for now while we have to stat the file again to learn about the executable bits.
// TODO: remove `path` and provide the stat information or at least executable info with `gitoxide` - it has that info.
fn disk_kind_to_entry_kind(
    disk_kind: Option<gix::dir::entry::Kind>,
    index_kind: Option<gix::dir::entry::Kind>,
    path: PathBuf,
) -> anyhow::Result<Option<EntryKind>> {
    Ok(Some(
        match disk_kind
            .or(index_kind)
            .context("Didn't have any type information for untracked item")?
        {
            entry::Kind::Repository => EntryKind::Commit,
            entry::Kind::Directory => {
                unreachable!("BUG: we use 'matching' so there are no directories")
            }
            entry::Kind::Untrackable => return Ok(None),
            // Another process can delete it after the walk listed it, which Git doesn't notice
            // either, as it lists untracked files from the walk alone.
            entry::Kind::File => match path.symlink_metadata() {
                Ok(md) if gix::fs::is_executable(&md) => EntryKind::BlobExecutable,
                _ => EntryKind::Blob,
            },
            entry::Kind::Symlink => EntryKind::Link,
        },
    ))
}

impl TreeChange {
    /// Like [`Self::unified_patch()`], but also provides the file header for diffs like this:
    ///
    /// ```patch
    /// --- a/README.md
    /// +++ b/README.md
    /// @@ -1,5 +1,5 @@
    /// -This is old text.
    /// +This is new text.
    ///  More content...
    /// ```
    ///
    /// Return `None` if this change cannot produce a diff, typically because a submodule is involved.
    ///
    /// Warning: we return binary-to-text conversions as patches, so these diffs aren't usable for actual patching,
    /// as they also remove the information about such filter, and it's unclear to the caller if they ran at all.
    // TODO: also add mode information, but it's not super trivial to decide on a good format.
    pub fn unified_diff(
        &self,
        repo: &gix::Repository,
        context_lines: u32,
    ) -> anyhow::Result<Option<BString>> {
        fn prefixed_path_line(prefix: &str, path: &BString, out: &mut BString) {
            out.push_str(prefix);
            out.push_str(path);
            out.push(b'\n');
        }

        let mut out = BString::default();
        match &self.status {
            TreeStatus::Addition { .. } => {
                out.push_str("--- /dev/null\n");
                prefixed_path_line("+++ b/", &self.path, &mut out);
            }
            TreeStatus::Deletion { .. } => {
                prefixed_path_line("+++ a/", &self.path, &mut out);
                out.push_str("--- /dev/null\n");
            }
            TreeStatus::Modification { .. } => {
                prefixed_path_line("--- a/", &self.path, &mut out);
                prefixed_path_line("+++ b/", &self.path, &mut out);
            }
            TreeStatus::Rename { previous_path, .. } => {
                out.push_str("rename from ");
                out.push_str(previous_path);
                out.push(b'\n');

                out.push_str("rename to ");
                out.push_str(&self.path);
                out.push(b'\n');
            }
        }
        match self.unified_patch(repo, context_lines)? {
            Some(UnifiedPatch::Patch { hunks, .. }) => {
                for hunk in hunks {
                    out.push_str(&hunk.diff);
                }
            }
            None => {}
            _ => return Ok(None),
        }
        Ok(Some(out))
    }

    /// Obtain a unified diff by comparing the previous and current state of this change, using `repo` to retrieve objects or
    /// for obtaining a working tree to read files from disk.
    /// Return `None` if this change cannot produce a diff, typically because a submodule is involved.
    /// Note that this format only contains hunk-headers and the patches themselves, not the file header.
    ///
    /// ### Example
    ///
    /// ```diff
    /// @@ -1,5 +1,5 @@
    /// -This is old text.
    /// +This is new text.
    ///  More content...
    /// ```
    ///
    /// Note that the file header is missing, so the following is *not* present.
    /// ```text
    /// --- a/README.md
    /// +++ b/README.md
    /// ```
    pub fn unified_patch(
        &self,
        repo: &gix::Repository,
        context_lines: u32,
    ) -> anyhow::Result<Option<UnifiedPatch>> {
        let mut diff_filter = crate::unified_diff::filter_from_state(
            repo,
            self.status.state(),
            UnifiedPatch::CONVERSION_MODE,
        )?;
        self.unified_patch_with_filter(repo, context_lines, &mut diff_filter)
    }

    /// Like [`Self::unified_patch()`], but uses `diff_filter` to control the content used for the diff.
    pub fn unified_patch_with_filter(
        &self,
        repo: &gix::Repository,
        context_lines: u32,
        diff_filter: &mut gix::diff::blob::Platform,
    ) -> anyhow::Result<Option<UnifiedPatch>> {
        match &self.status {
            TreeStatus::Deletion { previous_state } => UnifiedPatch::compute_with_filter(
                repo,
                self.path.as_bstr(),
                None,
                None,
                *previous_state,
                context_lines,
                diff_filter,
            ),
            TreeStatus::Addition {
                state,
                is_untracked: _,
            } => UnifiedPatch::compute_with_filter(
                repo,
                self.path.as_bstr(),
                None,
                *state,
                None,
                context_lines,
                diff_filter,
            ),
            TreeStatus::Modification {
                state,
                previous_state,
                flags: _,
            } => UnifiedPatch::compute_with_filter(
                repo,
                self.path.as_bstr(),
                None,
                *state,
                *previous_state,
                context_lines,
                diff_filter,
            ),
            TreeStatus::Rename {
                previous_path,
                previous_state,
                state,
                flags: _,
            } => UnifiedPatch::compute_with_filter(
                repo,
                self.path.as_bstr(),
                Some(previous_path.as_bstr()),
                *state,
                *previous_state,
                context_lines,
                diff_filter,
            ),
        }
    }
}

impl std::fmt::Debug for WorktreeChanges {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WorktreeChanges")
            .field("changes", &self.changes)
            .field("ignored_changes", &self.ignored_changes)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use gix::{dir::entry::Kind, object::tree::EntryKind};

    #[test]
    fn an_untracked_file_gone_before_its_metadata_is_read_is_still_a_file() {
        // As when another process deletes it between the walk listing it and this reading it.
        let gone = std::env::temp_dir()
            .join("but-core-never-created")
            .join("file");
        assert_eq!(
            super::disk_kind_to_entry_kind(Some(Kind::File), None, gone).unwrap(),
            Some(EntryKind::Blob),
            "listed from the walk alone, as Git lists untracked files, instead of failing status"
        );
    }
}

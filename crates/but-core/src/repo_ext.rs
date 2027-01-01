use anyhow::Context as _;
use bstr::BStr;
use but_error::Code;
use gix::{
    merge::tree::{Options, TreatAsUnresolved},
    objs::tree::EntryKind,
    prelude::ObjectIdExt,
    refs::{
        Target,
        transaction::{PreviousValue, RefEdit},
    },
};
use std::{
    collections::{BTreeMap, HashSet},
    path::PathBuf,
};

use crate::{GitConfigSettings, commit::TreeKind};

/// Update `HEAD` to `new_target` and write a reflog entry composed from `operation`, `message`,
/// and `num_parents`.
///
/// If `deref` is `true` and `HEAD` is symbolic, update the reference `HEAD` currently points to
/// instead of rewriting `HEAD` itself. For example, if `HEAD` points to `refs/heads/main`,
/// `deref = true` with `Target::Object(<commit>)` updates `refs/heads/main` to that commit while
/// keeping `HEAD` symbolic.
///
/// If `deref` is `false`, update `HEAD` itself. This is what you want when changing which branch
/// `HEAD` symbolically points to, such as switching it to `refs/heads/gitbutler/edit`.
pub fn update_head_reference(
    repo: &gix::Repository,
    new_target: Target,
    deref: bool,
    operation: &str,
    message: &BStr,
    num_parents: usize,
) -> anyhow::Result<Vec<RefEdit>> {
    Ok(repo.edit_reference(
        RefEdit::update(
            "HEAD".try_into().expect("root refs are always valid"),
            new_target,
            // We use this helper only under higher-level repository coordination, so we intentionally
            // keep the expected value loose here and rely on ref locking for the actual write.
            PreviousValue::Any,
            gix::reference::log::message(operation, message, num_parents),
        )
        .with_deref(deref),
    )?)
}

pub trait RepositoryExt: Sized {
    /// Returns a bundle of settings by querying the git configuration itself, assuring fresh data is loaded.
    fn git_settings(&self) -> anyhow::Result<GitConfigSettings>;
    /// Return the path to store per-project GitButler data, which is guaranteed to be inside
    /// of the `.git` directory, or in a unique folder outside of it.
    ///
    /// Resolution:
    /// * `gitbutler.storagePath` on release builds, or `gitbutler.<channel>.storagePath`
    ///   on non-release builds, with values like `gitbutler-alt`, `gitbutler-alt/nested`, or
    ///   `~/gitbutler-projects`.
    /// * If it is relative, it is interpreted relative to [`gix::Repository::git_dir`].
    ///   Paths that stay inside `.git` must live under a top-level directory whose name starts
    ///   with `gitbutler`.
    /// * If the resolved path is outside of [`gix::Repository::git_dir`], the storage path
    ///   becomes `<configured-path>/<project-handle>` so multiple projects can share one base path
    ///   without clobbering each other. This also applies to relative paths like `../../shared`.
    /// * Otherwise defaults to `<git-dir>/gitbutler` on all channels.
    //    The idea is to support one storage location per channel once we can make sure that the previously
    //    used metadata doesn't get lost, like the target branch, for instance by copying it over from stable.
    fn gitbutler_storage_path(&self) -> anyhow::Result<PathBuf>;
    /// Set all fields in `config` that are not `None` to disk into local repository configuration, or none of them.
    fn set_git_settings(&self, config: &GitConfigSettings) -> anyhow::Result<()>;
    /// Return all signatures that would be needed to perform a commit as configured in Git: `(author, committer)`.
    fn commit_signatures(&self) -> anyhow::Result<(gix::actor::Signature, gix::actor::Signature)>;

    /// Cherry-pick the changes in the tree of `to_rebase_commit_id` onto `new_base_commit_id`.
    /// This method deals with the presence of conflicting commits to select the correct trees
    /// for the cheery-pick merge.
    /// Use `merge_options` to control how the underlying merge should be performed. This is useful
    /// to either make it always work, or to accept merge conflicts.
    /// Return the cherry-picked tree only, leaving the caller with embedding it into a new commit.
    fn cherry_pick_commits_to_tree(
        &self,
        new_base_commit_id: gix::ObjectId,
        to_rebase_commit_id: gix::ObjectId,
        merge_options: gix::merge::tree::Options,
    ) -> anyhow::Result<gix::merge::tree::Outcome<'_>>;

    /// Configure the repository for diff operations between trees.
    /// This means it needs an object cache relative to the amount of files in the repository.
    fn for_tree_diffing(self) -> anyhow::Result<Self>;

    /// Create a tree that represents the current worktree and index state on top of `HEAD^{tree}`.
    ///
    /// This includes conflicted index entries and optionally skips untracked files larger than
    /// `untracked_limit_in_bytes` if that limit is non-zero.
    #[deprecated = "Gitizen alert: Do not soak up the entire working tree including untracked files, find a different solution"]
    fn create_wd_tree(&self, untracked_limit_in_bytes: u64) -> anyhow::Result<gix::ObjectId>;

    /// Return a repository configured for commit shortening,
    /// i.e. with an object database configured to *not* check for new packs.
    fn for_commit_shortening(self) -> Self;

    fn merges_cleanly(
        &self,
        ancestor_tree: gix::ObjectId,
        our_tree: gix::ObjectId,
        their_tree: gix::ObjectId,
    ) -> anyhow::Result<bool>;

    /// Return default label names when merging trees.
    ///
    /// Note that these should probably rather be branch names, but that's for another day.
    fn default_merge_labels(&self) -> gix::merge::blob::builtin_driver::text::Labels<'static> {
        gix::merge::blob::builtin_driver::text::Labels {
            ancestor: Some("base".into()),
            current: Some("ours".into()),
            other: Some("theirs".into()),
        }
    }

    /// Like [`gix::Repository::merge_trees()`], but if `options` favor a side, files that an external
    /// merge driver left conflicts in are merged again with the builtin driver.
    ///
    /// External drivers can't be told to favor a side, so `gix` keeps their conflict markers, like Git.
    fn merge_trees_favoring_side(
        &self,
        ancestor_tree: impl AsRef<gix::oid>,
        our_tree: impl AsRef<gix::oid>,
        their_tree: impl AsRef<gix::oid>,
        labels: gix::merge::blob::builtin_driver::text::Labels<'_>,
        options: gix::merge::tree::Options,
    ) -> anyhow::Result<gix::merge::tree::Outcome<'_>>;

    /// Tree merge options that enforce undecidable conflicts to be forcefully resolved
    /// to favor ours, both when dealing with content merges and with tree merges.
    /// Use them with [`Self::merge_trees_favoring_side()`] to cover external merge drivers as well.
    fn merge_options_force_ours(&self) -> anyhow::Result<gix::merge::tree::Options>;

    /// Return options suitable for merging so that the merge stops immediately after the first conflict.
    /// It also returns the conflict kind to use when checking for unresolved conflicts.
    fn merge_options_fail_fast(
        &self,
    ) -> anyhow::Result<(
        gix::merge::tree::Options,
        gix::merge::tree::TreatAsUnresolved,
    )>;

    /// Just like [`Self::merge_options_fail_fast()`], but additionally don't perform rename tracking.
    /// This is useful if the merge result isn't going to be used, and we are only interested in knowing
    /// if a merge would succeed.
    fn merge_options_no_rewrites_fail_fast(
        &self,
    ) -> anyhow::Result<(gix::merge::tree::Options, TreatAsUnresolved)>;
}

impl RepositoryExt for gix::Repository {
    fn git_settings(&self) -> anyhow::Result<GitConfigSettings> {
        GitConfigSettings::try_from_snapshot(&self.config_snapshot())
    }

    fn gitbutler_storage_path(&self) -> anyhow::Result<PathBuf> {
        but_project_handle::gitbutler_storage_path(self)
    }

    fn set_git_settings(&self, settings: &GitConfigSettings) -> anyhow::Result<()> {
        settings.persist_to_local_config(self)
    }

    fn commit_signatures(&self) -> anyhow::Result<(gix::actor::Signature, gix::actor::Signature)> {
        let author = self
            .author()
            .transpose()?
            .context("No author is configured in Git")
            .context(Code::AuthorMissing)?;

        let commit_as_gitbutler = self
            .config_snapshot()
            .boolean("gitbutler.gitbutlerCommitter")
            .unwrap_or_default();
        let committer = if commit_as_gitbutler {
            committer_signature()
        } else {
            self.committer()
                .transpose()?
                .and_then(|s| s.to_owned().ok())
                .unwrap_or_else(committer_signature)
        };

        Ok((author.into(), committer))
    }

    fn cherry_pick_commits_to_tree(
        &self,
        new_base_commit_id: gix::ObjectId,
        to_rebase_commit_id: gix::ObjectId,
        merge_options: gix::merge::tree::Options,
    ) -> anyhow::Result<gix::merge::tree::Outcome<'_>> {
        // TODO: more tests for the handling of conlicting commits in particular
        let to_rebase_commit = crate::Commit::from_id(to_rebase_commit_id.attach(self))?;
        // If the commit we are picking is conflicted then we want to use the
        // original base that was used when it was first cherry-picked.
        //
        // If it is not conflicted, then we use the first parent as the base.
        let base = if to_rebase_commit.is_conflicted() {
            match to_rebase_commit.inner.parents.first() {
                None => gix::ObjectId::empty_tree(self.object_hash()),
                Some(parent_commit) => crate::Commit::from_id(parent_commit.attach(self))?
                    .tree_id_or_auto_resolution()?
                    .detach(),
            }
        } else {
            to_rebase_commit.tree_id_or_kind(TreeKind::Base)?.detach()
        };
        let ours = crate::Commit::from_id(new_base_commit_id.attach(self))?
            .tree_id_or_auto_resolution()?;
        let theirs = to_rebase_commit.tree_id_or_kind(TreeKind::Theirs)?;

        self.merge_trees_favoring_side(
            base,   /* the tree of the parent of the commit to cherry-pick */
            ours,   /* the new base to cherry-pick onto */
            theirs, /* the tree of the commit to cherry-pick */
            self.default_merge_labels(),
            merge_options,
        )
        .context("failed to merge trees for cherry pick")
    }

    fn for_tree_diffing(mut self) -> anyhow::Result<Self> {
        let bytes = self.compute_object_cache_size_for_tree_diffs(&***self.index_or_empty()?);
        self.object_cache_size_if_unset(bytes);
        Ok(self)
    }

    fn create_wd_tree(&self, untracked_limit_in_bytes: u64) -> anyhow::Result<gix::ObjectId> {
        use std::collections::HashSet;

        use bstr::ByteSlice;
        use gix::{
            bstr::BStr,
            dir::walk::Operation,
            object::tree::EntryKind,
            status,
            status::index_worktree,
            status::plumbing::{
                EntryError,
                index_as_worktree::{Change, EntryStatus},
            },
        };

        let (mut pipeline, index) = self.filter_pipeline(None)?;
        let fs = self.filesystem_options()?;
        let mut added_worktree_file = |rela_path: &BStr,
                                       head_tree_editor: &mut gix::object::tree::Editor<'_>|
         -> anyhow::Result<bool> {
            let Some((id, kind, md)) = pipeline.worktree_file_to_object(rela_path, &index)? else {
                head_tree_editor.remove(rela_path)?;
                return Ok(false);
            };
            if untracked_limit_in_bytes != 0 && md.len() > untracked_limit_in_bytes {
                return Ok(false);
            }
            // Like Git, keep the mode in the index where the filesystem can't express it.
            let kind = index
                .entry_by_path(rela_path)
                .filter(|_| !md.is_dir())
                .and_then(|entry| {
                    entry
                        .mode
                        .change_to_match_fs_with_values(
                            md.is_file(),
                            md.is_dir(),
                            md.is_symlink(),
                            kind == EntryKind::BlobExecutable,
                            fs.symlink,
                            fs.executable_bit,
                        )
                        .map_or(entry.mode, |change| change.apply(entry.mode))
                        .to_tree_entry_mode()
                })
                .map_or(kind, |mode| mode.kind());
            head_tree_editor.upsert(rela_path, kind, id)?;
            Ok(true)
        };
        let head_tree = self.head_tree_id_or_empty()?;
        let mut head_tree_editor = self.edit_tree(head_tree)?;
        let status_changes = self
            .status(gix::progress::Discard)?
            .tree_index_track_renames(gix::status::tree_index::TrackRenames::Disabled)
            .index_worktree_rewrites(None)
            .index_worktree_submodules(gix::status::Submodule::Given {
                ignore: gix::submodule::config::Ignore::Dirty,
                check_dirty: true,
            })
            .index_worktree_options_mut(|opts| {
                if let Some(opts) = opts.dirwalk_options.as_mut() {
                    opts.set_emit_ignored(None)
                        .set_emit_pruned(false)
                        .set_emit_tracked(false)
                        .set_emit_untracked(gix::dir::walk::EmissionMode::Matching)
                        .set_emit_collapsed(false);
                }
            })
            .into_iter(None)?
            .collect::<Vec<_>>();

        let mut worktreepaths_changed = HashSet::new();
        let mut untracked_items = Vec::new();
        for change in status_changes {
            let change = match change {
                Ok(change) => change,
                Err(err) => {
                    let Some(entry) = err.error().downcast_ref::<EntryError>() else {
                        return Err(err.into());
                    };
                    let unreadable_dir = Operation::ReadDirectory {
                        relative_path: Default::default(),
                    };
                    if entry.entry_index.is_none()
                        && entry.operation != unreadable_dir.as_str()
                        && !crate::diff::is_inaccessible(&entry.path)
                    {
                        // It's untracked, and unclear if it's ignored. A checkout could delete it.
                        return Err(err.into());
                    }
                    match &entry.relative_path {
                        // `gix` can't compare a file if its filter can't run. Git and our pipeline
                        // take it as it is, unless the filter is required.
                        Some(rela_path)
                            if entry.path.symlink_metadata().is_ok_and(|md| !md.is_dir()) =>
                        {
                            if added_worktree_file(rela_path.as_ref(), &mut head_tree_editor)? {
                                worktreepaths_changed.insert(rela_path.clone());
                            }
                        }
                        // What can't be accessed, or a broken submodule.
                        _ => tracing::warn!(?err, "keeping the version in HEAD or the index"),
                    }
                    continue;
                }
            };
            match change {
                status::Item::TreeIndex(gix::diff::index::Change::Deletion {
                    location, ..
                }) => {
                    if !worktreepaths_changed.contains(location.as_bstr()) {
                        head_tree_editor.remove(location.as_ref())?;
                    }
                }
                status::Item::TreeIndex(
                    gix::diff::index::Change::Addition {
                        location,
                        entry_mode,
                        id,
                        ..
                    }
                    | gix::diff::index::Change::Modification {
                        location,
                        entry_mode,
                        id,
                        ..
                    },
                ) => {
                    if let Some(entry_mode) = entry_mode
                        .to_tree_entry_mode()
                        .filter(|_| !worktreepaths_changed.contains(location.as_bstr()))
                    {
                        head_tree_editor.upsert(
                            location.as_ref(),
                            entry_mode.kind(),
                            id.as_ref(),
                        )?;
                    }
                }
                status::Item::IndexWorktree(index_worktree::Item::Modification {
                    rela_path,
                    status: EntryStatus::Change(Change::Removed),
                    ..
                }) => {
                    head_tree_editor.remove(rela_path.as_bstr())?;
                    worktreepaths_changed.insert(rela_path);
                }
                status::Item::IndexWorktree(index_worktree::Item::Modification {
                    rela_path,
                    status:
                        EntryStatus::Change(Change::Type { .. } | Change::Modification { .. })
                        | EntryStatus::Conflict { .. }
                        | EntryStatus::IntentToAdd,
                    ..
                }) => {
                    if added_worktree_file(rela_path.as_ref(), &mut head_tree_editor)? {
                        worktreepaths_changed.insert(rela_path);
                    }
                }
                status::Item::IndexWorktree(index_worktree::Item::DirectoryContents {
                    entry:
                        gix::dir::Entry {
                            rela_path,
                            status: gix::dir::entry::Status::Untracked,
                            ..
                        },
                    ..
                }) => {
                    untracked_items.push(rela_path);
                }
                status::Item::IndexWorktree(index_worktree::Item::Modification {
                    rela_path,
                    status: EntryStatus::Change(Change::SubmoduleModification(change)),
                    ..
                }) => {
                    if let Some(possibly_changed_head_commit) = change.checked_out_head_id {
                        head_tree_editor.upsert(
                            rela_path.as_bstr(),
                            EntryKind::Commit,
                            possibly_changed_head_commit,
                        )?;
                        worktreepaths_changed.insert(rela_path);
                    }
                }
                status::Item::IndexWorktree(index_worktree::Item::Rewrite { .. })
                | status::Item::TreeIndex(gix::diff::index::Change::Rewrite { .. }) => {
                    unreachable!("disabled")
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
                ) => {}
            }
        }

        for rela_path in untracked_items {
            added_worktree_file(rela_path.as_ref(), &mut head_tree_editor)?;
        }

        write_edited_tree(&mut head_tree_editor)
    }

    fn for_commit_shortening(mut self) -> Self {
        self.objects.refresh = gix::odb::store::RefreshMode::Never;
        self
    }

    fn merges_cleanly(
        &self,
        ancestor_tree: gix::ObjectId,
        our_tree: gix::ObjectId,
        their_tree: gix::ObjectId,
    ) -> anyhow::Result<bool> {
        let (options, conflict_kind) = self.merge_options_no_rewrites_fail_fast()?;
        let merge_outcome = self
            .merge_trees(
                ancestor_tree,
                our_tree,
                their_tree,
                Default::default(),
                options,
            )
            .context("failed to merge trees")?;
        Ok(!merge_outcome.has_unresolved_conflicts(conflict_kind))
    }

    fn merge_trees_favoring_side(
        &self,
        ancestor_tree: impl AsRef<gix::oid>,
        our_tree: impl AsRef<gix::oid>,
        their_tree: impl AsRef<gix::oid>,
        labels: gix::merge::blob::builtin_driver::text::Labels<'_>,
        options: Options,
    ) -> anyhow::Result<gix::merge::tree::Outcome<'_>> {
        use gix::merge::blob::builtin_driver::text::Conflict;
        let blob_options = gix::merge::plumbing::tree::Options::from(options.clone()).blob_merge;
        let mut outcome = self.merge_trees(ancestor_tree, our_tree, their_tree, labels, options)?;
        if !matches!(blob_options.text.conflict, Conflict::Keep { .. }) {
            resolve_merge_driver_conflicts(self, &mut outcome, labels, blob_options)?;
        }
        Ok(outcome)
    }

    fn merge_options_force_ours(&self) -> anyhow::Result<Options> {
        Ok(self
            .tree_merge_options()?
            .with_tree_favor(Some(gix::merge::tree::TreeFavor::Ours))
            .with_file_favor(Some(gix::merge::tree::FileFavor::Ours)))
    }

    fn merge_options_fail_fast(
        &self,
    ) -> anyhow::Result<(gix::merge::tree::Options, TreatAsUnresolved)> {
        let conflict_kind = TreatAsUnresolved::forced_resolution();
        let options = self
            .tree_merge_options()?
            .with_fail_on_conflict(Some(conflict_kind));
        Ok((options, conflict_kind))
    }

    fn merge_options_no_rewrites_fail_fast(
        &self,
    ) -> anyhow::Result<(gix::merge::tree::Options, TreatAsUnresolved)> {
        let (options, conflict_kind) = self.merge_options_fail_fast()?;
        Ok((options.with_rewrites(None), conflict_kind))
    }
}

/// Merge the files in `outcome` that external merge drivers left conflicts in with the builtin driver.
/// `options` must favor a side.
fn resolve_merge_driver_conflicts(
    repo: &gix::Repository,
    outcome: &mut gix::merge::tree::Outcome<'_>,
    labels: gix::merge::blob::builtin_driver::text::Labels<'_>,
    options: gix::merge::blob::platform::merge::Options,
) -> anyhow::Result<()> {
    use gix::{
        index::entry::Stage,
        merge::blob::{BuiltinDriver, Resolution, ResourceKind},
    };

    // With a favored side, only external drivers leave conflicts.
    let driver_results: HashSet<_> = outcome
        .conflicts
        .iter()
        .filter_map(|conflict| conflict.content_merge())
        .filter(|merge| merge.resolution == Resolution::Conflict)
        .map(|merge| merge.merged_blob_id)
        .collect();
    if driver_results.is_empty() {
        return Ok(());
    }

    let index = outcome.index(TreatAsUnresolved::git(), None)?;
    let mut sides_by_path = BTreeMap::<&BStr, [Option<(gix::ObjectId, EntryKind)>; 3]>::new();
    for entry in index.entries() {
        let side = match entry.stage() {
            Stage::Unconflicted => continue,
            Stage::Base => 0,
            Stage::Ours => 1,
            Stage::Theirs => 2,
        };
        let mode = entry.mode.to_tree_entry_mode();
        sides_by_path.entry(entry.path(&index)).or_default()[side] =
            mode.map(|mode| (entry.id, mode.kind()));
    }

    let mut platform = repo.merge_resource_cache(Default::default())?;
    let mut resolved_by_path = BTreeMap::new();
    for (path, [base, ours, theirs]) in sides_by_path {
        let (Some(ours), Some(theirs)) = (ours, theirs) else {
            continue;
        };
        let Some(result) = outcome.tree.get(path) else {
            continue;
        };
        let (result_id, result_kind) = (result.object_id(), result.mode().kind());
        if !driver_results.contains(&result_id) {
            continue;
        }
        for (side, kind) in [
            (base, ResourceKind::CommonAncestorOrBase),
            (Some(ours), ResourceKind::CurrentOrOurs),
            (Some(theirs), ResourceKind::OtherOrTheirs),
        ] {
            let (id, mode) = side.unwrap_or((repo.object_hash().null(), ours.1));
            platform
                .set_resource(Some(id), mode, path, kind, &repo.objects)
                .with_context(|| format!("loading {path:?} to merge"))?;
        }
        let prepared = platform
            .prepare_merge(&repo.objects, options)
            .with_context(|| format!("preparing the merge of {path:?}"))?;
        let mut buf = Vec::new();
        let mut input = gix::diff::blob::InternedInput::new(&[][..], &[][..]);
        let (pick, resolution) =
            prepared.builtin_merge(BuiltinDriver::Text, &mut buf, &mut input, labels);
        if resolution == Resolution::Conflict {
            continue;
        }
        let id = prepared
            .id_by_pick(pick, &buf, |data| {
                repo.write_blob(data).map(|id| id.detach())
            })?
            .with_context(|| format!("BUG: the merge of {path:?} has no content"))?;
        outcome.tree.upsert(path, result_kind, id)?;
        resolved_by_path.insert(path, (result_id, id));
    }

    for conflict in &mut outcome.conflicts {
        let paths = [conflict.ours.location(), conflict.theirs.location()];
        let resolved = paths.iter().find_map(|path| resolved_by_path.get(path));
        let Some(&(driver_result, id)) = resolved else {
            continue;
        };
        if let Some(merge) = content_merge_mut(&mut conflict.resolution)
            && merge.merged_blob_id == driver_result
        {
            merge.merged_blob_id = id;
            merge.resolution = Resolution::CompleteWithAutoResolvedConflict;
        }
    }
    Ok(())
}

/// Like [`gix::merge::tree::Conflict::content_merge()`], but mutable.
fn content_merge_mut(
    resolution: &mut Result<gix::merge::tree::Resolution, gix::merge::tree::ResolutionFailure>,
) -> Option<&mut gix::merge::tree::ContentMerge> {
    use gix::merge::tree::{Resolution, ResolutionFailure};
    match resolution {
        Ok(Resolution::OursModifiedTheirsModifiedThenBlobContentMerge { merged_blob }) => {
            Some(merged_blob)
        }
        Ok(Resolution::OursModifiedTheirsRenamedAndChangedThenRename { merged_blob, .. }) => {
            merged_blob.as_mut()
        }
        Ok(Resolution::Forced(failure)) | Err(failure) => match failure {
            ResolutionFailure::ModeConflict { merged_blob }
            | ResolutionFailure::OursRenamedTheirsRenamedDifferently { merged_blob }
            | ResolutionFailure::DirectoryRename { merged_blob, .. } => merged_blob.as_mut(),
            _ => None,
        },
        Ok(_) => None,
    }
}

/// Write the trees changed in `editor` like [`write()`](gix::object::tree::Editor::write()) does, but
/// in a partial clone, allow entries whose objects are missing locally.
///
/// Git fetches these on first use, which `gix` can't. The trees only need their ids. `gix` can't skip
/// just the check for missing objects, hence the detour.
pub fn write_edited_tree(
    editor: &mut gix::object::tree::Editor<'_>,
) -> anyhow::Result<gix::ObjectId> {
    let repo = editor.repo();
    if !has_promisor_remote(repo) {
        return Ok(editor.write()?.detach());
    }

    // The detached editor skips all validation, so filenames are validated here.
    let validate = repo
        .checkout_options(gix::worktree::stack::state::attributes::Source::IdMapping)?
        .validate;
    editor.clone().detach().write(|tree| {
        for entry in &tree.entries {
            let mode = entry
                .mode
                .is_link()
                .then_some(gix::validate::path::component::Mode::Symlink);
            gix::validate::path::component(entry.filename.as_ref(), mode, validate)
                .with_context(|| format!("Invalid filename in tree: {:?}", entry.filename))?;
        }
        Ok(repo.write_object(tree)?.detach())
    })
}

/// In a partial clone, fail if files that differ between the trees of `from` and `to` lack their
/// content in `to`.
///
/// Call it before the first of several steps if a later one checks out `to` where `from` was, and
/// failing there would leave the work half done.
pub fn ensure_files_available(
    repo: &gix::Repository,
    from: gix::ObjectId,
    to: gix::ObjectId,
) -> anyhow::Result<()> {
    if !has_promisor_remote(repo) {
        return Ok(());
    }
    let from = repo.find_object(from)?.peel_to_tree()?;
    let to = repo.find_object(to)?.peel_to_tree()?;
    // Detecting renames would read the files.
    let mut options = gix::diff::Options::default();
    options.track_path().track_rewrites(None);
    let changes = repo.diff_tree_to_tree(&from, &to, options)?;
    let missing = changes.iter().find(|change| {
        let (mode, id) = change.entry_mode_and_id();
        !matches!(
            change,
            gix::diff::tree_with_rewrites::Change::Deletion { .. }
        ) && mode.is_blob_or_symlink()
            && !repo.has_object(id).unwrap_or(false)
    });
    if let Some(missing) = missing {
        but_error::bail_precondition!(
            "This partial clone hasn't downloaded all files this needs, like {:?}. Run `git diff --stat {} {}` to download them, then try again.",
            missing.location(),
            from.id,
            to.id
        );
    }
    Ok(())
}

fn has_promisor_remote(repo: &gix::Repository) -> bool {
    let config = repo.config_snapshot();
    config.string("extensions.partialClone").is_some()
        || repo.remote_names().iter().any(|name| {
            config.boolean(&format!("remote.{name}.promisor")) == Some(true)
                || config
                    .string(&format!("remote.{name}.partialclonefilter"))
                    .is_some()
        })
}

const GITBUTLER_COMMIT_AUTHOR_NAME: &str = "GitButler";
const GITBUTLER_COMMIT_AUTHOR_EMAIL: &str = "gitbutler@gitbutler.com";

fn committer_signature() -> gix::actor::Signature {
    gix::actor::Signature {
        name: GITBUTLER_COMMIT_AUTHOR_NAME.into(),
        email: GITBUTLER_COMMIT_AUTHOR_EMAIL.into(),
        time: commit_time("GIT_COMMITTER_DATE"),
    }
}

/// Return the time of a commit as `now` unless the `overriding_variable_name` contains a parseable date,
/// which is used instead.
fn commit_time(overriding_variable_name: &str) -> gix::date::Time {
    std::env::var(overriding_variable_name)
        .ok()
        .and_then(|time| gix::date::parse(&time, Some(gix::date::ZonedDateTime::now())).ok())
        .unwrap_or_else(gix::date::Time::now_local_or_utc)
}

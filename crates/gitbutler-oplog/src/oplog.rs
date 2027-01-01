use std::{
    collections::{BTreeSet, HashMap, hash_map::Entry},
    fs,
    path::PathBuf,
    str::{FromStr, from_utf8},
};

use anyhow::{Context as _, Result, anyhow, bail};
use but_core::{
    DiffSpec, RefMetadata, RepositoryExt, TreeChange, WORKSPACE_REF_NAME, diff::tree_changes,
    ref_metadata::ProjectMeta,
};
use but_ctx::{
    Context,
    access::{RepoExclusive, RepoShared},
};
use but_meta::virtual_branches_legacy_types::VirtualBranches;
use gitbutler_repo::{
    SignaturePurpose, commit_ids_excluding_reachable_from_with_graph, commit_without_signature_gix,
    signature_gix,
};
use gix::objs::Write as _;
use gix::{
    ObjectId,
    bstr::{BString, ByteSlice},
    index::entry::{Flags, Stage},
    object::tree::EntryKind,
};
use tracing::instrument;

use super::{
    entry::{OperationKind, Snapshot, SnapshotDetails, Trailer},
    reflog::set_reference_to_oplog,
    state::OplogHandle,
};
use crate::{entry::Version, reflog::ReflogCommits};

/// The maximum size of files to automatically start tracking, i.e. untracked files we pick up for tree-creation.
/// **Inactive for now** while it's hard to tell if it's safe *not* to pick up everything.
const AUTO_TRACK_LIMIT_BYTES: u64 = 0;

const PROJECT_META_FILE: &str = "project_meta.toml";
const BRANCH_ORDER_FILE: &str = "branch_order.toml";

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct SnapshotProjectMeta {
    #[serde(skip_serializing_if = "Option::is_none")]
    target_ref: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    target_commit_id: Option<String>,
    /// Captured cutoff when metadata leaves it unset. Older snapshots use target_commit_id.
    #[serde(skip_serializing_if = "Option::is_none")]
    resolved_target_commit_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    push_remote: Option<String>,
}

#[derive(serde::Deserialize)]
struct SnapshotVirtualBranches {
    #[serde(default)]
    default_target: Option<SnapshotTarget>,
    #[serde(flatten)]
    virtual_branches: VirtualBranches,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct SnapshotTarget {
    branch_name: String,
    remote_name: String,
    sha: String,
    push_remote_name: Option<String>,
}

impl SnapshotProjectMeta {
    fn new(
        meta: &ProjectMeta,
        resolved_target_commit_id: gix::ObjectId,
    ) -> Result<SnapshotProjectMeta> {
        if resolved_target_commit_id.is_null()
            || meta.target_commit_id.is_some_and(|id| id.is_null())
        {
            bail!("cannot snapshot a null target commit id");
        }
        Ok(SnapshotProjectMeta {
            target_ref: meta.target_ref.as_ref().map(ToString::to_string),
            target_commit_id: meta.target_commit_id.map(|id| id.to_string()),
            resolved_target_commit_id: meta
                .target_commit_id
                .is_none()
                .then(|| resolved_target_commit_id.to_string()),
            push_remote: meta.push_remote.clone(),
        })
    }

    fn try_into_project_meta(self, repo: &gix::Repository) -> Result<(ProjectMeta, gix::ObjectId)> {
        let target_ref = self
            .target_ref
            .map(|name| {
                let name: gix::refs::FullName = name
                    .try_into()
                    .context("invalid targetRef in project_meta.toml")?;
                but_core::ref_metadata::resolve_local_target(name.as_ref(), repo)
                    .context("failed to resolve targetRef in project_meta.toml")
            })
            .transpose()?;
        let target_commit_id = self
            .target_commit_id
            .as_deref()
            .map(gix::ObjectId::from_str)
            .transpose()
            .context("invalid targetCommitId in project_meta.toml")?;
        if target_commit_id.is_some_and(|id| id.is_null()) {
            bail!("targetCommitId in project_meta.toml is null");
        }
        let resolved_target_commit_id = self
            .resolved_target_commit_id
            .as_deref()
            .map(gix::ObjectId::from_str)
            .transpose()
            .context("invalid resolvedTargetCommitId in project_meta.toml")?
            .or(target_commit_id)
            .context("snapshot has no captured target commit")?;
        if resolved_target_commit_id.is_null() {
            bail!("resolvedTargetCommitId in project_meta.toml is null");
        }
        Ok((
            ProjectMeta {
                target_ref,
                target_commit_id,
                push_remote: self.push_remote,
            },
            resolved_target_commit_id,
        ))
    }
}

/// The Oplog allows for crating snapshots of the current state of the project as well as restoring to a previous snapshot.
/// Snapshots include the state of the working directory as well as all additional GitButler state (e.g. virtual branches, conflict state).
/// The data is stored as git trees in the following shape:
///
/// ```text
/// .
/// ├── checkout/ (ad-hoc checkouts only)
/// │   ├── commit
/// │   └── ref
/// ├── additional-refs/ (ad-hoc graph refs, explicitly preserved refs and the branches of linked worktrees that the operation moved or switched away from)
/// │   └── [index]/
/// │       ├── name
/// │       ├── target (absent if the ref did not exist)
/// │       ├── commits/[id]/{commit,tree} (the commits of target that the target branch lacks)
/// │       ├── checked-out-elsewhere (an explicitly preserved ref another worktree had checked out)
/// │       ├── worktree (the linked worktree that had the ref checked out)
/// │       └── switched-to (the branch the operation gave that worktree instead)
/// ├── conflicts/…
/// ├── head-after/… (the tree of `HEAD` as the operation left it, there when worktree-after is)
/// ├── index/
/// ├── index-conflicts/…
/// ├── target_tree/…
/// ├── project_meta.toml
/// ├── branch_order.toml
/// ├── virtual_branches
/// │   └── [branch-id]
/// │       ├── commit-message.txt
/// │       └── tree (subtree)
/// │   └── [branch-id]
/// │       ├── commit-message.txt
/// │       └── tree (subtree)
/// ├── virtual_branches.toml
/// ├── worktree/…
/// └── worktree-after/… (the worktree as the operation left it, absent if that isn't known)
/// ```
pub trait OplogExt {
    /// Prepares a snapshot of the current state of the working directory as well as GitButler data.
    /// For ad-hoc checkouts, also preserves local branch refs in the checkout's graph.
    /// Returns a tree hash of the snapshot. The snapshot is not discoverable until it is committed with [`commit_snapshot`](Self::commit_snapshot())
    fn prepare_snapshot(&self, perm: &RepoShared) -> Result<gix::ObjectId>;

    /// Like [`prepare_snapshot`](Self::prepare_snapshot), additionally preserving `ref_names`.
    /// If another worktree has one of them checked out, restoring moves it there too and leaves
    /// that worktree's files alone.
    fn prepare_snapshot_with_refs(
        &self,
        ref_names: &[&gix::refs::FullNameRef],
        perm: &RepoShared,
    ) -> Result<gix::ObjectId>;

    /// Commits the snapshot tree that is created with the [`prepare_snapshot`](Self::prepare_snapshot) method,
    /// which yielded the `snapshot_tree_id` for the entire snapshot state.
    /// Use `details` to provide metadata about the snapshot.
    ///
    /// Outside ad-hoc checkouts, branches that other worktrees have checked out and that still
    /// point where the snapshot recorded them are left out, as are those a pull rebased: restoring
    /// it leaves them alone. A snapshot committed right after it was prepared records none of them.
    ///
    /// It also records the worktree as it is now, which undo takes as what the operation left
    /// behind: call this once the operation has written its files.
    ///
    /// Committing it makes the snapshot discoverable in [`snapshots_iter`](Self::snapshots_iter) as well as
    /// restorable with [`restore_snapshot`](Self::restore_snapshot).
    ///
    /// Returns `Some(snapshot_commit_id)` if it was created or `None` if nothing changed between the previous oplog
    /// commit and the current one (after comparing trees).
    fn commit_snapshot(
        &self,
        snapshot_tree_id: gix::ObjectId,
        details: SnapshotDetails,
        perm: &mut RepoExclusive,
    ) -> Result<gix::ObjectId>;

    /// Creates a snapshot of the current state of the working directory as well as GitButler data.
    /// This is a convenience method that combines [`prepare_snapshot`](Self::prepare_snapshot) and
    /// [`commit_snapshot`](Self::commit_snapshot).
    ///
    /// Returns `Some(snapshot_commit_id)` if it was created or `None` if nothing changed between the previous oplog
    /// commit and the current one (after comparing trees).
    ///
    /// Note that errors in snapshot creation is typically ignored, so we want to learn about them.
    fn create_snapshot(
        &self,
        details: SnapshotDetails,
        perm: &mut RepoExclusive,
    ) -> Result<gix::ObjectId>;

    /// Returns an iterator over snapshots, with the most recent snapshot first.
    ///
    /// Use `oplog_commit_id` if the traversal root for snapshot discovery should be the specified
    /// commit, which is usually obtained from a previous iteration. The iterator starts after the
    /// provided `oplog_commit_id`, making it useful as a pagination cursor.
    ///
    /// An alternative way of retrieving the snapshots would be to manually inspect the oplog head
    /// using `git log <oplog_head>` available in `.git/gitbutler/operations-log.toml`.
    ///
    /// If there are no snapshots, an empty iterator is returned.
    fn snapshots_iter(
        &self,
        oplog_commit_id: Option<gix::ObjectId>,
        exclude_kind: Vec<OperationKind>,
        include_kind: Option<Vec<OperationKind>>,
    ) -> Result<impl Iterator<Item = Result<Snapshot>>>;

    /// Reverts to a previous state of the working directory, virtual branches and commits.
    /// The provided `snapshot_commit_id` must refer to a valid snapshot commit, as returned by [`create_snapshot`](Self::create_snapshot).
    /// Upon success, a new snapshot is created representing the state right before this call.
    ///
    /// This will restore the following:
    ///  - The state of the working directory is checked out from the subtree `worktree` in the snapshot.
    ///    Undo and redo keep what was written since the operation, or fail if that's in the way.
    ///  - The state of virtual branches is restored from the blob `virtual_branches.toml` in the snapshot.
    ///  - The state of conflicts (.git/base_merge_parent and .git/conflicts) is restored from the subtree `conflicts` in the snapshot (if not present, existing files are deleted).
    ///
    /// Returns the sha of the created revert snapshot commit or None if snapshots are disabled.
    fn restore_snapshot(
        &self,
        snapshot_commit_id: gix::ObjectId,
        restore_kind: RestoreKind,
        guard: &mut RepoExclusive,
    ) -> Result<gix::ObjectId>;

    /// Returns the diff showing what this snapshot's operation changed.
    ///
    /// When `child_id` is provided, it is used as the "after" state directly,
    /// avoiding an O(n) walk from the oplog head to find it.
    fn snapshot_diff(
        &self,
        sha: gix::ObjectId,
        child_id: Option<gix::ObjectId>,
    ) -> Result<Vec<TreeChange>>;

    fn get_snapshot(&self, sha: gix::ObjectId) -> Result<Snapshot>;

    fn oplog_head(&self) -> Result<Option<gix::ObjectId>>;
}

impl OplogExt for Context {
    fn prepare_snapshot(&self, perm: &RepoShared) -> Result<gix::ObjectId> {
        prepare_snapshot(self, perm)
    }

    fn prepare_snapshot_with_refs(
        &self,
        ref_names: &[&gix::refs::FullNameRef],
        perm: &RepoShared,
    ) -> Result<gix::ObjectId> {
        prepare_snapshot_with_target_and_refs(self, perm, ref_names, ref_names)
            .map(|snapshot| snapshot.tree_id)
    }

    fn commit_snapshot(
        &self,
        snapshot_tree_id: gix::ObjectId,
        details: SnapshotDetails,
        perm: &mut RepoExclusive,
    ) -> Result<gix::ObjectId> {
        let repo = self.repo.get()?;
        let (_, _, _, target) = snapshot_metadata(&repo.find_tree(snapshot_tree_id)?, &repo)?;
        let snapshot_tree_id = with_worktree_after(self, snapshot_tree_id, details.operation);
        commit_snapshot(self, &repo, snapshot_tree_id, details, perm, target)
    }

    #[instrument(skip(self, details, perm), err(Debug))]
    fn create_snapshot(
        &self,
        details: SnapshotDetails,
        perm: &mut RepoExclusive,
    ) -> Result<gix::ObjectId> {
        let PreparedSnapshot {
            tree_id,
            target_base_oid,
        } = prepare_snapshot_with_target(self, perm.read_permission())?;
        let repo = self.repo.get()?;
        commit_snapshot(self, &repo, tree_id, details, perm, target_base_oid)
    }

    #[instrument(skip(self), err(Debug))]
    fn get_snapshot(&self, sha: gix::ObjectId) -> Result<Snapshot> {
        let repo = self.repo.get()?;
        let commit = repo.find_commit(sha)?;
        let details = commit
            .message_raw()?
            .to_str()
            .ok()
            .and_then(|msg| SnapshotDetails::from_str(msg).ok())
            .ok_or(anyhow!("Commit is not a snapshot"))?;

        let snapshot = Snapshot {
            commit_id: sha,
            created_at: commit.time()?,
            details: Some(details),
        };
        Ok(snapshot)
    }

    #[instrument(skip(self), err(Debug))]
    fn snapshots_iter(
        &self,
        oplog_commit_id: Option<gix::ObjectId>,
        exclude_kind: Vec<OperationKind>,
        include_kind: Option<Vec<OperationKind>>,
    ) -> Result<impl Iterator<Item = Result<Snapshot>>> {
        let repo = self.repo.get()?.clone();
        let next_commit_id = match oplog_commit_id {
            Some(id) => Some(id),
            None => {
                let oplog_state = OplogHandle::new(&self.project_data_dir());
                oplog_state.oplog_head()?
            }
        };

        Ok(SnapshotIter {
            repo,
            next_commit_id,
            skip_initial_commit: oplog_commit_id.is_some(),
            exclude_kind,
            include_kind,
        })
    }

    fn restore_snapshot(
        &self,
        snapshot_commit_id: gix::ObjectId,
        restore_kind: RestoreKind,
        guard: &mut RepoExclusive,
    ) -> Result<gix::ObjectId> {
        // let mut guard = self.exclusive_worktree_access();
        restore_snapshot(self, snapshot_commit_id, restore_kind, guard)
    }

    fn snapshot_diff(
        &self,
        sha: gix::ObjectId,
        child_id: Option<gix::ObjectId>,
    ) -> Result<Vec<TreeChange>> {
        let repo = self.clone_repo_for_merging()?;

        // Each snapshot captures the state BEFORE its operation, so to show what
        // the operation changed we need to diff this snapshot (before) against the
        // next snapshot (after the operation ran). The next snapshot is the child
        // commit — the one whose parent is `sha`.
        let before_tree_id = tree_from_applied_vbranches(&repo, sha)?;

        let resolved_child = match child_id {
            Some(id) => Some(id),
            None => find_oplog_child(&repo, self, sha)?,
        };
        let after_tree_id = match resolved_child {
            Some(child_id) => tree_from_applied_vbranches(&repo, child_id)?,
            None => {
                // This is the oplog head (most recent snapshot). The operation has
                // completed but no subsequent snapshot exists yet, so diff against what's
                // checked out now: a branch checked out on its own, or else the workspace
                // commit, which a commit being edited goes back to.
                let own_branch = repo
                    .head_name()?
                    .filter(|name| !is_gitbutler_branch(name.as_ref()));
                let commit = match own_branch {
                    Some(_) => repo.head_commit()?,
                    None => {
                        let workspace_ref: &gix::refs::FullNameRef =
                            WORKSPACE_REF_NAME.try_into()?;
                        repo.find_reference(workspace_ref)?.peel_to_commit()?
                    }
                };
                commit.tree_id()?.detach()
            }
        };

        tree_changes(&repo, Some(before_tree_id), after_tree_id)
    }

    fn oplog_head(&self) -> Result<Option<gix::ObjectId>> {
        let oplog_state = OplogHandle::new(&self.project_data_dir());
        oplog_state.oplog_head()
    }
}

fn get_v3_workdir_tree(tree: gix::Tree) -> Result<Option<ObjectId>, anyhow::Error> {
    let worktree_entry = tree
        .lookup_entry_by_path("worktree")?
        .map(|entry| entry.id().detach());
    Ok(worktree_entry)
}

/// Get a tree of the working dir (applied branches merged)
fn get_workdir_tree(
    wd_trees_cache: Option<&mut HashMap<gix::ObjectId, gix::ObjectId>>,
    commit_id: impl Into<gix::ObjectId>,
    repo: &gix::Repository,
) -> Result<ObjectId, anyhow::Error> {
    let snapshot_commit = repo.find_commit(commit_id.into())?;
    let details = snapshot_commit
        .message_raw()?
        .to_str()
        .ok()
        .and_then(|msg| SnapshotDetails::from_str(msg).ok());
    // In version 3 snapshots, the worktree is stored directly in the snapshot tree
    if let Some(details) = details
        && details.version == Version(3)
    {
        let worktree_id = get_v3_workdir_tree(snapshot_commit.tree()?)?.context(format!(
            "no entry at 'worktree' on sha {:?}, version: {:?}",
            snapshot_commit.id(),
            details.version,
        ))?;
        return Ok(worktree_id);
    }
    match wd_trees_cache {
        Some(cache) => {
            if let Entry::Vacant(entry) = cache.entry(snapshot_commit.id)
                && let Ok(tree_id) = tree_from_applied_vbranches(repo, snapshot_commit.id)
            {
                entry.insert(tree_id);
            }
            cache.get(&snapshot_commit.id).copied().ok_or_else(|| {
                anyhow!("Could not get a tree of all applied virtual branches merged")
            })
        }
        None => tree_from_applied_vbranches(repo, snapshot_commit.id),
    }
}

struct IndexTrees {
    index: gix::ObjectId,
    conflicts: Option<gix::ObjectId>,
}

fn write_index_trees(ctx: &Context) -> Result<IndexTrees> {
    let repo = ctx.repo.get()?;
    let index = repo.index_or_empty()?;
    // The detached editor writes trees without checking that each entry's blob exists
    // locally, which it may not, e.g. for unfetched files in a partial clone with a
    // sparse checkout.
    let mut tree = repo.empty_tree().edit()?.detach();
    let mut conflicts = repo.empty_tree().edit()?.detach();
    let mut has_conflicts = false;
    for entry in index.entries() {
        let stage = entry.stage();
        let mode = entry.mode.to_tree_entry_mode().with_context(|| {
            format!(
                "index entry {} has no tree representation",
                entry.path(&index)
            )
        })?;
        if stage != Stage::Unconflicted {
            has_conflicts = true;
            let mut conflict_path = Vec::with_capacity(entry.path(&index).len() + 2);
            conflict_path.push(b'0' + stage as u8);
            conflict_path.push(b'/');
            conflict_path.extend_from_slice(entry.path(&index));
            conflicts.upsert(
                conflict_path.as_bstr().split_str("/"),
                mode.kind(),
                entry.id,
            )?;
        }
        // Unmerged entries (e.g. a conflict in an uncommitted file left by a workspace
        // update) cannot be represented in a tree. Keep the side with the local changes
        // ('ours', stage 2, absent when locally deleted); the worktree file with conflict
        // markers is captured in the snapshot's `worktree` tree.
        if !matches!(stage, Stage::Unconflicted | Stage::Ours) {
            continue;
        }
        tree.upsert(entry.path(&index).split_str("/"), mode.kind(), entry.id)?;
    }
    Ok(IndexTrees {
        index: tree.write(|tree| repo.write_object(tree).map(|id| id.detach()))?,
        conflicts: has_conflicts
            .then(|| conflicts.write(|tree| repo.write_object(tree).map(|id| id.detach())))
            .transpose()?,
    })
}

/// Write the index from `tree_id`, keeping the stat of entries that are unchanged from
/// `previous`, like `git reset` does. Without it, every later status would read and hash
/// every tracked file to learn that it didn't change.
fn reset_index_to_tree(
    ctx: &Context,
    tree_id: gix::ObjectId,
    conflicts_tree_id: Option<gix::ObjectId>,
    previous: &gix::index::State,
) -> Result<()> {
    let repo = ctx.repo.get()?;
    let tree = repo.find_tree(tree_id)?;
    let mut index = repo.index_from_tree(&tree.id())?;
    let stat_options = repo.stat_options()?;
    for (entry, path) in index.entries_mut_with_paths() {
        let Some(prev) = previous
            .entry_by_path_and_stage(path, Stage::Unconflicted)
            .filter(|prev| prev.id == entry.id && prev.mode == entry.mode)
        else {
            continue;
        };
        // A sparse checkout's files outside it stay marked, or they'd show as deleted.
        if prev.flags.contains(Flags::SKIP_WORKTREE) {
            entry.flags |= Flags::EXTENDED | Flags::SKIP_WORKTREE;
        }
        if !prev.stat.is_racy(previous.timestamp(), stat_options) {
            entry.stat = prev.stat;
        }
    }
    if let Some(conflicts_tree_id) = conflicts_tree_id {
        restore_index_conflicts(&mut index, repo.find_tree(conflicts_tree_id)?.id())?;
    }
    index.write(
        Default::default(),
        repo.refs.shared_repository_permissions,
        repo.fsync_settings()
            .method_for(gix::config::fsync::Components::INDEX),
    )?;
    // Keep the legacy libgit2 handle in sync with the index written through gix.
    #[expect(deprecated, reason = "index cache compatibility boundary")]
    ctx.git2_repo.get()?.index()?.read(true)?;
    Ok(())
}

#[expect(clippy::indexing_slicing)]
fn restore_index_conflicts(index: &mut gix::index::State, conflict_tree: gix::Id) -> Result<()> {
    let conflict_tree = conflict_tree.object()?.try_into_tree()?;
    let mut recorder = gix::traverse::tree::Recorder::default();
    conflict_tree.traverse().depthfirst(&mut recorder)?;

    let mut to_remove = BTreeSet::new();
    for record in &recorder.records {
        if record.mode.is_tree() {
            continue;
        }
        let path = &record.filepath;
        let slash = path
            .find_byte(b'/')
            .context("BUG: expecting <stage>/<path>")?;
        let stage = match &path[..slash] {
            b"1" => Stage::Base,
            b"2" => Stage::Ours,
            b"3" => Stage::Theirs,
            stage => bail!("Invalid conflict stage '{}'", stage.as_bstr()),
        };
        let path = path[slash + 1..].as_bstr();

        index.dangerously_push_entry(
            Default::default(),
            record.oid,
            Flags::from_stage(stage),
            record.mode.into(),
            path,
        );
        to_remove.insert(path);
    }
    index.remove_entries(|_idx, path, entry| {
        entry.flags.stage() == Stage::Unconflicted && to_remove.contains(path)
    });
    index.sort_entries();
    Ok(())
}

pub fn prepare_snapshot(ctx: &Context, shared_access: &RepoShared) -> Result<gix::ObjectId> {
    prepare_snapshot_with_target(ctx, shared_access).map(|prepared| prepared.tree_id)
}

struct PreparedSnapshot {
    tree_id: gix::ObjectId,
    target_base_oid: gix::ObjectId,
}

/// Whether `name` is a branch GitButler checks out itself: its workspace, or the branch a
/// commit being edited is checked out on.
fn is_gitbutler_branch(name: &gix::refs::FullNameRef) -> bool {
    name.as_bstr().starts_with(b"refs/heads/gitbutler/")
}

/// The branch checkout to restore from a snapshot.
///
/// Snapshots created outside the managed workspace branch store this explicitly. Managed workspace
/// snapshots derive it from their stored workspace commit instead, while legacy snapshots may have
/// neither form of checkout identity.
struct SnapshotCheckout {
    /// The local branch checked out when the snapshot was created.
    ref_name: gix::refs::FullName,
    /// The commit `ref_name` pointed to when the snapshot was created.
    commit_id: gix::ObjectId,
}

struct SnapshotReference {
    ref_name: gix::refs::FullName,
    target: Option<gix::ObjectId>,
    /// The tree with the commits of `target` that the target branch lacks. Older snapshots
    /// don't have it.
    commits: Option<gix::ObjectId>,
    /// Another worktree had `ref_name` checked out, so restoring may move it there.
    checked_out_elsewhere: bool,
    /// The name of the linked worktree that had `ref_name` checked out.
    worktree: Option<BString>,
    /// The branch the operation gave `worktree` instead. Only committed snapshots have it.
    switched_to: Option<gix::refs::FullName>,
}

/// Restoring a snapshot would have to move a branch that other worktrees have checked out. Their
/// files stay as they are, because another agent may be working on them.
#[derive(Debug)]
pub struct BranchInOtherWorktree {
    /// The branch that restoring would have to move.
    pub branch: gix::refs::FullName,
    /// Where restoring would move `branch` to, or `None` if it didn't exist in the snapshot.
    pub restored_tip: Option<gix::ObjectId>,
    /// The worktrees that have `branch` checked out.
    pub dirs: Vec<PathBuf>,
}

impl std::fmt::Display for BranchInOtherWorktree {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Cannot restore branch '{}' because it is checked out in worktrees: {:?}",
            self.branch.shorten(),
            self.dirs
        )
    }
}

impl std::error::Error for BranchInOtherWorktree {}

/// The operation to undo gave a linked worktree another branch. Restoring leaves the worktree
/// alone, so it would keep that branch while the operation is reported as undone.
#[derive(Debug)]
pub struct OtherWorktreeSwitched {
    /// The checkout of the worktree.
    pub dir: PathBuf,
    /// The branch it had checked out in the snapshot.
    pub before: gix::refs::FullName,
    /// The branch it has checked out now.
    pub now: gix::refs::FullName,
}

impl std::fmt::Display for OtherWorktreeSwitched {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Cannot restore this snapshot because worktree {:?} had '{}' checked out and now has '{}'",
            self.dir,
            self.before.shorten(),
            self.now.shorten()
        )
    }
}

impl std::error::Error for OtherWorktreeSwitched {}

/// The linked worktree that had `reference` checked out, if it has another branch now while
/// `reference` is where it was, so that switching it back doesn't get in the way of restoring.
fn switched_worktree(
    reference: &SnapshotReference,
    repo: &gix::Repository,
) -> Result<Option<OtherWorktreeSwitched>> {
    let Some(name) = &reference.worktree else {
        return Ok(None);
    };
    let current = repo.try_find_reference(reference.ref_name.as_ref())?;
    if current.and_then(|current| current.target().try_id().map(ToOwned::to_owned))
        != reference.target
    {
        return Ok(None);
    }
    let now = but_db::worktrees::worktree_head(repo, name.as_bstr())?
        .and_then(|head| head.ref_name)
        .filter(|now| *now != reference.ref_name);
    let dir = repo
        .worktree_proxy_by_id(name.as_bstr())?
        .and_then(|worktree| worktree.base().ok())
        .filter(|dir| dir.is_dir());
    Ok(now.zip(dir).map(|(now, dir)| OtherWorktreeSwitched {
        dir,
        before: reference.ref_name.clone(),
        now,
    }))
}

/// The worktrees other than `repo`'s own that have `reference` checked out.
fn other_worktree_dirs(
    worktrees: &but_core::branch::SafeDelete,
    reference: &gix::Reference<'_>,
    repo: &gix::Repository,
) -> Vec<PathBuf> {
    worktrees
        .worktree_dirs_with_ref(reference)
        .into_iter()
        .flatten()
        .filter(|dir| Some(dir.as_path()) != repo.workdir())
        .cloned()
        .collect()
}

fn snapshot_references(
    snapshot_tree: &gix::Tree<'_>,
    repo: &gix::Repository,
) -> Result<Vec<SnapshotReference>> {
    let mut references = Vec::new();
    // Older snapshots stored just one additional reference.
    if let Some(entry) = snapshot_tree.lookup_entry_by_path("additional-ref")? {
        references.push(snapshot_reference(&repo.find_tree(entry.id())?, repo)?);
    }
    if let Some(entry) = snapshot_tree.lookup_entry_by_path("additional-refs")? {
        for entry in repo.find_tree(entry.id())?.iter() {
            references.push(snapshot_reference(&repo.find_tree(entry?.id())?, repo)?);
        }
    }
    Ok(references)
}

fn snapshot_reference(
    reference_tree: &gix::Tree<'_>,
    repo: &gix::Repository,
) -> Result<SnapshotReference> {
    let name_entry = reference_tree
        .lookup_entry_by_path("name")?
        .context("snapshot additional ref has no name")?;
    let name_blob = repo.find_blob(name_entry.id())?;
    let ref_name = gix::refs::FullName::try_from(name_blob.data.as_bstr())
        .context("snapshot additional ref is invalid")?;
    if ref_name.category() != Some(gix::refs::Category::LocalBranch) {
        bail!("snapshot additional ref is not a local branch");
    }
    let target = reference_tree
        .lookup_entry_by_path("target")?
        .map(|entry| {
            let blob = repo.find_blob(entry.id())?;
            gix::ObjectId::from_hex(&blob.data).context("snapshot additional ref target is invalid")
        })
        .transpose()?;
    if target.is_some_and(|target| target.is_null()) {
        bail!("snapshot additional ref target is null");
    }
    let commits = reference_tree
        .lookup_entry_by_path("commits")?
        .map(|entry| entry.id().detach());
    let checked_out_elsewhere = reference_tree
        .lookup_entry_by_path("checked-out-elsewhere")?
        .is_some();
    let read_name = |path: &str| -> Result<Option<BString>> {
        reference_tree
            .lookup_entry_by_path(path)?
            .map(|entry| Ok(repo.find_blob(entry.id())?.data.as_bstr().to_owned()))
            .transpose()
    };
    let worktree = read_name("worktree")?;
    let switched_to = read_name("switched-to")?
        .map(gix::refs::FullName::try_from)
        .transpose()?;
    Ok(SnapshotReference {
        ref_name,
        target,
        commits,
        checked_out_elsewhere,
        worktree,
        switched_to,
    })
}

fn snapshot_checkout(
    snapshot_tree: &gix::Tree<'_>,
    repo: &gix::Repository,
) -> Result<Option<SnapshotCheckout>> {
    let Some(ref_entry) = snapshot_tree.lookup_entry_by_path("checkout/ref")? else {
        return Ok(None);
    };
    let commit_entry = snapshot_tree
        .lookup_entry_by_path("checkout/commit")?
        .context("snapshot checkout ref has no commit")?;
    let ref_blob = repo
        .find_blob(ref_entry.id())
        .context("failed to read snapshot checkout ref")?;
    let ref_name = gix::refs::FullName::try_from(ref_blob.data.as_bstr())
        .context("snapshot checkout ref is invalid")?;
    if ref_name.category() != Some(gix::refs::Category::LocalBranch) {
        bail!("snapshot checkout ref is not a local branch");
    }
    let commit_blob = repo
        .find_blob(commit_entry.id())
        .context("failed to read snapshot checkout commit")?;
    let commit_id = gix::ObjectId::from_hex(&commit_blob.data)
        .context("snapshot checkout commit is invalid")?;
    if commit_id.is_null() {
        bail!("snapshot checkout commit is null");
    }
    Ok(Some(SnapshotCheckout {
        ref_name,
        commit_id,
    }))
}

fn snapshot_metadata(
    snapshot_tree: &gix::Tree<'_>,
    repo: &gix::Repository,
) -> Result<(
    ProjectMeta,
    VirtualBranches,
    Option<but_db::BranchOrderSnapshot>,
    gix::ObjectId,
)> {
    let vb_toml_entry = snapshot_tree
        .lookup_entry_by_path("virtual_branches.toml")?
        .context("failed to get virtual_branches.toml blob")?;
    let vb_toml_blob = repo
        .find_blob(vb_toml_entry.id())
        .context("failed to convert virtual_branches.toml tree entry to blob")?;
    let SnapshotVirtualBranches {
        default_target,
        virtual_branches,
    } = toml::from_str(
        from_utf8(&vb_toml_blob.data).context("virtual_branches.toml is not UTF-8")?,
    )
    .context("failed to parse virtual_branches.toml")?;

    let (project_meta, resolved_target_commit_id) = match snapshot_tree
        .lookup_entry_by_path(PROJECT_META_FILE)?
    {
        Some(entry) => {
            let blob = repo
                .find_blob(entry.id())
                .context("failed to convert project_meta.toml tree entry to blob")?;
            let stored: SnapshotProjectMeta =
                toml::from_str(from_utf8(&blob.data).context("project_meta.toml is not UTF-8")?)
                    .context("failed to parse project_meta.toml")?;
            stored.try_into_project_meta(repo)?
        }
        None => {
            let target = default_target
                .as_ref()
                .context("snapshot has neither project_meta.toml nor a legacy default target")?;
            let remote_target: gix::refs::FullName = format!(
                "refs/remotes/{remote}/{branch}",
                remote = target.remote_name,
                branch = target.branch_name
            )
            .try_into()?;
            let target_commit_id = gix::ObjectId::from_str(&target.sha)
                .context("invalid legacy default target sha")?;
            (
                ProjectMeta {
                    target_ref: Some(but_core::ref_metadata::resolve_local_target(
                        remote_target.as_ref(),
                        repo,
                    )?),
                    target_commit_id: Some(target_commit_id),
                    push_remote: target.push_remote_name.clone(),
                },
                target_commit_id,
            )
        }
    };
    let branch_order = snapshot_tree
        .lookup_entry_by_path(BRANCH_ORDER_FILE)?
        .map(|entry| -> Result<_> {
            let blob = repo
                .find_blob(entry.id())
                .context("failed to convert branch_order.toml tree entry to blob")?;
            let snapshot: but_db::BranchOrderSnapshot =
                toml::from_str(from_utf8(&blob.data).context("branch_order.toml is not UTF-8")?)
                    .context("failed to parse branch_order.toml")?;
            snapshot
                .validate()
                .map_err(anyhow::Error::msg)
                .context("invalid branch_order.toml")?;
            Ok(snapshot)
        })
        .transpose()?;
    Ok((
        project_meta,
        virtual_branches,
        branch_order,
        resolved_target_commit_id,
    ))
}

mod legacy_virtual_branches {
    use anyhow::{Result, bail};
    use but_meta::virtual_branches_legacy_types::{Stack, StackBranch, VirtualBranches};

    pub(super) fn in_workspace_stacks(
        virtual_branches: &VirtualBranches,
    ) -> impl Iterator<Item = &Stack> {
        virtual_branches
            .branches
            .values()
            .filter(|stack| stack.in_workspace)
    }

    pub(super) fn in_workspace_stacks_mut(
        virtual_branches: &mut VirtualBranches,
    ) -> impl Iterator<Item = &mut Stack> {
        virtual_branches
            .branches
            .values_mut()
            .filter(|stack| stack.in_workspace)
    }

    pub(super) fn stack_head_oid(
        stack: &Stack,
        default_target_oid: gix::ObjectId,
        repo: &gix::Repository,
    ) -> Result<gix::ObjectId> {
        if let Some(branch) = stack.heads.last() {
            branch_head_oid(branch, repo)
        } else {
            Ok(default_target_oid)
        }
    }

    pub(super) fn sync_stack_heads_from_refs(stack: &mut Stack, repo: &gix::Repository) -> bool {
        let mut changed = false;
        for head in &mut stack.heads {
            changed |= sync_branch_head_from_ref(head, repo).unwrap_or(false);
        }
        changed
    }

    fn branch_head_oid(branch: &StackBranch, repo: &gix::Repository) -> Result<gix::ObjectId> {
        let Some(mut reference) = repo.try_find_reference(&branch.name)? else {
            bail!("branch '{}' no longer exists", branch.name);
        };
        Ok(reference.peel_to_commit()?.id)
    }

    pub(super) fn set_reference_to_stored_head(
        branch: &StackBranch,
        repo: &gix::Repository,
    ) -> Result<()> {
        repo.reference(
            qualified_reference_name(&branch.name),
            branch.head,
            gix::refs::transaction::PreviousValue::Any,
            "GitButler reference",
        )?;
        Ok(())
    }

    fn sync_branch_head_from_ref(branch: &mut StackBranch, repo: &gix::Repository) -> Result<bool> {
        let oid_from_ref = branch_head_oid(branch, repo)?;
        if oid_from_ref != branch.head {
            branch.head = oid_from_ref;
            Ok(true)
        } else {
            Ok(false)
        }
    }

    fn qualified_reference_name(name: &str) -> String {
        format!("refs/heads/{}", name.trim_matches('/'))
    }
}

fn prepare_snapshot_with_target(
    ctx: &Context,
    shared_access: &RepoShared,
) -> Result<PreparedSnapshot> {
    prepare_snapshot_with_target_and_refs(ctx, shared_access, &[], &[])
}

/// Like [`prepare_snapshot_with_target`], additionally preserving `explicit_refs`. Those of
/// `movable_elsewhere` that another worktree has checked out are marked, so restoring may
/// move them there.
fn prepare_snapshot_with_target_and_refs(
    ctx: &Context,
    shared_access: &RepoShared,
    explicit_refs: &[&gix::refs::FullNameRef],
    movable_elsewhere: &[&gix::refs::FullNameRef],
) -> Result<PreparedSnapshot> {
    let repo = ctx.repo.get()?;
    let empty_tree_id = repo.empty_tree().id;
    let workspace_ref: &gix::refs::FullNameRef = WORKSPACE_REF_NAME.try_into()?;
    let workspace_ref_exists = repo.try_find_reference(workspace_ref)?.is_some();

    // Grab the target once so every representation in this snapshot agrees.
    let project_meta = ctx.project_meta()?;
    let default_target_commit_id = project_meta.resolve_target_commit(&repo)?;
    let target_tree_id = repo
        .find_commit(default_target_commit_id)?
        .tree_id()?
        .detach();

    let conflicts_tree_id = write_conflicts_tree(&repo)?;

    let mut graph = repo.revision_graph()?;

    let index_trees = write_index_trees(ctx)?;

    let mut snapshot_tree = repo.empty_tree().edit()?;
    snapshot_tree.upsert("index", EntryKind::Tree, index_trees.index)?;
    if let Some(conflicts) = index_trees.conflicts {
        snapshot_tree.upsert("index-conflicts", EntryKind::Tree, conflicts)?;
    }
    snapshot_tree.upsert("target_tree", EntryKind::Tree, target_tree_id)?;
    snapshot_tree.upsert("conflicts", EntryKind::Tree, conflicts_tree_id)?;
    snapshot_tree.upsert("virtual_branches", EntryKind::Tree, empty_tree_id)?;
    let project_meta_blob = repo.write_blob(toml::to_string(&SnapshotProjectMeta::new(
        &project_meta,
        default_target_commit_id,
    )?)?)?;
    snapshot_tree.upsert(PROJECT_META_FILE, EntryKind::Blob, project_meta_blob)?;
    let branch_order = ctx.db.get_cache()?.branch_order().get_snapshot()?;
    let branch_order_blob = repo.write_blob(toml::to_string(&branch_order)?.as_bytes())?;
    snapshot_tree.upsert(BRANCH_ORDER_FILE, EntryKind::Blob, branch_order_blob)?;

    let mut additional_refs: BTreeSet<_> = explicit_refs
        .iter()
        .map(|name| (*name).to_owned())
        .collect();
    let mut head = repo.head()?;
    let head_is_ad_hoc = head
        .referent_name()
        .is_some_and(|name| name.as_bstr() != WORKSPACE_REF_NAME);
    let head_is_workspace_ref = head
        .referent_name()
        .is_some_and(|name| name.as_bstr() == WORKSPACE_REF_NAME);
    if let Some(head_ref) = head
        .referent_name()
        .filter(|head_ref| head_ref.as_bstr() != WORKSPACE_REF_NAME)
        .map(ToOwned::to_owned)
    {
        let head_commit = head.peel_to_commit()?.id;
        snapshot_tree.upsert(
            "checkout/ref",
            EntryKind::Blob,
            repo.write_blob(head_ref.as_bstr())?,
        )?;
        snapshot_tree.upsert(
            "checkout/commit",
            EntryKind::Blob,
            repo.write_blob(head_commit.to_string().as_bytes())?,
        )?;
    }

    let mut worktree_names = HashMap::new();
    let vb_content = {
        let cached_ws;
        let workspace_ref_ws;
        let ws = if head_is_workspace_ref || !workspace_ref_exists {
            cached_ws = ctx.workspace_and_db_with_perm(shared_access)?.1;
            &*cached_ws
        } else {
            workspace_ref_ws = ctx.workspace_from_ref_uncached(workspace_ref, shared_access)?;
            &workspace_ref_ws
        };
        if head_is_ad_hoc {
            // Ad-hoc refs aren't represented by applied legacy stacks. Capture both
            // named segments and refs on commits, just as the graph editor does.
            // Reuse the graph above unless it describes a separate managed workspace.
            let head_workspace = workspace_ref_exists
                .then(|| {
                    ctx.workspace_and_db_with_perm(shared_access)
                        .map(|(_, ws, _)| ws)
                })
                .transpose()?;
            let graph = &head_workspace.as_deref().unwrap_or(ws).graph;
            for id in graph.segments() {
                let segment = &graph[id];
                for name in segment.ref_name().into_iter().chain(
                    segment
                        .commits
                        .iter()
                        .flat_map(|commit| commit.ref_name_iter().map(|name| name.as_ref())),
                ) {
                    if name.category() == Some(gix::refs::Category::LocalBranch)
                        && name.as_bstr() != WORKSPACE_REF_NAME
                    {
                        additional_refs.insert(name.to_owned());
                    }
                }
            }
        } else {
            // Applied stacks don't cover the branches of linked worktrees. Committing the snapshot
            // drops those the operation didn't move, so restoring refuses because of the others.
            worktree_names = ws
                .worktrees
                .iter()
                .filter_map(|worktree| Some((worktree.ref_name.clone()?, worktree.name.clone())))
                .filter(|(name, _)| name.category() == Some(gix::refs::Category::LocalBranch))
                .collect();
            additional_refs.extend(worktree_names.keys().cloned());
        }
        // Open this read-only so there is no write-back, there should be no side-effects when
        // preparing a snapshot.
        let mut legacy_meta =
            but_meta::VirtualBranchesMetadata::from_path_read_only(ctx.project_data_dir())?;
        // Overlay *projected* workspace metadata onto the legacy snapshot format.
        // We want the metadata to represent what's actually there.
        if let Some(workspace_meta) = ws.metadata_from_projection()? {
            let workspace_ref = ws
                .ref_name()
                .context("workspace metadata requires a workspace reference")?;
            let mut handle = legacy_meta.workspace(workspace_ref)?;
            *handle = workspace_meta;
            legacy_meta.set_workspace(&handle)?;
        } else {
            for stack in legacy_virtual_branches::in_workspace_stacks_mut(legacy_meta.data_mut()) {
                stack.in_workspace = false;
            }
        }
        for stack in legacy_virtual_branches::in_workspace_stacks_mut(legacy_meta.data_mut()) {
            let stack_head =
                legacy_virtual_branches::stack_head_oid(stack, default_target_commit_id, &repo)?;
            let stack_tree = repo.find_commit(stack_head)?.tree_id()?.detach();
            let stack_id = stack.id.to_string();
            let mut stack_tree_cursor =
                snapshot_tree.cursor_at(format!("virtual_branches/{stack_id}"))?;

            stack_tree_cursor.upsert("tree", EntryKind::Tree, stack_tree)?;

            // Keep the snapshot-local legacy metadata in sync with the references.
            let _ = legacy_virtual_branches::sync_stack_heads_from_refs(stack, &repo);

            upsert_commits(
                &mut stack_tree_cursor,
                &repo,
                commit_ids_excluding_reachable_from_with_graph(
                    &repo,
                    stack_head,
                    default_target_commit_id,
                    &mut graph,
                )?,
            )?;
        }

        toml::to_string(legacy_meta.data())?
    };

    for (index, ref_name) in additional_refs.iter().enumerate() {
        // Only the caller knows that its operation leaves the other worktree's files
        // alone, so refs picked up from the graph aren't marked.
        upsert_additional_ref(
            &mut snapshot_tree,
            index,
            ref_name.as_ref(),
            movable_elsewhere.contains(&ref_name.as_ref()),
            default_target_commit_id,
            &mut graph,
            &repo,
        )?;
        if let Some(worktree) = worktree_names.get(ref_name) {
            snapshot_tree.upsert(
                format!("additional-refs/{index}/worktree"),
                EntryKind::Blob,
                repo.write_blob(worktree.as_slice())?,
            )?;
        }
    }

    let vb_blob_id = repo.write_blob(vb_content.as_bytes())?;
    snapshot_tree.upsert("virtual_branches.toml", EntryKind::Blob, vb_blob_id)?;
    #[expect(deprecated)]
    let worktree = repo.create_wd_tree(AUTO_TRACK_LIMIT_BYTES)?;
    snapshot_tree.upsert("worktree", EntryKind::Tree, worktree)?;

    // Preserve the managed workspace independently of HEAD: when an ad-hoc branch is checked out,
    // restoring its checkout identity must not lose the commit needed to restore the workspace ref.
    if let Some(mut workspace_ref) = repo.try_find_reference(workspace_ref)? {
        let workspace_commit = workspace_ref.peel_to_commit()?;
        let workspace_tree_id = workspace_commit.tree_id()?.detach();
        let workspace_commit_id = workspace_commit.id;
        let commit_data_blob = repo.write_blob(&workspace_commit.data)?;

        snapshot_tree.upsert(
            "virtual_branches/workspace/tree",
            EntryKind::Tree,
            workspace_tree_id,
        )?;
        snapshot_tree.upsert(
            format!("virtual_branches/workspace/commits/{workspace_commit_id}/commit"),
            EntryKind::Blob,
            commit_data_blob,
        )?;
        snapshot_tree.upsert(
            format!("virtual_branches/workspace/commits/{workspace_commit_id}/tree"),
            EntryKind::Tree,
            workspace_tree_id,
        )?;
    }

    Ok(PreparedSnapshot {
        tree_id: snapshot_tree.write()?.detach(),
        target_base_oid: default_target_commit_id,
    })
}

/// Add `ref_names` to the snapshot `snapshot_tree_id`, prepared but not committed yet, as if it
/// had been prepared with them, and return the tree it then has. `repo` must still have them
/// where they were when it was prepared. Names it lists already stay as they are.
pub fn add_snapshot_refs(
    repo: &gix::Repository,
    snapshot_tree_id: gix::ObjectId,
    ref_names: &[gix::refs::FullName],
) -> Result<gix::ObjectId> {
    let snapshot_tree = repo.find_tree(snapshot_tree_id)?;
    let listed: Vec<_> = snapshot_references(&snapshot_tree, repo)?
        .into_iter()
        .map(|reference| reference.ref_name)
        .collect();
    let added: BTreeSet<_> = ref_names
        .iter()
        .filter(|name| !listed.contains(name))
        .collect();
    if added.is_empty() {
        return Ok(snapshot_tree_id);
    }
    let (_, _, _, target) = snapshot_metadata(&snapshot_tree, repo)?;
    let mut graph = repo.revision_graph()?;
    let mut editor = snapshot_tree.edit()?;
    for (index, ref_name) in (listed.len()..).zip(added) {
        upsert_additional_ref(
            &mut editor,
            index,
            ref_name.as_ref(),
            false,
            target,
            &mut graph,
            repo,
        )?;
    }
    Ok(editor.write()?.detach())
}

/// Let undo leave what the operation writes to the worktree where it is, given the snapshot
/// `snapshot_tree_id` prepared for it, and return the tree that then has.
pub fn keep_written_on_undo(
    repo: &gix::Repository,
    snapshot_tree_id: gix::ObjectId,
) -> Result<gix::ObjectId> {
    let snapshot_tree = repo.find_tree(snapshot_tree_id)?;
    let worktree =
        get_v3_workdir_tree(snapshot_tree.clone())?.context("snapshot has no worktree")?;
    let mut editor = snapshot_tree.edit()?;
    editor.upsert("worktree-after", EntryKind::Tree, worktree)?;
    Ok(editor.write()?.detach())
}

/// Write `ref_name` to `additional-refs/{index}` of `snapshot_tree`, with where `repo` has it now,
/// if anywhere, and the commits there that `target` lacks. With `movable_elsewhere`, it's marked
/// if another worktree has it checked out, so restoring may move it there.
fn upsert_additional_ref(
    snapshot_tree: &mut gix::object::tree::Editor<'_>,
    index: usize,
    ref_name: &gix::refs::FullNameRef,
    movable_elsewhere: bool,
    target: gix::ObjectId,
    graph: &mut gix::revwalk::Graph<
        '_,
        '_,
        gix::revision::plumbing::graph::Commit<gix::revision::plumbing::merge_base::Flags>,
    >,
    repo: &gix::Repository,
) -> Result<()> {
    let mut reference_tree = snapshot_tree.cursor_at(format!("additional-refs/{index}"))?;
    reference_tree.upsert(
        "name",
        EntryKind::Blob,
        repo.write_blob(ref_name.as_bstr())?,
    )?;
    let Some(reference) = repo.try_find_reference(ref_name)? else {
        return Ok(());
    };
    let ref_target = reference.id().detach();
    reference_tree.upsert(
        "target",
        EntryKind::Blob,
        repo.write_blob(ref_target.to_string().as_bytes())?,
    )?;
    // `ref_target` is only an id, and the ref may be gone by the time it is restored.
    upsert_commits(
        &mut reference_tree,
        repo,
        commit_ids_excluding_reachable_from_with_graph(repo, ref_target, target, graph)?,
    )?;
    if movable_elsewhere
        && !other_worktree_dirs(&but_core::branch::SafeDelete::new(repo)?, &reference, repo)
            .is_empty()
    {
        reference_tree.upsert(
            "checked-out-elsewhere",
            EntryKind::Blob,
            repo.write_blob(b"")?,
        )?;
    }
    Ok(())
}

/// Keep `commit_ids` in the snapshot as `commits/{id}/commit` and `commits/{id}/tree`, so
/// `git gc` doesn't prune their trees and [`deserialize_commit`] can write the commits back.
fn upsert_commits(
    cursor: &mut gix::object::tree::editor::Cursor<'_, '_>,
    repo: &gix::Repository,
    commit_ids: Vec<gix::ObjectId>,
) -> Result<()> {
    for commit_id in commit_ids {
        let commit = repo.find_commit(commit_id)?;
        cursor.upsert(
            format!("commits/{commit_id}/commit"),
            EntryKind::Blob,
            repo.write_blob(&commit.data)?,
        )?;
        cursor.upsert(
            format!("commits/{commit_id}/tree"),
            EntryKind::Tree,
            commit.tree_id()?.detach(),
        )?;
    }
    Ok(())
}

fn commit_snapshot(
    ctx: &Context,
    repo: &gix::Repository,
    snapshot_tree_id: gix::ObjectId,
    details: SnapshotDetails,
    _exclusive_access: &mut RepoExclusive,
    target: gix::ObjectId,
) -> Result<gix::ObjectId> {
    let snapshot_tree_id =
        without_worktree_branches_to_leave_alone(repo, snapshot_tree_id, details.operation)?;

    let project_data_dir = ctx.project_data_dir();
    let oplog_state = OplogHandle::new(&project_data_dir);
    let oplog_head_commit = oplog_state
        .oplog_head()?
        .and_then(|head_id| repo.find_commit(head_id).ok());

    let committer = signature_gix(SignaturePurpose::Committer);
    let author = signature_gix(SignaturePurpose::Author);
    let parents = oplog_head_commit
        .as_ref()
        .map(|head| vec![head.id])
        .unwrap_or_default();
    // Who made the change, so a client can tell a person's work from an agent's.
    let agent = but_utils::detect_agent::detect().map(|agent| agent.as_str().to_owned());
    let details = details.with_trailers([Trailer::Agent(agent)]);
    let snapshot_commit_id = commit_without_signature_gix(
        repo,
        None,
        author,
        committer,
        details.to_string().as_str().into(),
        snapshot_tree_id,
        &parents,
        None,
    )?;

    oplog_state.set_oplog_head(snapshot_commit_id)?;

    set_reference_to_oplog(repo.git_dir(), ReflogCommits::new(ctx, target)?)?;

    Ok(snapshot_commit_id)
}

/// Drop the branches that other worktrees have checked out from `snapshot_tree_id` if its
/// `operation` didn't move them, so restoring it leaves alone what was committed there since.
/// A pull rebases them but takes no commit off them, so undoing it leaves them rebased.
/// Those whose worktree it gave another branch stay, marked so restoring refuses.
/// An ad-hoc checkout keeps them all, so restoring it refuses whichever operation moved them.
fn without_worktree_branches_to_leave_alone(
    repo: &gix::Repository,
    snapshot_tree_id: gix::ObjectId,
    operation: OperationKind,
) -> Result<gix::ObjectId> {
    let snapshot_tree = repo.find_tree(snapshot_tree_id)?;
    let Some(references) = snapshot_tree.lookup_entry_by_path("additional-refs")? else {
        return Ok(snapshot_tree_id);
    };
    if snapshot_tree
        .lookup_entry_by_path("checkout/ref")?
        .is_some()
    {
        return Ok(snapshot_tree_id);
    }
    let worktrees = but_core::branch::SafeDelete::new(repo)?;
    let mut editor = snapshot_tree.edit()?;
    for entry in repo.find_tree(references.id())?.iter() {
        let entry = entry?;
        let reference = snapshot_reference(&repo.find_tree(entry.id())?, repo)?;
        // A worktree on a branch just created only got a new name for what it has checked out.
        if operation != OperationKind::CreateBranch
            && let Some(switched) = switched_worktree(&reference, repo)?
        {
            editor.upsert(
                format!("additional-refs/{}/switched-to", entry.filename()),
                EntryKind::Blob,
                repo.write_blob(switched.now.as_bstr())?,
            )?;
            continue;
        }
        let rebased_by_pull =
            operation == OperationKind::MergeUpstream && !reference.checked_out_elsewhere;
        if let Some(current) = repo.try_find_reference(reference.ref_name.as_ref())?
            && (rebased_by_pull
                || current.target().try_id().map(ToOwned::to_owned) == reference.target)
            && !other_worktree_dirs(&worktrees, &current, repo).is_empty()
        {
            editor.remove(format!("additional-refs/{}", entry.filename()))?;
        }
    }
    Ok(editor.write()?.detach())
}

/// Add the worktree and the tree of `HEAD`, as `operation` left them, to the snapshot
/// `snapshot_tree_id` of before it, so undo can tell what was written since. If that fails, undo
/// makes do without.
fn with_worktree_after(
    ctx: &Context,
    snapshot_tree_id: gix::ObjectId,
    operation: OperationKind,
) -> gix::ObjectId {
    // A commit is edited until that is finished, and a landing updates the workspace after its
    // snapshot is committed.
    if matches!(
        operation,
        OperationKind::EnterEditMode | OperationKind::MergeBranch
    ) {
        return snapshot_tree_id;
    }
    let add = || -> Result<gix::ObjectId> {
        let repo = ctx.clone_repo_for_merging()?;
        let snapshot_tree = repo.find_tree(snapshot_tree_id)?;
        let after = match operation {
            _ if let Some(kept) = snapshot_tree.lookup_entry_by_path("worktree-after")? => {
                Some(kept.object_id())
            }
            // Reading all of the worktree takes long in a large repository.
            OperationKind::CreateCommit
            | OperationKind::AmendCommit
            | OperationKind::UpdateCommitMessage
            | OperationKind::UndoCommit
            | OperationKind::SquashCommit
            | OperationKind::MoveCommit
            | OperationKind::CreateBranch
            | OperationKind::UpdateBranchName
            | OperationKind::Discard
            | OperationKind::DiscardChanges
            | OperationKind::OnDemandSnapshot => worktree_after_head_move(&snapshot_tree, &repo)?,
            _ => None,
        };
        let after = match after {
            Some(after) => after,
            #[expect(deprecated)]
            None => repo.create_wd_tree(AUTO_TRACK_LIMIT_BYTES)?,
        };
        let mut editor = snapshot_tree.edit()?;
        editor.upsert("worktree-after", EntryKind::Tree, after)?;
        editor.upsert("head-after", EntryKind::Tree, repo.head_tree_id_or_empty()?)?;
        Ok(editor.write()?.detach())
    };
    add().unwrap_or_else(|err| {
        tracing::warn!(?err, "couldn't record the worktree the operation left");
        snapshot_tree_id
    })
}

/// The worktree after an operation that wrote no files but those changed in the worktree of
/// `snapshot_tree` from before it, and those it changed in `HEAD`. `None` if it can't tell.
fn worktree_after_head_move(
    snapshot_tree: &gix::Tree<'_>,
    repo: &gix::Repository,
) -> Result<Option<gix::ObjectId>> {
    let head_then = match snapshot_checkout(snapshot_tree, repo)? {
        Some(checkout) => repo.find_commit(checkout.commit_id)?.tree_id()?.detach(),
        None => match snapshot_tree.lookup_entry_by_path("virtual_branches/workspace/tree")? {
            Some(tree) => tree.id().detach(),
            None => return Ok(None),
        },
    };
    let Some(worktree) = get_v3_workdir_tree(snapshot_tree.clone())? else {
        return Ok(None);
    };
    let mut written = Vec::new();
    for tree in [worktree, repo.head_tree_id_or_empty()?.detach()] {
        for change in tree_changes(repo, Some(head_then), tree)? {
            let previous = change.previous_path().map(ToOwned::to_owned);
            written.extend(previous.into_iter().chain([change.path]).map(|path| {
                Ok(DiffSpec {
                    path,
                    ..Default::default()
                })
            }));
        }
    }
    let (after, _) = but_core::tree::apply_worktree_changes(worktree, repo, &mut written, 0)?;
    Ok(written.iter().all(Result::is_ok).then_some(after.detach()))
}

/// The kind of restore to perform.
#[derive(Debug, Copy, Clone, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "export-schema", derive(schemars::JsonSchema))]
pub enum RestoreKind {
    /// An explicit restore that restores to a specific point in the oplog.
    ///
    /// Used by `but oplog restore` among others.
    ExplicitRestoreFromSnapshot,
    /// An implicit restore that undoes the last snapshot.
    ///
    /// Its implicit in the sense that the user doesn't provide the exact snapshot to restore to.
    /// We figure that out.
    ///
    /// Used by `but undo` among others.
    RestoreFromSnapshotViaUndo,
    /// An implicit restore that redos the last undo.
    ///
    /// Its implicit in the sense that the user doesn't provide the exact snapshot to restore to.
    /// We figure that out.
    ///
    /// Used by `but undo` among others.
    RestoreFromSnapshotViaRedo,
}

#[cfg(feature = "export-schema")]
but_schemars::register_sdk_type!(RestoreKind);

fn restore_snapshot(
    ctx: &Context,
    snapshot_commit_id: gix::ObjectId,
    restore_kind: RestoreKind,
    exclusive_access: &mut RepoExclusive,
) -> Result<gix::ObjectId> {
    // Use a separate repo without caching so we are sure the 'has commit' checks pick up all changes.
    let repo = ctx.repo.get()?;
    but_core::branch::ensure_all_readable(&repo)?;
    let snapshot_commit = repo.find_commit(snapshot_commit_id)?;
    let gix_repo = ctx.clone_repo_for_merging()?;
    let workdir_tree_id = get_workdir_tree(None, snapshot_commit_id, &gix_repo)?;
    let (before_restore_snapshot_tree_id, restored_target) = restore_snapshot_tree(
        ctx,
        snapshot_commit.tree_id()?.detach(),
        workdir_tree_id,
        !matches!(restore_kind, RestoreKind::ExplicitRestoreFromSnapshot),
        exclusive_access,
    )?;

    let restored_operation = snapshot_commit
        .message_raw()?
        .to_str()
        .ok()
        .and_then(|msg| SnapshotDetails::from_str(msg).ok())
        .map(|d| d.operation)
        .unwrap_or(OperationKind::Unknown);

    let restored_date_ms = snapshot_commit.time()?.seconds * 1000;
    let operation = match restore_kind {
        RestoreKind::RestoreFromSnapshotViaUndo => OperationKind::RestoreFromSnapshotViaUndo,
        RestoreKind::RestoreFromSnapshotViaRedo => OperationKind::RestoreFromSnapshotViaRedo,
        RestoreKind::ExplicitRestoreFromSnapshot => OperationKind::RestoreFromSnapshot,
    };
    let details = SnapshotDetails {
        version: Default::default(),
        operation,
        title: operation.as_persisted_str().to_owned(),
        body: None,
        trailers: Vec::from([
            Trailer::RestoredFrom(snapshot_commit_id),
            Trailer::RestoredOperation(restored_operation),
            Trailer::RestoredDate(restored_date_ms),
        ]),
    };
    commit_snapshot(
        ctx,
        &repo,
        with_worktree_after(ctx, before_restore_snapshot_tree_id, operation),
        details,
        exclusive_access,
        restored_target,
    )
}

/// Restore a current-format tree returned by `OplogExt::prepare_snapshot` without
/// adding an undo/redo entry. Intended for rolling back an unsuccessful mutation.
pub fn restore_checkpoint(
    ctx: &mut Context,
    tree_id: gix::ObjectId,
    perm: &mut RepoExclusive,
) -> Result<()> {
    let workdir_tree_id = {
        let repo = ctx.repo.get()?;
        get_v3_workdir_tree(repo.find_tree(tree_id)?)?
            .context("rollback checkpoint is missing its worktree")?
    };
    restore_snapshot_tree(ctx, tree_id, workdir_tree_id, false, perm)?;
    ctx.reload_repo_and_invalidate_workspace(perm)?;
    Ok(())
}

/// Restore the snapshot `tree_id`, whose worktree is `workdir_tree_id`. With `keep_newer`, what was
/// written to the worktree after the snapshot's operation stays, or refuses the restore if the
/// operation changed the same lines.
fn restore_snapshot_tree(
    ctx: &Context,
    tree_id: gix::ObjectId,
    workdir_tree_id: gix::ObjectId,
    keep_newer: bool,
    exclusive_access: &mut RepoExclusive,
) -> Result<(gix::ObjectId, gix::ObjectId)> {
    let repo = ctx.repo.get()?;
    let snapshot_tree = repo.find_tree(tree_id)?;
    // Validate all metadata formats before creating the before-restore snapshot or mutating the
    // worktree, refs, config, or database.
    let (restored_project_meta, restored_virtual_branches, restored_branch_order, restored_target) =
        snapshot_metadata(&snapshot_tree, &repo)?;
    let restored_checkout = snapshot_checkout(&snapshot_tree, &repo)?;
    let restored_references = snapshot_references(&snapshot_tree, &repo)?;

    // Before refusing because a branch moved, as switching the worktree back can solve that too.
    for reference in &restored_references {
        if let Some(refusal) = switched_worktree(reference, &repo)?
            && reference.switched_to.as_ref() == Some(&refusal.now)
        {
            bail!(refusal);
        }
    }

    for reference in &restored_references {
        // A worktree that had the ref checked out when the snapshot was taken gets it moved
        // back with its files as they are.
        if !reference.checked_out_elsewhere
            && let Some(current_reference) = repo.try_find_reference(reference.ref_name.as_ref())?
            && current_reference.target().try_id().map(ToOwned::to_owned) != reference.target
        {
            // This worktree is restored below; other worktrees must not be disturbed.
            let dirs = other_worktree_dirs(
                &but_core::branch::SafeDelete::new(&repo)?,
                &current_reference,
                &repo,
            );
            if !dirs.is_empty() {
                bail!(BranchInOtherWorktree {
                    branch: reference.ref_name.clone(),
                    restored_tip: reference.target,
                    dirs,
                });
            }
        }
    }

    // Preserve the same refs for redo, even if they are no longer in HEAD's graph,
    // and let redo move only those undo was allowed to move in another worktree. A worktree that
    // was switched back no longer shows the branch it had since, which can have new commits.
    let reference_names: Vec<_> = restored_references
        .iter()
        .flat_map(|reference| [Some(&reference.ref_name), reference.switched_to.as_ref()])
        .flatten()
        .map(|name| name.as_ref())
        .collect();
    let movable_elsewhere: Vec<_> = restored_references
        .iter()
        .filter(|reference| reference.checked_out_elsewhere)
        .map(|reference| reference.ref_name.as_ref())
        .collect();
    let before_restore_snapshot_tree_id = prepare_snapshot_with_target_and_refs(
        ctx,
        exclusive_access.read_permission(),
        &reference_names,
        &movable_elsewhere,
    )?
    .tree_id;
    let before_restore_snapshot_workdir_tree_id =
        get_v3_workdir_tree(repo.find_tree(before_restore_snapshot_tree_id)?)?
            .context("Could not get workdir tree of snapshot created before the restore")?;

    // make sure we reconstitute any commits that were in the snapshot that are not here for some reason
    // for every entry in the virtual_branches subtree, reconsitute the commits
    let vb_tree_entry = snapshot_tree
        .lookup_entry_by_path("virtual_branches")?
        .context("failed to get virtual_branches tree entry")?;
    let vb_tree = repo
        .find_tree(vb_tree_entry.id())
        .context("failed to convert virtual_branches tree entry to tree")?;

    let workspace_ref: &gix::refs::FullNameRef = WORKSPACE_REF_NAME.try_into()?;
    // The workspace commit to repoint `gitbutler/workspace` at, applied *after* the checkout below.
    let mut restored_workspace_commit: Option<gix::ObjectId> = None;
    for branch_entry in vb_tree.iter() {
        let branch_entry = branch_entry?;
        let branch_tree = repo
            .find_tree(branch_entry.id())
            .context("failed to convert virtual_branches tree entry to tree")?;
        let branch_name = branch_entry.filename();

        let commits_tree_entry = branch_tree.lookup_entry_by_path("commits")?;
        // Empty branches (head == target) have no commits, so the snapshot
        // won't contain a `commits` subtree for them. Skip reconstitution.
        let Some(commits_tree_entry) = commits_tree_entry else {
            continue;
        };
        let commits_tree = repo
            .find_tree(commits_tree_entry.id())
            .context("failed to convert commits tree entry to tree")?;

        for commit_entry in commits_tree.iter() {
            let commit_entry = commit_entry?;
            let commit_id = commit_entry.filename();
            let commit_oid = gix::ObjectId::from_hex(commit_id)?;
            if !repo.has_object(commit_oid)? {
                let new_commit_oid = deserialize_commit(commit_entry.id())?;
                if new_commit_oid != commit_oid {
                    bail!("commit id mismatch: failed to recreate a commit from its parts");
                }
            }

            // TODO: in the next iteration, this of course can't be hardcoded.
            if branch_name == "workspace" {
                restored_workspace_commit = Some(commit_oid);
            }
        }
    }
    // The commits of additional refs, written back like the branch commits above.
    for commits in restored_references.iter().filter_map(|r| r.commits) {
        for commit_entry in repo.find_tree(commits)?.iter() {
            let commit_entry = commit_entry?;
            if deserialize_commit(commit_entry.id())?
                != gix::ObjectId::from_hex(commit_entry.filename())?
            {
                bail!("commit id mismatch: failed to recreate a commit from its parts");
            }
        }
    }
    if let Some(checkout) = restored_checkout.as_ref() {
        if !repo.has_object(checkout.commit_id)? {
            bail!(
                "snapshot checkout commit {} is unavailable",
                checkout.commit_id
            );
        }
        if checkout.ref_name == workspace_ref
            && restored_workspace_commit != Some(checkout.commit_id)
        {
            bail!("snapshot checkout and workspace commits disagree");
        }
    }
    // Managed snapshots already identify their checkout through the workspace commit entry.
    let restored_checkout = restored_checkout.or_else(|| {
        restored_workspace_commit.map(|commit_id| SnapshotCheckout {
            ref_name: workspace_ref.to_owned(),
            commit_id,
        })
    });

    let head = repo.head()?;
    let head_ref = head.referent_name();
    // Snapshots with neither checkout identity nor a workspace commit retain the old guard.
    if restored_checkout.is_none() && head_ref != Some(workspace_ref) {
        bail!("cannot restore a snapshot without checkout identity outside the workspace branch");
    }

    let gix_repo = ctx.clone_repo_for_merging()?;
    // The checkout below rewrites the index, so keep the stat it has now for the final index.
    let index_before_checkout = repo.index_or_empty()?;

    // The checkout below merges what the worktree has on top of this into the snapshot's: nothing
    // when it's the worktree as it is now, and what was written since the operation when it's the
    // one the operation left. Without that one, or when Git has checked out something else since,
    // it's `HEAD`, as all uncommitted changes can be newer. But that can't merge onto unresolved
    // conflicts, and undo cancels editing a commit.
    let head_after = snapshot_tree.lookup_entry_by_path("head-after")?;
    let head_tree = repo.head_tree_id_or_empty()?;
    let head_stayed = head_after.is_some_and(|tree| tree.id() == head_tree);
    let conflicted = || {
        let entries = index_before_checkout.entries();
        entries.iter().any(|e| e.stage() != Stage::Unconflicted)
    };
    let editing = head_ref.is_some_and(|name| name != workspace_ref && is_gitbutler_branch(name));
    let merge_base = if !keep_newer {
        Some(before_restore_snapshot_workdir_tree_id)
    } else if let Some(after) = snapshot_tree.lookup_entry_by_path("worktree-after")?
        && head_stayed
    {
        Some(after.object_id())
    } else if editing || conflicted() {
        Some(before_restore_snapshot_workdir_tree_id)
    } else {
        None
    };

    // Check out the snapshot's worktree while HEAD still points at the pre-restore commit, as the
    // merge can start from that: the workspace ref is repointed only afterwards (below).
    but_core::worktree::safe_checkout_from_head(
        workdir_tree_id,
        &gix_repo,
        but_core::worktree::checkout::Options {
            merge_base_override: merge_base,
            ..Default::default()
        },
    )?;
    if let Err(err) = restore_conflicts_tree(&snapshot_tree, &repo) {
        tracing::warn!("failed to restore conflicts tree - ignoring: {err}")
    }

    // The files are in place; repoint gitbutler/workspace at the restored commit.
    match restored_workspace_commit {
        Some(commit_oid) => {
            repo.reference(
                workspace_ref,
                commit_oid,
                gix::refs::transaction::PreviousValue::Any,
                "restore snapshot workspace ref",
            )?;
        }
        // A new-format snapshot with no workspace commit records that the ref did not exist.
        None if restored_checkout.is_some() => {
            if let Some(workspace_ref) = repo.try_find_reference(workspace_ref)? {
                workspace_ref.delete()?;
            }
        }
        None => {}
    }

    but_meta::legacy_storage::write_workspace_snapshot(
        &ctx.project_data_dir,
        &mut *ctx.db.get_cache_mut()?,
        &restored_virtual_branches,
        restored_branch_order.as_ref(),
    )?;

    // Now that legacy metadata has been restored, update references to reflect the restored heads.
    for stack in legacy_virtual_branches::in_workspace_stacks(&restored_virtual_branches) {
        for branch in &stack.heads {
            legacy_virtual_branches::set_reference_to_stored_head(branch, &gix_repo).ok();
        }
    }
    for reference in restored_references {
        match reference.target {
            Some(target) => {
                repo.reference(
                    reference.ref_name,
                    target,
                    gix::refs::transaction::PreviousValue::Any,
                    "restore snapshot additional ref",
                )?;
            }
            None => {
                if let Some(reference) = repo.try_find_reference(reference.ref_name.as_ref())? {
                    reference.delete()?;
                }
            }
        }
    }
    ctx.set_project_meta(restored_project_meta)?;

    let index_tree_entry = snapshot_tree
        .lookup_entry_by_path("index")?
        .context("failed to get index tree")?;
    let index_conflicts_tree_id = snapshot_tree
        .lookup_entry_by_path("index-conflicts")?
        .map(|entry| entry.id().detach());
    reset_index_to_tree(
        ctx,
        index_tree_entry.id().detach(),
        index_conflicts_tree_id,
        &index_before_checkout,
    )?;

    if let Some(checkout) = restored_checkout {
        if checkout.ref_name != workspace_ref {
            repo.reference(
                checkout.ref_name.as_ref(),
                checkout.commit_id,
                gix::refs::transaction::PreviousValue::Any,
                "restore snapshot checkout ref",
            )?;
        }
        if repo.head_name()?.as_ref() != Some(&checkout.ref_name) {
            but_core::update_head_reference(
                &repo,
                gix::refs::Target::Symbolic(checkout.ref_name),
                false,
                "restore snapshot",
                b"checkout identity".as_bstr(),
                0,
            )?;
        }
    }

    Ok((before_restore_snapshot_tree_id, restored_target))
}

/// Restore the state of .git/base_merge_parent and .git/conflicts from the snapshot
/// Will remove those files if they are not present in the snapshot
fn restore_conflicts_tree(snapshot_tree: &gix::Tree, repo: &gix::Repository) -> Result<()> {
    let conflicts_tree_entry = snapshot_tree
        .lookup_entry_by_path("conflicts")?
        .context("failed to get conflicts tree entry")?;

    let conflicts_tree = repo.find_tree(conflicts_tree_entry.id())?;
    let base_merge_parent_entry = conflicts_tree.lookup_entry_by_path("base_merge_parent")?;
    let base_merge_parent_path = repo.path().join("base_merge_parent");
    if let Some(base_merge_parent_blob) = base_merge_parent_entry {
        let base_merge_parent_blob = repo
            .find_blob(base_merge_parent_blob.id())
            .context("failed to convert base_merge_parent tree entry to blob")?;
        fs::write(base_merge_parent_path, &base_merge_parent_blob.data)?;
    } else if base_merge_parent_path.exists() {
        fs::remove_file(base_merge_parent_path)?;
    }

    let conflicts_entry = conflicts_tree.lookup_entry_by_path("conflicts")?;
    let conflicts_path = repo.path().join("conflicts");
    if let Some(conflicts_entry) = conflicts_entry {
        let conflicts_blob = repo
            .find_blob(conflicts_entry.id())
            .context("failed to convert conflicts tree entry to blob")?;
        fs::write(conflicts_path, &conflicts_blob.data)?;
    } else if conflicts_path.exists() {
        fs::remove_file(conflicts_path)?;
    }
    Ok(())
}

fn write_conflicts_tree(repo: &gix::Repository) -> Result<gix::ObjectId> {
    let git_dir = repo.path();
    let merge_parent_path = git_dir.join("base_merge_parent");
    let merge_parent_blob = if merge_parent_path.exists() {
        let merge_parent_content = fs::read(merge_parent_path)?;
        Some(repo.write_blob(&merge_parent_content)?)
    } else {
        None
    };
    let conflicts_path = git_dir.join("conflicts");
    let conflicts_blob = if conflicts_path.exists() {
        let conflicts_content = fs::read(conflicts_path)?;
        Some(repo.write_blob(&conflicts_content)?)
    } else {
        None
    };
    let mut tree_builder = repo.empty_tree().edit()?;
    if let Some(merge_parent_blob) = merge_parent_blob {
        tree_builder.upsert("base_merge_parent", EntryKind::Blob, merge_parent_blob)?;
    }
    if let Some(conflicts_blob) = conflicts_blob {
        tree_builder.upsert("conflicts", EntryKind::Blob, conflicts_blob)?;
    }
    Ok(tree_builder.write()?.detach())
}

/// we get the data from the blob entry and re-create a commit object from it,
/// whose returned id should match the one we stored.
fn deserialize_commit(commit_tree_id: gix::Id) -> Result<gix::ObjectId> {
    let repo = commit_tree_id.repo();
    let commit_tree = repo
        .find_tree(commit_tree_id)
        .context("failed to convert commit tree entry to tree")?;
    let commit_blob_entry = commit_tree
        .lookup_entry_by_path("commit")?
        .context("failed to get workdir tree entry")?;
    let commit_blob = repo
        .find_blob(commit_blob_entry.id())
        .context("failed to convert commit tree entry to blob")?;
    Ok(repo.write_buf(gix::object::Kind::Commit, &commit_blob.data)?)
}

/// Creates a tree that is the merge of all applied branches from a given snapshot and returns the tree id.
/// Note that `repo` must have caching setup for merges.
fn tree_from_applied_vbranches(
    repo: &gix::Repository,
    snapshot_commit_id: gix::ObjectId,
) -> Result<gix::ObjectId> {
    let snapshot_commit = repo.find_commit(snapshot_commit_id)?;
    let snapshot_tree = snapshot_commit.tree()?;

    // A branch checked out on its own keeps the managed workspace aside in the snapshot, as
    // it was when last used: what was checked out is the commit recorded with the branch.
    // Not so a commit being edited, which goes back into the workspace.
    if let Some(checkout) = snapshot_checkout(&snapshot_tree, repo)?
        && !is_gitbutler_branch(checkout.ref_name.as_ref())
    {
        return Ok(repo.find_commit(checkout.commit_id)?.tree_id()?.detach());
    }
    // Prefer the workspace commit tree over the worktree tree.
    // The worktree tree captures the entire working directory state (including uncommitted
    // and untracked files), so diffing consecutive worktree trees shows all file changes
    // that accumulated between operations — not just what the operation itself changed.
    // The workspace commit tree only reflects committed branch state, giving accurate diffs.
    if let Some(tree) = snapshot_tree.lookup_entry_by_path("virtual_branches/workspace/tree")? {
        return Ok(tree.id().detach());
    }
    // Fall back to worktree for older snapshots that don't have a workspace tree.
    if let Some(tree) = snapshot_tree.lookup_entry_by_path("worktree")? {
        return Ok(tree.id().detach());
    }

    let target_tree_entry = snapshot_tree
        .lookup_entry_by_path("target_tree")?
        .context("no entry at 'target_entry'")?;
    let target_tree_id = target_tree_entry.id().detach();

    let (_, vbs_from_toml, _, default_target_oid) = snapshot_metadata(&snapshot_tree, repo)?;
    let applied_branch_trees: Vec<_> = legacy_virtual_branches::in_workspace_stacks(&vbs_from_toml)
        .map(|stack| {
            let head_oid =
                legacy_virtual_branches::stack_head_oid(stack, default_target_oid, repo)?;
            but_core::Commit::try_from(repo.find_commit(head_oid)?)?
                .tree_id_or_auto_resolution()
                .map(|id| id.detach())
        })
        .collect::<Result<Vec<_>>>()?;

    let mut workdir_tree_id = target_tree_id;
    let base_tree_id = target_tree_id;
    let mut current_ours_id = target_tree_id;

    let (merge_option_fail_fast, conflict_kind) = repo.merge_options_fail_fast()?;
    for branch_id in applied_branch_trees {
        let mut merge = repo.merge_trees(
            base_tree_id,
            current_ours_id,
            branch_id,
            repo.default_merge_labels(),
            merge_option_fail_fast.clone(),
        )?;
        if merge.has_unresolved_conflicts(conflict_kind) {
            tracing::warn!(
                "Failed to merge tree {branch_id} - this branch is probably applied at a time when it should not be"
            );
        } else {
            let id = merge.tree.write()?.detach();
            workdir_tree_id = id;
            current_ours_id = id;
        }
    }

    Ok(workdir_tree_id)
}

/// Walk the oplog from its head to find the child of `target_id` (the commit whose parent is `target_id`).
/// Returns `None` if `target_id` is the oplog head (no child exists yet).
fn find_oplog_child(
    repo: &gix::Repository,
    ctx: &Context,
    target_id: gix::ObjectId,
) -> Result<Option<gix::ObjectId>> {
    let oplog_state = OplogHandle::new(&ctx.project_data_dir());
    let Some(head_id) = oplog_state.oplog_head()? else {
        return Ok(None);
    };
    if head_id == target_id {
        return Ok(None);
    }

    let mut current = head_id;
    loop {
        let commit = repo.find_commit(current)?;
        let parent_id = commit.parent_ids().next().map(|id| id.detach());
        match parent_id {
            Some(pid) if pid == target_id => return Ok(Some(current)),
            Some(pid) => current = pid,
            None => return Ok(None),
        }
    }
}

struct SnapshotIter {
    repo: gix::Repository,
    next_commit_id: Option<gix::ObjectId>,
    skip_initial_commit: bool,
    exclude_kind: Vec<OperationKind>,
    include_kind: Option<Vec<OperationKind>>,
}

impl Iterator for SnapshotIter {
    type Item = Result<Snapshot>;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            let commit_id = self.next_commit_id.take()?;
            let commit = match self.repo.find_commit(commit_id) {
                Ok(commit) => commit,
                Err(err) => return Some(Err(err.into())),
            };
            let mut parents = commit.parent_ids();
            let (first_parent, second_parent) = (parents.next(), parents.next());
            if second_parent.is_some() {
                return None;
            }
            self.next_commit_id = first_parent.map(|id| id.detach());

            if self.skip_initial_commit {
                self.skip_initial_commit = false;
                continue;
            }

            let tree = match commit.tree() {
                Ok(tree) => tree,
                Err(err) => return Some(Err(err.into())),
            };
            let has_legacy_metadata = match tree.lookup_entry_by_path("virtual_branches.toml") {
                Ok(entry) => entry.is_some(),
                Err(err) => return Some(Err(err.into())),
            };
            if !has_legacy_metadata {
                tracing::warn!("Commit {commit_id} didn't seem to be an oplog commit - skipping");
                continue;
            }

            let details = match commit.message_raw() {
                Ok(message) => message
                    .to_str()
                    .ok()
                    .and_then(|msg| SnapshotDetails::from_str(msg).ok()),
                Err(err) => return Some(Err(err.into())),
            };
            let commit_time = match commit.time() {
                Ok(time) => time,
                Err(err) => return Some(Err(err.into())),
            };
            if let Some(details) = &details {
                if self.exclude_kind.contains(&details.operation) {
                    continue;
                }
                if let Some(ref include) = self.include_kind
                    && !include.contains(&details.operation)
                {
                    continue;
                }
            } else if self.include_kind.is_some() {
                continue;
            }

            return Some(Ok(Snapshot {
                commit_id,
                details,
                created_at: commit_time,
            }));
        }
    }
}

/// Find the final snapshot that a restore snapshot will restore from.
///
/// For example if you do a reword and then a series of undos and redos the oplog would look like this:
///
/// 9ea77ad REDO
/// 71c6be6 UNDO
/// c33acf3 REDO
/// 3a0c4d1 UNDO
/// bd1724b REWORD
///
/// and `peel_restore_snapshot` will return the snapshot for `bd1724b`.
///
/// If the given snapshot is not a restore snapshot then the same snapshot will be returned.
pub fn peel_restore_snapshot(ctx: &Context, snapshot: &Snapshot) -> Result<Option<Snapshot>> {
    let mut current = snapshot.clone();

    loop {
        let Some(details) = &current.details else {
            return Ok(None);
        };

        match details.operation {
            OperationKind::RestoreFromSnapshotViaUndo
            | OperationKind::RestoreFromSnapshotViaRedo
            | OperationKind::RestoreFromSnapshot => {}
            _ => return Ok(Some(current)),
        }

        let Some(restored_from) = details.trailers.iter().find_map(|trailer| {
            if let Trailer::RestoredFrom(commit) = trailer {
                Some(*commit)
            } else {
                None
            }
        }) else {
            return Ok(None);
        };

        current = ctx.get_snapshot(restored_from)?;
    }
}

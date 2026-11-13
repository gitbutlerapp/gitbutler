// TODO: rename this module to `workspace`, make it private, and pub-use all content in the top-level, as we now literally
//       get the workspace, while possibly processing it for use in the UI.

use std::{
    borrow::Cow,
    ops::{Deref, DerefMut},
    str::FromStr,
};

use bstr::{BStr, BString, ByteSlice};
use but_core::{commit::padding, ref_metadata};
use but_graph::{
    SegmentIndex,
    workspace::{StackCommitFlags, WorktreeBase},
};
use gix::Repository;

/// A commit with must useful information extracted from the Git commit itself.
///
/// Note that additional information can be computed and placed in the [`LocalCommit`].
#[derive(Clone, Eq, PartialEq)]
pub struct Commit {
    pub id: gix::ObjectId,
    /// The IDs of the parent commits, but may be empty if this is the first commit.
    pub parent_ids: Vec<gix::ObjectId>,
    pub tree_id: gix::ObjectId,
    /// The complete message, verbatim.
    pub message: BString,
    pub author: gix::actor::Signature,
    pub committer: gix::actor::Signature,
    /// The references pointing to this commit, even after dereferencing tag objects, along with workspace information.
    /// These can be names of tags and branches.
    pub refs: Vec<but_graph::RefInfo>,
    pub flags: StackCommitFlags,
    /// GitButler will perform rebasing/reordering etc. without interruptions and flag commits as conflicted if needed.
    /// Conflicts are resolved via the Edit Mode mechanism.
    ///
    /// Note that even though GitButler won't push branches with conflicts, the user can still push such branches at will.
    pub has_conflicts: bool,
    /// The GitButler assigned change-id that we hold on to for convenience to avoid duplicate decoding of commits
    /// when trying to associate remote commits with local ones.
    ///
    /// It's either based on the stored Commit header named `change-id` or `gitbutler-change-id`, in that order, or `None`
    /// if it's not stored in the Commit. Use [`Self::change_id()`] to always get the change id,
    /// if necessary, by deriving it from the commit hash itself.
    pub change_id: Option<but_core::ChangeId>,
    pub gerrit_review_url: Option<String>,
}

impl std::fmt::Debug for Commit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Commit({hash}, {msg:?}{flags})",
            hash = self.id.to_hex_with_len(7),
            msg = self.message,
            flags = self.flags.debug_string()
        )
    }
}

impl From<but_core::Commit<'_>> for Commit {
    fn from(value: but_core::Commit<'_>) -> Self {
        let has_conflicts = value.is_conflicted();
        let change_id = value.headers().and_then(|hdr| hdr.change_id);
        let id = value.id.into();
        let tree_id = value.tree;
        let parent_ids = value.parents.iter().cloned().collect();
        let gix::objs::Commit {
            message,
            author,
            committer,
            ..
        } = value.inner;
        let message = but_core::commit::strip_conflict_markers(message.as_ref());
        Commit {
            id,
            tree_id,
            parent_ids,
            message,
            author,
            committer,
            has_conflicts,
            change_id,
            refs: Vec::new(),
            flags: StackCommitFlags::empty(),
            gerrit_review_url: None,
        }
    }
}

impl Commit {
    /// Return the stored change-id if present (via [`Cow::Borrowed`]), or derive a deterministic fallback from the commit hash (via [`Cow::Owned`]).
    pub fn change_id(&self) -> Cow<'_, but_core::ChangeId> {
        self.change_id.as_ref().map_or_else(
            || Cow::Owned(but_core::commit::Headers::synthetic_change_id_from_commit_id(self.id)),
            Cow::Borrowed,
        )
    }
}

/// A commit that is reachable through the *local tracking branch*, with additional, computed information.
#[derive(Clone, Eq, PartialEq)]
pub struct LocalCommit {
    pub inner: Commit,
    /// Provide additional information on how this commit relates to other points of reference, like its remote branch,
    /// or the target branch to integrate with.
    pub relation: LocalCommitRelation,
}

impl std::fmt::Debug for LocalCommit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let refs = self
            .refs
            .iter()
            .map(|ri| ri.debug_string())
            .collect::<Vec<_>>()
            .join(", ");
        write!(
            f,
            "LocalCommit({conflict}{hash}, {msg:?}, {relation}{refs})",
            conflict = if self.has_conflicts { "💥" } else { "" },
            hash = self.id.to_hex_with_len(7),
            msg = self.message,
            relation = self.relation.display(self.id),
            refs = if refs.is_empty() {
                "".to_string()
            } else {
                format!(", {refs}")
            }
        )
    }
}

/// The state of the [local commit](LocalCommit) in relation to its remote tracking branch or its integration branch.
#[derive(Default, Debug, Eq, PartialEq, Clone, Copy)]
pub enum LocalCommitRelation {
    #[default]
    LocalOnly,
    /// The commit is also present in the remote tracking branch.
    ///
    /// This is the case if:
    ///  - The commit has been pushed to the remote
    ///  - The commit has been copied from a remote commit (when applying a remote branch)
    ///
    /// This variant carries the remote commit id.
    /// The `remote_commit_id` may be the same as the `id` or it may be different if the local commit has been rebased
    /// or updated in another way.
    LocalAndRemote(gix::ObjectId),
    /// The commit is considered integrated, using the given hash as the commit that contains this one.
    /// Note that this can be a 1:1 relation in case of rebased commits, or an N:1 relation in case of squash commits.
    /// If the id of this value is the same as the owning commit, this means it's included in the ancestry
    /// of the target branch.
    /// This should happen when the commit or the contents of this commit is already part of the base.
    Integrated(gix::ObjectId),
}

impl LocalCommitRelation {
    /// Convert this relation into something displaying, mainly for debugging.
    pub fn display(&self, id: gix::ObjectId) -> Cow<'static, str> {
        match self {
            LocalCommitRelation::LocalOnly => Cow::Borrowed("local"),
            LocalCommitRelation::LocalAndRemote(remote_id) => {
                if *remote_id == id {
                    "local/remote(identity)".into()
                } else {
                    format!("local/remote({})", remote_id.to_hex_with_len(7)).into()
                }
            }
            LocalCommitRelation::Integrated(id) => {
                format!("integrated({})", id.to_hex_with_len(7)).into()
            }
        }
    }
}

impl Deref for LocalCommit {
    type Target = Commit;

    fn deref(&self) -> &Self::Target {
        &self.inner
    }
}

impl DerefMut for LocalCommit {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.inner
    }
}

/// Additional workspace functionality that can't easily be implemented in `but-graph`.
pub trait WorkspaceExt {
    /// Return `true` if this workspace has a workspace commit that the workspace reference isn't directly pointing to.
    /// Is always `false` for [managed workspaces](WorkspaceKind::Managed) whose reference is pointing to a managed commit.
    ///
    /// Workspaces without any workspace commit return `false`; this only detects a workspace commit
    /// buried in the workspace history.
    fn has_workspace_commit_in_ancestry(&self, repo: &gix::Repository) -> bool;
}

impl WorkspaceExt for but_graph::Workspace {
    fn has_workspace_commit_in_ancestry(&self, repo: &Repository) -> bool {
        if self.kind.has_managed_commit() {
            return false;
        }
        find_commits_above_workspace_commit(&self.graph, repo, self.id, self.lower_bound_segment_id)
            .is_some()
    }
}

/// Controls whether [`RefInfo`] should be interpreted with Gerrit push metadata.
///
/// Standard `head_info()` derives commit relation and push status from the Git
/// graph: local branch tips, remote-tracking refs, target reachability, and
/// similarity checks. Gerrit mode has an extra source of truth: after a push,
/// GitButler records the Gerrit Change-Id, the patchset commit id accepted by
/// Gerrit, and the review URL in the cache database.
///
/// When enabled, that recorded metadata is applied after the standard graph and
/// similarity pass. This lets `RefInfo` report commits as already present on
/// Gerrit even when there is no normal remote-tracking branch update for
/// `refs/for/*` pushes, and lets the UI link commits back to their Gerrit
/// reviews.
#[derive(Default)]
pub enum GerritMode<'db> {
    /// Use only the standard graph-derived `head_info()` data.
    #[default]
    Disabled,
    /// Apply Gerrit metadata from the cache database to commits and push status.
    Enabled(but_db::GerritMetadataHandle<'db>),
}

impl std::fmt::Debug for GerritMode<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            GerritMode::Disabled => f.write_str("Disabled"),
            GerritMode::Enabled(_) => f.write_str("Enabled(..)"),
        }
    }
}

/// Options for the [`ref_info()`](crate::ref_info()) call.
#[derive(Default, Debug)]
pub struct Options<'db> {
    /// Project-scoped metadata used to resolve target refs and push remotes.
    pub project_meta: but_core::ref_metadata::ProjectMeta,
    /// Control how to traverse the commit-graph as the basis for the workspace conversion.
    pub traversal: but_graph::init::Options,
    /// Perform expensive computations on a per-commit basis.
    ///
    /// Note that less expensive checks are still performed.
    pub expensive_commit_info: bool,
    /// Configure whether Gerrit metadata should augment the standard graph-derived result.
    pub gerrit_mode: GerritMode<'db>,
}

/// A segment of a commit graph, representing a set of commits exclusively.
#[derive(Clone, Eq, PartialEq)]
pub struct Segment {
    /// The unambiguous or disambiguated name of the branch at the tip of the segment, i.e. at the first commit,
    /// along with worktree information.
    ///
    /// It is `None` if this branch is the top-most stack segment and the `ref_name` wasn't pointing to
    /// a commit anymore that was reached by our rev-walk.
    /// This can happen if the ref is deleted, or if it was advanced by other means.
    /// Alternatively, the naming would have been ambiguous.
    /// Finally, this is `None` of the original name can be found searching upwards, finding exactly one
    /// named segment.
    pub ref_info: Option<but_graph::RefInfo>,
    /// An ID which can uniquely identify this segment among all segments within the graph that owned it.
    /// Note that it's not suitable to permanently identify the segment, so should not be persisted.
    pub id: SegmentIndex,
    /// The name of the remote tracking branch of this segment, if present, i.e. `refs/remotes/origin/main`.
    /// Its presence means that a remote is configured and that the stack content
    pub remote_tracking_ref_name: Option<gix::refs::FullName>,
    /// The portion of commits that can be reached from the tip of the *branch* downwards, so that they are unique
    /// for that stack segment and not included in any other stack or stack segment.
    ///
    /// The list could be empty for when this is a dedicated empty segment as insertion position of commits.
    pub commits: Vec<LocalCommit>,
    /// Commits that are reachable from the remote-tracking branch associated with this branch,
    /// but are not reachable from this branch or duplicated by a commit in it.
    /// Note that commits that are also similar to commits in `commits` are pruned, and not present here.
    ///
    /// Note that remote commits along with their remote tracking branch should always retain a shared history
    /// with the local tracking branch. If these diverge, we can represent this in data, but currently there is
    /// no derived value to make this visible explicitly.
    pub commits_on_remote: Vec<Commit>,
    /// Read-only metadata with additional information about the branch naming the segment,
    /// or `None` if nothing was present.
    pub metadata: Option<ref_metadata::Branch>,
    /// A derived value to help the UI decide which functions to make available.
    pub push_status: crate::ui::PushStatus,
    /// This is always the `first()` commit in `commits` of the next stacksegment, or the first commit of
    /// the first ancestor segment.
    /// It can be imagined as the base upon which the segment is resting, or the connection point to the rest
    /// of the commit-graph along the first parent.
    /// It is `None` if the stack segment contains the first commit in the history, an orphan without ancestry,
    /// or if the history traversal was stopped early.
    pub base: Option<gix::ObjectId>,
}

impl Segment {
    /// Return the top-most commit id of the segment.
    pub fn tip(&self) -> Option<gix::ObjectId> {
        self.commits.first().map(|commit| commit.id)
    }

    pub fn ref_name(&self) -> Option<&gix::refs::FullNameRef> {
        self.ref_info.as_ref().map(|ri| ri.ref_name.as_ref())
    }
}

/// A stack or a worktree as the push and review machinery sees it: its segments from tip to base,
/// and the commit owned by another lane that the bottom segment rests on, if any.
///
/// Stacks rest on the target, as do worktrees based outside the workspace or on unrelated history,
/// so only a worktree based inside the workspace has `rests_on` set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Lane<'a> {
    /// The segments from tip to base, never empty.
    pub segments: &'a [Segment],
    /// The commit in another lane that the last segment rests on and moves with. What a push or
    /// a review builds on is [`RefInfo::publishes_onto()`].
    pub rests_on: Option<gix::ObjectId>,
    /// The stable name of the worktree this lane is, or `None` for a stack.
    pub worktree: Option<&'a BStr>,
}

/// What a segment is known by before and after its lane is rebased.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum SegmentIdentity {
    Branch(gix::refs::FullName),
    /// The worktree whose detached `HEAD` owns the segment, by its stable name.
    DetachedWorktree(BString),
}

impl std::fmt::Display for SegmentIdentity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SegmentIdentity::Branch(ref_name) => ref_name.shorten().fmt(f),
            SegmentIdentity::DetachedWorktree(name) => name.fmt(f),
        }
    }
}

impl<'a> Lane<'a> {
    /// The segments from `index` down to the base.
    pub fn segments_from(self, index: usize) -> &'a [Segment] {
        self.segments.get(index..).unwrap_or_default()
    }

    /// Each segment along with what it is known by across a rebase: its branch, or the worktree
    /// for the anonymous segment a detached worktree has checked out. An anonymous segment of a
    /// stack has nothing to tell it apart.
    pub fn identified_segments(
        self,
    ) -> impl Iterator<Item = (Option<SegmentIdentity>, &'a Segment)> {
        self.segments.iter().map(move |segment| {
            let identity = match segment.ref_name() {
                Some(ref_name) => Some(SegmentIdentity::Branch(ref_name.to_owned())),
                None => self
                    .worktree
                    .map(|name| SegmentIdentity::DetachedWorktree(name.to_owned())),
            };
            (identity, segment)
        })
    }

    fn segment_index(&self, matches: impl Fn(&Segment) -> bool) -> Option<usize> {
        self.segments.iter().position(matches)
    }
}

impl std::fmt::Debug for Segment {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // `id` is left out: `ref_name` and `commits` identify the segment, and its index
        // only says how the graph numbered its segments.
        let Segment {
            ref_info,
            id: _,
            commits,
            commits_on_remote,
            remote_tracking_ref_name,
            metadata,
            push_status,
            base,
        } = self;
        f.debug_struct("ref_info::ui::Segment")
            .field(
                "ref_name",
                &match ref_info.as_ref() {
                    None => "None".to_string(),
                    Some(ri) => ri.debug_string(),
                },
            )
            .field(
                "remote_tracking_ref_name",
                &match remote_tracking_ref_name.as_ref() {
                    None => "None".to_string(),
                    Some(name) => name.to_string(),
                },
            )
            .field("commits", &commits)
            .field("commits_on_remote", &commits_on_remote)
            .field(
                "metadata",
                match metadata {
                    None => &"None",
                    Some(m) => m,
                },
            )
            .field("push_status", push_status)
            .field(
                "base",
                &match base {
                    None => Cow::Borrowed("None"),
                    Some(id) => Cow::Owned(id.to_hex_with_len(7).to_string()),
                },
            )
            .finish()
    }
}

/// The error [`graph_to_ref_info()`] fails with when commits sit on top of the workspace commit,
/// most likely because `git commit` added them while `gitbutler/workspace` was checked out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CommitsAboveWorkspaceCommit {
    /// How many commits are on top of the workspace commit.
    pub count: usize,
    /// The workspace commit that resetting to keeps their changes uncommitted.
    pub workspace_commit_id: gix::ObjectId,
}

impl std::fmt::Display for CommitsAboveWorkspaceCommit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Found {} commit(s) on top of the workspace commit.\n\n\
             Run the following command in your working directory to fix this while leaving your worktree unchanged.\n\
             Worktree changes need to be re-committed manually for now.\n\n    \
             git reset --soft {}",
            self.count, self.workspace_commit_id
        )
    }
}

impl std::error::Error for CommitsAboveWorkspaceCommit {}

use anyhow::Context as _;
use but_graph::{
    Graph,
    petgraph::Direction,
    workspace::{StackCommit, WorkspaceKind},
};
use gix::prelude::ObjectIdExt;
use tracing::instrument;

use crate::{RefInfo, WorkspaceCommit, branch, ui::PushStatus};

/// Gather information about the current `HEAD` and the workspace that might be associated with it,
/// based on data in `repo` and `meta`. Use `options` to further configure the call.
///
/// `db` lets the walk discover the linked worktrees, whose `HEAD`s it also walks if
/// `opts.traversal.worktrees` is set.
///
/// For details, see [`ref_info()`].
pub fn head_info(
    repo: &gix::Repository,
    meta: &impl but_core::RefMetadata,
    db: &mut but_db::DbHandle,
    opts: Options<'_>,
) -> anyhow::Result<RefInfo> {
    head_info_and_workspace(repo, meta, db, opts).map(|a| a.0)
}

/// Gather information about the current `HEAD` and the workspace that might be associated with it,
/// based on data in `repo` and `meta`. Use `options` to further configure the call.
///
/// For details, see [`ref_info()`] and [`head_info()`].
pub fn head_info_and_workspace(
    repo: &gix::Repository,
    meta: &impl but_core::RefMetadata,
    db: &mut but_db::DbHandle,
    opts: Options<'_>,
) -> anyhow::Result<(RefInfo, but_graph::Workspace)> {
    let ws = workspace(
        repo,
        meta,
        db,
        opts.project_meta.clone(),
        &opts.traversal,
        None,
    )?;
    Ok((graph_to_ref_info(&ws, repo, opts)?, ws))
}

/// Gather information about the commit at `existing_ref` and the workspace that might be associated with it,
/// based on data in `repo` and `meta`.
///
/// Use `options` to further configure the call.
///
/// ### Performance
///
/// Make sure the `repo` is initialized with a decently sized Object cache so querying the same commit multiple times will be cheap(er).
#[instrument(level = "debug", skip(meta), err(Debug))]
pub fn ref_info(
    existing_ref: gix::Reference<'_>,
    meta: &impl but_core::RefMetadata,
    db: &mut but_db::DbHandle,
    opts: Options<'_>,
) -> anyhow::Result<RefInfo> {
    let repo = existing_ref.repo();
    let ws = workspace(
        repo,
        meta,
        db,
        opts.project_meta.clone(),
        &opts.traversal,
        Some(existing_ref),
    )?;
    graph_to_ref_info(&ws, repo, opts)
}

/// Project the workspace that [`head_info()`] and [`ref_info()`] describe, seen from `HEAD`, or
/// from `seen_from` if given, for callers that turn it into a [`RefInfo`] themselves.
///
/// It's projected from the [nosegment graph](but_graph::nosegment::workspace()), which is also
/// walked from the workspaces known to `meta` and, if `traversal` asks for
/// [worktrees](but_graph::init::Options::worktrees), from the linked worktrees discovered through
/// `db`. Of `traversal`, only that, the collection of tags and the commit limit apply.
pub fn workspace(
    repo: &gix::Repository,
    meta: &impl but_core::RefMetadata,
    db: &mut but_db::DbHandle,
    project_meta: but_core::ref_metadata::ProjectMeta,
    traversal: &but_graph::init::Options,
    seen_from: Option<gix::Reference<'_>>,
) -> anyhow::Result<but_graph::Workspace> {
    let worktree_tips = but_graph::init::discover_worktree_tips(repo, db, traversal.worktrees)?;
    let (seen_from_ref, seen_from_commit) = match seen_from {
        Some(mut reference) => {
            let id = reference.peel_to_id()?.detach();
            (Some(reference.detach().name), Some(id))
        }
        None => {
            let head = repo.head()?;
            (
                head.referent_name().map(ToOwned::to_owned),
                head.id().map(|id| id.detach()),
            )
        }
    };
    but_graph::nosegment::workspace(
        repo,
        meta,
        but_graph::init::Overlay::default(),
        project_meta,
        seen_from_ref.as_ref().map(|name| name.as_ref()),
        seen_from_commit,
        [],
        worktree_tips,
        traversal.collect_tags,
        traversal.commits_limit_hint,
    )
}

/// Count the commits on top of the first workspace commit below `workspace_id`, or return `None` if there is
/// no workspace commit above the lower bound or nothing but padding commits are on top of it.
pub(crate) fn find_commits_above_workspace_commit(
    graph: &Graph,
    repo: &gix::Repository,
    workspace_id: SegmentIndex,
    lower_bound_segment_id: Option<SegmentIndex>,
) -> Option<CommitsAboveWorkspaceCommit> {
    let lower_bound_generation = lower_bound_segment_id.map(|sidx| graph[sidx].generation);

    let mut count = 0;
    let mut workspace_commit_id = None;
    graph.visit_all_segments_excluding_start_until(workspace_id, Direction::Outgoing, |s| {
        if workspace_commit_id.is_some()
            || lower_bound_generation.is_some_and(|max_gen| s.generation > max_gen)
        {
            return true;
        }
        for graph_commit in &s.commits {
            let Ok(commit) = WorkspaceCommit::from_id(graph_commit.id.attach(repo)) else {
                continue;
            };
            if commit.is_managed() {
                workspace_commit_id = Some(graph_commit.id);
                return true;
            }
            if !padding::is_padding_by_message(commit.message.as_ref()) {
                count += 1;
            }
        }
        false
    });
    let workspace_commit_id = workspace_commit_id?;
    (count > 0).then_some(CommitsAboveWorkspaceCommit {
        count,
        workspace_commit_id,
    })
}

/// Gather information about graph and the workspace that might be associated with it,
/// based on data in `repo` and `meta`. Use `options` to further configure the call.
///
/// For details, see [`ref_info()`].
pub fn graph_to_ref_info(
    workspace: &but_graph::Workspace,
    repo: &gix::Repository,
    opts: Options<'_>,
) -> anyhow::Result<RefInfo> {
    let but_graph::Workspace {
        graph,
        id,
        kind,
        stacks,
        target_ref,
        target_commit,
        metadata: _,
        lower_bound,
        lower_bound_segment_id,
        worktrees,
    } = workspace;

    if let WorkspaceKind::ManagedMissingWorkspaceCommit { .. } = kind
        && let Some(above) =
            find_commits_above_workspace_commit(graph, repo, *id, *lower_bound_segment_id)
    {
        // Fail with a typed error, so callers can offer the reset it describes.
        return Err(above.into());
    }
    // Ask the repo where the ref points and compare the stored id itself: the graph
    // may drop `target_commit` and may leave the ref's own segment without commits.
    let target_upstream = graph
        .project_meta
        .remote_target_ref(repo)?
        .map(|ref_name| -> anyhow::Result<_> {
            let tip = repo
                .try_find_reference(ref_name.as_ref())?
                .and_then(|mut reference| reference.peel_to_id().ok().map(|id| id.detach()));
            Ok(crate::TargetUpstream {
                ref_name,
                tip,
                cutoff_matches_tip: tip.is_some() && tip == graph.project_meta.target_commit_id,
            })
        })
        .transpose()?;
    let can_fast_forward_local_target = match (
        graph.project_meta.target_ref.as_ref(),
        target_upstream.as_ref().and_then(|upstream| upstream.tip),
    ) {
        (Some(local), Some(tip)) => {
            let local = local.as_local_full_name_ref();
            repo.try_find_reference(local)?.is_some()
                && crate::upstream_integration::local_tracking_branch_to_fast_forward(
                    repo, local, tip, None,
                )?
                .is_some()
        }
        _ => false,
    };
    let mut info = RefInfo {
        symbolic_remote_names: repo.remote_names().into_iter().collect(),
        lower_bound: *lower_bound,
        stacks: stacks
            .iter()
            .map(|stack| branch::Stack::try_from_graph_stack(stack, repo))
            .collect::<anyhow::Result<_>>()?,
        target_ref: target_ref.clone(),
        target_commit: target_commit.clone(),
        target_upstream,
        can_fast_forward_local_target,
        has_lanes_behind_target: false,
        worktrees: worktrees
            .iter()
            .map(|worktree| crate::worktrees::WorktreeInfo::try_from_graph_worktree(worktree, repo))
            .collect::<anyhow::Result<_>>()?,
    };

    info.has_lanes_behind_target = target_commit
        .as_ref()
        .is_some_and(|target| info.has_lanes_behind(graph, target));

    info.compute_similarity(
        graph,
        repo,
        *lower_bound_segment_id,
        opts.expensive_commit_info,
    )?;
    if let GerritMode::Enabled(metadata) = opts.gerrit_mode {
        info.apply_gerrit_metadata(metadata)?;
    }
    Ok(info)
}

/// Set (or clear) the forge review association exposed on a segment's metadata.
///
/// `cached` is the review the forge cache resolves for the segment, as
/// `(number, is open, merged head)`, or `None` when nothing matched. The whole
/// association rule lives here: an integrated branch keeps its stored review
/// number — the durable identity of the review that landed it — with any
/// cached match as a fallback for numbers persisted before this existed.
/// Every other branch associates with an OPEN cached review, or one merged
/// exactly at `tip` — a merge whose integration the graph has not yet seen —
/// so continuing work after a merge does not revive the old review as an
/// active one. A cache match on an ad-hoc branch synthesizes projection-only
/// metadata; a miss clears an active segment's stored number, while an
/// integrated one keeps it. `review_id` is projection-unused and always
/// cleared.
fn apply_review_to_metadata(
    metadata: &mut Option<but_core::ref_metadata::Branch>,
    cached: Option<(usize, bool, Option<String>)>,
    integrated: bool,
    tip: Option<&str>,
) {
    let review = if integrated {
        metadata
            .as_ref()
            .and_then(|meta| meta.review.pull_request)
            .or(cached.map(|(number, ..)| number))
    } else {
        cached.and_then(|(number, open, merged_head)| {
            // Prefix match with a floor: forges may report truncated commit
            // hashes (Bitbucket), and 12 hex characters are unambiguous
            // enough for a display association.
            let merged_at_tip = merged_head.as_deref().is_some_and(|head| {
                head.len() >= 12 && tip.is_some_and(|tip| tip.starts_with(head))
            });
            (open || merged_at_tip).then_some(number)
        })
    };
    match review {
        Some(number) => {
            let meta = metadata.get_or_insert_with(Default::default);
            meta.review.pull_request = Some(number);
            meta.review.review_id = None;
        }
        None => {
            if let Some(meta) = metadata.as_mut() {
                meta.review.pull_request = None;
                meta.review.review_id = None;
            }
        }
    }
}

impl RefInfo {
    /// Whether a stack, or a worktree with something of its own to rebase onto the target, lacks
    /// `target`.
    ///
    /// A lane resting on `target` has it. One resting elsewhere may still have merged it in,
    /// which the graph tells.
    fn has_lanes_behind(&self, graph: &Graph, target: &but_graph::workspace::TargetCommit) -> bool {
        let stacks = self
            .stacks
            .iter()
            .map(|stack| (stack.base, &stack.segments));
        let worktrees = self
            .worktrees
            .iter()
            .map(|worktree| (worktree.rebasable_base(), &worktree.segments));
        stacks.chain(worktrees).any(|(base, segments)| {
            base.is_some_and(|base| base != target.commit_id)
                && segments.first().is_some_and(|top| {
                    graph.find_merge_base(target.segment_index, top.id)
                        != Some(target.segment_index)
                })
        })
    }

    /// Whether updating the workspace onto `target_tip` would change anything: `target_commit`,
    /// the stored one, isn't the tip, the local target can fast-forward to it, `HEAD` lacks it, or
    /// the local target is in a stack but has a history of its own.
    pub fn workspace_behind(
        &self,
        repo: &Repository,
        target_tip: gix::ObjectId,
        target_commit: gix::ObjectId,
    ) -> anyhow::Result<bool> {
        Ok(target_commit != target_tip
            || self.can_fast_forward_local_target
            || match repo.head_id() {
                Ok(head) => !repo.is_ancestor(target_tip, head.detach())?,
                Err(_) => false,
            }
            || self.has_unrelated_local_target(repo)?)
    }

    fn has_unrelated_local_target(&self, repo: &Repository) -> anyhow::Result<bool> {
        let Some(upstream) = self.target_upstream.as_ref().map(|it| &it.ref_name) else {
            return Ok(false);
        };
        let tracks_upstream =
            |segment: &Segment| segment.remote_tracking_ref_name.as_ref() == Some(upstream);
        let stack = (self.stacks.iter()).find(|stack| stack.segments.iter().any(tracks_upstream));
        // The commits above can be related to the upstream, once it was merged into them.
        let bottom =
            stack.and_then(|stack| stack.segments.iter().rev().find_map(|s| s.commits.last()));
        bottom.map_or(Ok(false), |commit| {
            crate::upstream_integration::never_shared_history(repo, commit.id, upstream.as_ref())
        })
    }

    /// The worktrees an update rebases onto `target_tip` that lack it.
    pub fn worktrees_behind(
        &self,
        repo: &Repository,
        target_tip: gix::ObjectId,
    ) -> anyhow::Result<Vec<&crate::worktrees::WorktreeInfo>> {
        let mut eligible_worktrees = self
            .worktrees
            .iter()
            .filter(|worktree| worktree.rebasable_base().is_some())
            .peekable();
        let mut behind = Vec::new();
        if eligible_worktrees.peek().is_none() {
            return Ok(behind);
        }

        let mut graph = repo.revision_graph()?;
        for worktree in eligible_worktrees {
            if !repo.is_ancestor_with_graph(target_tip, worktree.head, &mut graph)? {
                behind.push(worktree);
            }
        }
        Ok(behind)
    }

    /// Every lane, i.e. each stack followed by each worktree in tip order.
    ///
    /// A lane can only rest on a lane listed before it, so following [`Lane::rests_on`] always
    /// terminates.
    pub fn lanes(&self) -> impl Iterator<Item = Lane<'_>> {
        self.stacks.iter().map(branch::Stack::lane).chain(
            self.worktrees
                .iter()
                .map(crate::worktrees::WorktreeInfo::lane),
        )
    }

    /// The lane holding `branch` along with the index of the branch's segment, followed by each
    /// lane it [publishes onto](Self::publishes_onto) along with the index of the segment owning
    /// the commit rested on.
    ///
    /// The commit rested on may sit in the middle of that segment. The chain is empty if `branch`
    /// names no segment of any lane.
    pub fn lane_chain(&self, branch: &gix::refs::FullNameRef) -> Vec<(Lane<'_>, usize)> {
        let Some((lane, index)) =
            self.lane_and_segment(|segment| segment.ref_name() == Some(branch))
        else {
            return Vec::new();
        };
        let mut chain = vec![(lane, index)];
        chain.extend(self.lanes_to_publish_beneath(lane));
        chain
    }

    /// The commit in another lane that publishing `lane` builds on: the one it
    /// [rests on](Lane::rests_on), unless the target has that commit already. Then nothing below
    /// is left to publish, though the lanes still move together until an update.
    pub fn publishes_onto(&self, lane: Lane<'_>) -> Option<gix::ObjectId> {
        lane.rests_on.filter(|id| {
            !(self.lanes().flat_map(|lane| lane.segments))
                .flat_map(|segment| &segment.commits)
                .any(|c| c.id == *id && c.flags.contains(StackCommitFlags::Integrated))
        })
    }

    /// Those of [`Self::lanes_beneath()`] that `lane` [publishes onto](Self::publishes_onto).
    pub fn lanes_to_publish_beneath(&self, lane: Lane<'_>) -> Vec<(Lane<'_>, usize)> {
        self.lanes_down(lane, |lane| self.publishes_onto(lane))
    }

    /// The lanes `lane` rests on and moves with, nearest first, each along with the index of the
    /// segment owning the commit rested on.
    pub fn lanes_beneath(&self, lane: Lane<'_>) -> Vec<(Lane<'_>, usize)> {
        self.lanes_down(lane, |lane| lane.rests_on)
    }

    fn lanes_down(
        &self,
        lane: Lane<'_>,
        next: impl Fn(Lane<'_>) -> Option<gix::ObjectId>,
    ) -> Vec<(Lane<'_>, usize)> {
        let mut beneath = Vec::new();
        let mut below = next(lane);
        while let Some((lane, index)) = below.and_then(|id| {
            self.lane_and_segment(|segment| segment.commits.iter().any(|c| c.id == id))
        }) {
            beneath.push((lane, index));
            below = next(lane);
        }
        beneath
    }

    fn lane_and_segment(&self, matches: impl Fn(&Segment) -> bool) -> Option<(Lane<'_>, usize)> {
        self.lanes()
            .find_map(|lane| lane.segment_index(&matches).map(|index| (lane, index)))
    }

    /// The segments of every lane, i.e. of each stack and each worktree.
    pub(crate) fn lane_segments_mut(&mut self) -> impl Iterator<Item = &mut Vec<Segment>> {
        self.stacks
            .iter_mut()
            .map(|stack| &mut stack.segments)
            .chain(self.worktrees.iter_mut().map(|wt| &mut wt.segments))
    }

    /// Resolve each segment's forge review association from a cache-derived map,
    /// keyed by the short name of the segment's remote-tracking branch, like
    /// `origin/my-feature`.
    ///
    /// For active branches this remains a projection-time view of forge truth:
    /// an open review, or a review merged exactly at the branch's tip — the
    /// window between a merge and the fetch that lets integration detection
    /// catch up. A branch continued (or re-created) past a merge has a
    /// different tip and associates with nothing. An integrated branch instead
    /// keeps its stored review number — the settled review that landed it —
    /// with the cache as a migration fallback when no number has been
    /// persisted yet. A cache match on an otherwise metadata-less segment
    /// synthesizes metadata so single-branch mode surfaces the association
    /// too. `reviews_by_head` maps a remote-tracking short name to
    /// `(number, is open, merged head)`; build it from the forge cache at the
    /// call boundary so this crate stays free of DB and forge wiring.
    pub fn apply_forge_review_associations(
        &mut self,
        reviews_by_head: &std::collections::HashMap<String, (usize, bool, Option<String>)>,
    ) {
        for segment in self.lane_segments_mut().flatten() {
            let cached = (segment.remote_tracking_ref_name.as_ref())
                .and_then(|rtb| reviews_by_head.get(rtb.shorten().to_str().ok()?))
                .cloned();
            // The merged head is the review's PUSHED commit, so match the
            // tip's remote counterpart when it has one: a local rewrite
            // between push and merge must not break the window.
            let tip = segment
                .commits
                .first()
                .map(|commit| match commit.relation {
                    LocalCommitRelation::LocalAndRemote(remote_id) => remote_id.to_string(),
                    _ => commit.id.to_string(),
                })
                // A branch without commits points at its base, as one the target moved past does
                // while a worktree keeps it checked out.
                .or_else(|| segment.base.map(|id| id.to_string()));
            apply_review_to_metadata(
                &mut segment.metadata,
                cached,
                segment.push_status == crate::ui::PushStatus::Integrated,
                tip.as_deref(),
            );
        }
    }

    /// Enrich standard `RefInfo` output with Gerrit review metadata.
    ///
    /// The regular construction path has already computed stack shape, commit
    /// similarity, integration state, and ordinary push status from refs and
    /// graph reachability. Gerrit pushes do not update a branch remote-tracking
    /// ref in the same way a normal Git push does, so those graph-only signals
    /// are not enough to tell whether a local commit has already been accepted
    /// by Gerrit.
    ///
    /// For each local commit, this pass looks up its GitButler Change-Id in the
    /// Gerrit metadata table populated after successful pushes. A hit attaches
    /// the review URL and, unless the commit is already integrated, marks the
    /// commit as `LocalAndRemote(recorded_patchset_commit_id)`. If the recorded
    /// patchset id differs from the local commit id, the commit is treated as a
    /// rewritten patchset that would require another Gerrit push.
    fn apply_gerrit_metadata(
        &mut self,
        metadata: but_db::GerritMetadataHandle<'_>,
    ) -> anyhow::Result<()> {
        for segment in self.lane_segments_mut().flatten() {
            for commit in &mut segment.commits {
                let Some(meta) = metadata.get(&commit.change_id().to_string())? else {
                    continue;
                };
                commit.inner.gerrit_review_url = Some(meta.review_url);
                if !matches!(commit.relation, LocalCommitRelation::Integrated(_)) {
                    let remote_id =
                        gix::ObjectId::from_str(&meta.commit_id).with_context(|| {
                            format!(
                                "Gerrit metadata for change-id {} has invalid commit id",
                                meta.change_id
                            )
                        })?;
                    commit.relation = LocalCommitRelation::LocalAndRemote(remote_id);
                }
            }
            segment.push_status = gerrit_push_status(segment);
        }
        Ok(())
    }
}

/// Derive push status for a Gerrit-enriched segment.
///
/// Standard push status compares local branches with their remote-tracking
/// branches. Gerrit mode instead compares local commits with the patchset
/// commit ids recorded in Gerrit metadata. A matching id means the current
/// local commit is already pushed as-is, a different recorded id means the
/// local commit has been rewritten since the last Gerrit patchset, and a
/// local-only commit still needs to be pushed.
fn gerrit_push_status(segment: &crate::ref_info::Segment) -> PushStatus {
    let has_local_only = segment
        .commits
        .iter()
        .any(|commit| matches!(commit.relation, LocalCommitRelation::LocalOnly));
    let has_diverged = segment.commits.iter().any(|commit| {
        matches!(commit.relation, LocalCommitRelation::LocalAndRemote(remote_id) if commit.id != remote_id)
    });
    let all_pushed = segment.commits.iter().all(|commit| {
        matches!(commit.relation, LocalCommitRelation::LocalAndRemote(remote_id) if commit.id == remote_id)
    });

    if has_diverged {
        PushStatus::UnpushedCommitsRequiringForce
    } else if has_local_only {
        PushStatus::UnpushedCommits
    } else if all_pushed {
        PushStatus::NothingToPush
    } else {
        segment.push_status
    }
}

impl branch::Stack {
    fn try_from_graph_stack(
        stack: &but_graph::workspace::Stack,
        repo: &gix::Repository,
    ) -> anyhow::Result<Self> {
        let base = stack.base();
        let but_graph::workspace::Stack { segments, id } = stack;
        Ok(branch::Stack {
            id: *id,
            base,
            segments: segments
                .iter()
                .map(|s| crate::ref_info::Segment::try_from_graph_segment(s, repo))
                .collect::<anyhow::Result<_>>()?,
        })
    }
}

impl crate::ref_info::Segment {
    fn try_from_graph_segment(
        but_graph::workspace::StackSegment {
            ref_info,
            base,
            base_segment_id: _,
            remote_tracking_ref_name,
            remote_tracking_branch_segment_id: _,
            id,
            commits,
            commits_on_remote,
            commits_by_segment: _,
            metadata,
        }: &but_graph::workspace::StackSegment,
        repo: &gix::Repository,
    ) -> anyhow::Result<Self> {
        let mut commits: Vec<_> = commits
            .iter()
            .map(|c| LocalCommit::try_from_stack_commit(c, repo))
            .collect::<anyhow::Result<_>>()?;
        commits.retain(|c| !padding::is_padding_by_message(c.message.as_ref()));
        let commits_on_remote: Vec<_> = commits_on_remote
            .iter()
            .map(|c| {
                but_core::Commit::from_id(c.id.attach(repo)).map(crate::ref_info::Commit::from)
            })
            .collect::<Result<_, _>>()?;
        Ok(Self {
            ref_info: ref_info.clone(),
            id: *id,
            remote_tracking_ref_name: remote_tracking_ref_name.clone(),
            commits,
            commits_on_remote,
            metadata: metadata.clone(),
            base: *base,
            // To be set later.
            push_status: PushStatus::NothingToPush,
        })
    }
}

impl crate::worktrees::WorktreeInfo {
    fn try_from_graph_worktree(
        but_graph::workspace::WorktreeStack {
            name,
            ref_name,
            head,
            base,
            segments,
        }: &but_graph::workspace::WorktreeStack,
        repo: &gix::Repository,
    ) -> anyhow::Result<Self> {
        Ok(Self {
            name: name.clone(),
            ref_name: ref_name.clone(),
            head: *head,
            base: match *base {
                Some(WorktreeBase::InWorkspace(id)) => {
                    Some(WorktreeBase::InWorkspace(beneath_padding(id, repo)?))
                }
                Some(WorktreeBase::Outside(id)) => Some(WorktreeBase::Outside(id)),
                None => None,
            },
            segments: segments
                .iter()
                .map(|s| crate::ref_info::Segment::try_from_graph_segment(s, repo))
                .collect::<anyhow::Result<_>>()?,
        })
    }
}

fn beneath_padding(id: gix::ObjectId, repo: &gix::Repository) -> anyhow::Result<gix::ObjectId> {
    let commit = but_core::Commit::from_id(id.attach(repo))?;
    Ok(match commit.parents.as_slice() {
        [parent] if padding::is_padding_by_message(commit.message.as_ref()) => *parent,
        _ => id,
    })
}

/// The commit that `id` pads and that stands in for it in the rebase editor, or `id` if there's none.
///
/// There's none either if the padding commit has changes of its own, as they would get lost.
pub(crate) fn beneath_unchanged_padding(
    id: gix::ObjectId,
    repo: &gix::Repository,
) -> anyhow::Result<gix::ObjectId> {
    let beneath = beneath_padding(id, repo)?;
    // It's missing at the end of a shallow clone.
    if !repo.has_object(beneath)? {
        return Ok(id);
    }
    let tree = |id: gix::ObjectId| -> anyhow::Result<_> {
        but_core::Commit::from_id(id.attach(repo))?.tree_id_or_auto_resolution()
    };
    let is_unchanged = tree(beneath)? == tree(id)?;
    Ok(if is_unchanged { beneath } else { id })
}

impl LocalCommit {
    // Note that commit-relationships here don't see remotes.
    fn try_from_stack_commit(c: &StackCommit, repo: &gix::Repository) -> anyhow::Result<Self> {
        let StackCommit {
            id,
            parent_ids: _,
            flags,
            refs,
        } = c;
        use but_graph::workspace::StackCommitFlags;
        let mut inner: crate::ref_info::Commit = but_core::Commit::from_id(id.attach(repo))?.into();
        inner.refs = refs.clone();
        inner.flags = *flags;
        Ok(LocalCommit {
            inner,
            relation: if flags.contains(StackCommitFlags::Integrated) {
                LocalCommitRelation::Integrated(*id)
            } else if flags.contains(StackCommitFlags::ReachableByRemote) {
                LocalCommitRelation::LocalAndRemote(*id)
            } else {
                LocalCommitRelation::LocalOnly
            },
        })
    }
}

#[cfg(test)]
mod review_association_tests {
    use super::apply_review_to_metadata;
    use but_core::ref_metadata::Branch;

    fn branch_with_review(review: Option<usize>) -> Branch {
        let mut branch = Branch::default();
        branch.review.pull_request = review;
        branch
    }

    #[test]
    fn managed_segment_gets_the_matched_review() {
        let mut metadata = Some(branch_with_review(None));
        apply_review_to_metadata(&mut metadata, Some((42, true, None)), false, None);
        assert_eq!(metadata.unwrap().review.pull_request, Some(42));
    }

    #[test]
    fn ad_hoc_segment_synthesizes_metadata_on_a_match() {
        // Single-branch mode: no stored metadata, but a cache match still surfaces.
        let mut metadata = None;
        apply_review_to_metadata(&mut metadata, Some((7, true, None)), false, None);
        assert_eq!(metadata.expect("synthesized").review.pull_request, Some(7));
    }

    #[test]
    fn stale_stored_review_is_cleared_when_nothing_matches_an_active_segment() {
        let mut metadata = Some(branch_with_review(Some(99)));
        apply_review_to_metadata(&mut metadata, None, false, None);
        assert_eq!(
            metadata.expect("metadata kept").review.pull_request,
            None,
            "a closed/renamed review must not linger"
        );
    }

    #[test]
    fn ad_hoc_segment_without_a_match_stays_metadata_less() {
        let mut metadata = None;
        apply_review_to_metadata(&mut metadata, None, false, None);
        assert!(
            metadata.is_none(),
            "no match must not fabricate metadata on a plain branch"
        );
    }

    #[test]
    fn review_id_is_always_cleared() {
        let mut branch = Branch::default();
        branch.review.review_id = Some("stale".into());
        let mut metadata = Some(branch);
        apply_review_to_metadata(&mut metadata, Some((1, true, None)), false, None);
        assert!(metadata.unwrap().review.review_id.is_none());
    }

    #[test]
    fn integrated_segment_keeps_its_stored_review_without_a_cache_match() {
        let mut metadata = Some(branch_with_review(Some(99)));
        apply_review_to_metadata(&mut metadata, None, true, None);
        assert_eq!(metadata.unwrap().review.pull_request, Some(99));
    }

    #[test]
    fn integrated_segment_prefers_its_stored_review_over_a_cache_match() {
        let mut metadata = Some(branch_with_review(Some(99)));
        apply_review_to_metadata(&mut metadata, Some((42, false, None)), true, None);
        assert_eq!(metadata.unwrap().review.pull_request, Some(99));
    }

    #[test]
    fn integrated_segment_keeps_its_stored_review_even_over_an_open_cache_twin() {
        // A new open review from the same still-integrated head is unusual;
        // the stored number stays the landed identity until the branch leaves
        // integration, at which point the active rule associates the open one.
        let mut metadata = Some(branch_with_review(Some(99)));
        apply_review_to_metadata(&mut metadata, Some((42, true, None)), true, None);
        assert_eq!(metadata.unwrap().review.pull_request, Some(99));
    }

    #[test]
    fn settled_cache_review_without_a_tip_match_never_associates_with_an_active_segment() {
        // A branch continuing after its old review settled is new work; the
        // settled number must neither associate nor survive as stored state.
        let mut metadata = Some(branch_with_review(Some(99)));
        apply_review_to_metadata(&mut metadata, Some((42, false, None)), false, None);
        assert_eq!(metadata.unwrap().review.pull_request, None);
    }

    #[test]
    fn review_merged_at_the_branch_tip_associates_during_the_integration_lag() {
        // The window between a merge on the forge and the fetch that lets
        // integration detection catch up: the tip matching the merged head
        // proves the branch's exact state landed.
        let mut metadata = Some(branch_with_review(None));
        apply_review_to_metadata(
            &mut metadata,
            Some((42, false, Some("abc123abc123".into()))),
            false,
            Some("abc123abc123abc123abc123abc123abc123abc1"),
        );
        assert_eq!(metadata.unwrap().review.pull_request, Some(42));
    }

    #[test]
    fn review_merged_at_another_tip_never_associates_with_an_active_segment() {
        // Continued or re-created work: the branch moved past the merge.
        let mut metadata = Some(branch_with_review(Some(42)));
        apply_review_to_metadata(
            &mut metadata,
            Some((42, false, Some("abc123abc123".into()))),
            false,
            Some("fff999fff999fff999fff999fff999fff999fff9"),
        );
        assert_eq!(metadata.unwrap().review.pull_request, None);
    }

    #[test]
    fn settled_cache_review_is_the_fallback_for_an_integrated_segment_without_stored_identity() {
        let mut metadata = Some(branch_with_review(None));
        apply_review_to_metadata(&mut metadata, Some((42, false, None)), true, None);
        assert_eq!(metadata.unwrap().review.pull_request, Some(42));
    }
}

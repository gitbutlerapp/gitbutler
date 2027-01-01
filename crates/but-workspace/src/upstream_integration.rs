use std::collections::{HashMap, HashSet};

use anyhow::{Context, Result, bail};
use bstr::ByteSlice;

use but_core::{
    RefMetadata,
    branch::{canned_refname, find_unique_refname_excluding, only_follows_target, tips_since},
    commit::SignCommit,
    ref_metadata::ProjectMeta,
};
use but_graph::workspace::commit::is_managed_workspace_by_message;
use but_rebase::{
    commit::DateMode,
    graph_rebase::{
        Editor, GraphEditorOptions, LookupStep, Pick, Selector, Step, SuccessfulRebase, ToSelector,
        mutate::{InsertSide, RelativeTo, SegmentDelimiter, SelectorSet, SomeSelectors},
    },
};

use crate::editor_workspace::leave_unnecessary_workspace;
use crate::graph_manipulation::traverse_nodes;
use crate::ref_info::beneath_unchanged_padding;
use crate::resolve_tracking_branch_ref_name;
use but_core::changeset::{compute_upstream_commits_lut, identify_matching_content, squash_in_lut};

/// Whether a bottom most commit should be rebased, or a merge commit should be
/// created at the top of the commit run.
#[derive(Clone, Copy, PartialEq)]
pub enum BottomUpdateKind {
    /// Rebase the selected bottom-most commit onto the target branch.
    Rebase,
    /// Create a merge commit at the top of the selected stack.
    Merge,
}

pub struct BottomUpdate {
    pub kind: BottomUpdateKind,
    /// A pointer to one of the bottom most commits in a stack.
    pub selector: RelativeTo,
}

/// A merged-review-derived integration anchor.
///
/// The commit points to the review head that was merged upstream. When that commit is still
/// present in a local stack, everything reachable beneath it is considered integrated. The source
/// branch associates the review with a reference-only empty stack.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReviewIntegrationHint {
    /// The merged review head commit that should act as an integration anchor.
    pub head_commit_at_merge: gix::ObjectId,
    /// The forge source branch associated with the merged review.
    pub source_branch: String,
}

pub struct IntegrateUpstreamOutcome<'ws, 'meta, M: RefMetadata> {
    pub project_meta: ProjectMeta,
    pub rebase: SuccessfulRebase<'ws, 'meta, M>,
}

#[derive(Clone, Debug)]
struct AnnotatedNode {
    to_rebase: bool,
    historically_integrated: bool,
    content_integrated: bool,
    review_integrated: bool,
    /// Only set to Some on references. Set to Some(<reference getting
    /// integrated>) if all the nodes exclusive to the current reference are
    /// marked as content or historically integrated or if the reference itself
    /// is historically integrated.
    ///
    /// Can be a remote reference, so care out to be exercised to ensure we
    /// don't try deleting remote references unexpectedly.
    reference_integrated: Option<gix::refs::FullName>,
}

impl AnnotatedNode {
    fn new() -> Self {
        Self {
            to_rebase: false,
            historically_integrated: false,
            content_integrated: false,
            review_integrated: false,
            reference_integrated: None,
        }
    }

    fn is_integrated(&self) -> bool {
        self.historically_integrated || self.content_integrated || self.review_integrated
    }
}

/// Describes a sub-graph of commits from beneath workspace commit (or from HEAD
/// with a direct checkout) until the target commit or it's descendants.
#[derive(Clone, Debug)]
struct Stack {
    to_merge: bool,
    nodes: HashMap<Selector, AnnotatedNode>,
    heads: HashSet<Selector>,
    bottoms: HashSet<Selector>,
}

/// Integrate upstream changes into the workspace by either:
/// - Rebasing a stack onto `target` and dropping commits that are included
///   content-wise upstream.
/// - Merging upstream changes into a stack.
///
/// When workspace is checked out, a stacks are considered the subgraphs between
/// the ws commit and `target.sha`. Otherwise, a stack is considered all the
/// steps between the head commit and the `target.sha`.
///
/// A is a graph of commits. A stack may have multiple head commits (commits
/// with no children in the workspace), and multiple bottom commits (commits
/// whose first parent isn't in the workspace).
///
/// Updates are performed by specifying a particular update operation for a
/// particular bottom commit.
///
/// `target.ref` is the target branch's upstream or, when none is configured,
/// the local target branch itself.
///
/// All bottom commits can be updated by marking them to be rebased. If a stack
/// has one head and one bottom, it is eligible to have upstream merged into it.
///
/// ## Notes on the algorithm:
///
/// The algorithm works as follows:
///
/// ### Collecting the stacks:
/// - Stacks are identified as the separate sub-graphs between `workspace head`
///   and `target.sha`.
/// - Each node in a stack that is included in `target.ref` gets marked as
///   `historically_integrated`.
/// - Each node in a stack commit node that is determined to be
///   upstream-integrated gets marked as `content_integrated`.
/// - Any `Reference` or `None` node whose parents are all `content_integrated`
///   get marked as `contented_integrated`.
///
/// ### Resolving the updates
/// - We validate updates match a bottom in a stack, and that Merge updates are
///   only marked on stacks with one head and one bottom.
/// - For `Rebase` updates, we propagate a `to_rebase` flag to all the children
///   nodes of that bottom.
///
/// ### Performing merges
/// - We create a merge commit either the top `Pick` or `None` step, or beneath
///   the top `Reference` step.
///
/// ### Performing rebases
/// - We identify edges between commits that are not `historically_integrated`
///   and those that are. These edges get replaced with edges to `target.ref`
/// - A root commit of the local target that `target.ref` never had gets an edge to it.
/// - We replace all steps marked as `content_integrated` that are not
///   `historically_integrated` with `None` steps.
/// - Commits that aren't integrated stay, also when an integrated one is on top of them. Only an
///   integrated merge takes the side it merged with it, as those changes are upstream.
///
/// This variant uses no review hints; see [`integrate_upstream_with_hints()`] for those.
pub fn integrate_upstream<'ws, 'meta, M: RefMetadata>(
    workspace: &'ws mut but_graph::Workspace,
    meta: &'meta mut M,
    project_meta: ProjectMeta,
    repo: &gix::Repository,
    db: &'meta mut but_db::DbHandle,
    updates: Vec<BottomUpdate>,
) -> Result<IntegrateUpstreamOutcome<'ws, 'meta, M>> {
    integrate_upstream_with_hints(
        workspace,
        meta,
        project_meta,
        repo,
        db,
        updates,
        &[],
        SignCommit::IfSignCommitsEnabled,
        true,
    )
}

/// Like [`integrate_upstream()`], but accepts merged-review-derived integration
/// anchors to classify additional integrated history, and signs the rebased
/// commits according to `sign_commit`.
///
/// With `follow_checked_out_target`, the target's own local branch, checked out with no
/// commits of its own, moves to the target too, which no update in `updates` can do as it's
/// in no stack. Merged lanes that the workspace no longer lists can't be named either, and leave
/// it once an updated lane has their files. Without it, the branch and those lanes stay, as when
/// only linked worktrees update. Either way, a workspace that rests on just the stored target
/// moves along with it.
#[allow(clippy::too_many_arguments)]
pub fn integrate_upstream_with_hints<'ws, 'meta, M: RefMetadata>(
    workspace: &'ws mut but_graph::Workspace,
    meta: &'meta mut M,
    project_meta: ProjectMeta,
    repo: &gix::Repository,
    db: &'meta mut but_db::DbHandle,
    updates: Vec<BottomUpdate>,
    review_hints: &[ReviewIntegrationHint],
    sign_commit: SignCommit,
    follow_checked_out_target: bool,
) -> Result<IntegrateUpstreamOutcome<'ws, 'meta, M>> {
    if matches!(workspace.kind, but_graph::workspace::WorkspaceKind::AdHoc)
        && workspace.ref_name().is_none()
    {
        bail!("Operation not possible while HEAD is detached");
    }

    let target_sha = project_meta
        .target_commit_id
        .context("Cannot update a workspace without a target sha")?;
    let local_target = project_meta.target_ref_or_err()?.as_local_full_name_ref();
    if repo.try_find_reference(local_target)?.is_none() {
        bail!(
            "The configured target branch '{local_target}' is missing. Restore it or configure another target before pulling."
        );
    }
    // Without an upstream, the local target is all there is to integrate, e.g. after a local
    // `but merge` moved it.
    let target_ref = project_meta
        .remote_target_ref(repo)?
        .unwrap_or_else(|| local_target.to_owned());
    let mut target_ref_commit = repo
        .find_reference(target_ref.as_ref())?
        .peel_to_id()?
        .detach();
    let local_target_ref = Some(local_target.to_owned());
    // The commits beneath such a cutoff are local, but in no lane, so they would be lost.
    if target_ref.as_ref() != local_target
        && never_shared_history(repo, target_sha, target_ref.as_ref())?
    {
        bail!(
            "'{}' shares no history with the commits here. Fetch, then update again.",
            target_ref.shorten()
        );
    }

    let entrypoint = workspace.graph.entrypoint()?;
    let head_commit = entrypoint
        .commit()
        .context("Cannot update workspace without head commit")?;
    // The target reaches HEAD's commit, or did, so its branch has no commits of its own.
    let head_is_integrated = head_commit
        .flags
        .contains(but_graph::CommitFlags::Integrated)
        || is_or_was_upstream(repo, head_commit.id, target_sha, target_ref.as_ref())?;
    // The editor leaves out padding commits.
    let head_commit = repo.find_commit(beneath_unchanged_padding(head_commit.id, repo)?)?;
    let head_commit_id = head_commit.id;
    let head_is_workspace_commit = is_managed_workspace_by_message(head_commit.message_raw()?);
    let workspace_ref_name = workspace.ref_name().map(ToOwned::to_owned);
    let worktree_tips = workspace.graph.worktree_tips.clone();
    let resting_on_target = workspace.graph.resting_on_target.clone();
    let listed_lanes = (workspace.stacks.iter())
        .filter_map(|stack| stack.ref_name().map(ToOwned::to_owned))
        .collect::<HashSet<_>>();
    let direct_checkout_head_ref_name = if head_is_workspace_commit {
        None
    } else {
        repo.head_name()?
    };
    // The target's own local branch, checked out with no commits of its own, is in no stack,
    // so callers pass no update for it. It follows the target as the workspace commit does:
    // rebased by reference, it moves to the target and stays checked out.
    // Without an upstream the local target is the target itself, so there is nothing to follow.
    let mut updates = updates;
    if follow_checked_out_target
        && head_is_integrated
        && target_ref.as_ref() != local_target
        && let Some(head) = direct_checkout_head_ref_name.as_ref()
        && local_target_ref.as_ref() == Some(head)
        && !updates
            .iter()
            .any(|update| matches!(&update.selector, RelativeTo::Reference(name) if name == head))
    {
        updates.push(BottomUpdate {
            kind: BottomUpdateKind::Rebase,
            selector: RelativeTo::Reference(head.clone()),
        });
    }

    // The editor contains every segment in the graph; the target ref's segment
    // is reachable from HEAD and so is mutable by default.
    let mut editor = Editor::create_with_opts(
        workspace,
        meta,
        repo,
        db,
        &GraphEditorOptions {
            default_sign_commit: sign_commit,
            ..Default::default()
        },
    )?;

    let updates_with_selectors = updates
        .iter()
        .map(|update| Ok((update.selector.to_selector(&editor)?, update.kind)))
        .collect::<Result<Vec<_>, anyhow::Error>>()?;

    let direct_checkout_head_ref_selector = direct_checkout_head_ref_name
        .as_ref()
        .map(|head_ref_name| head_ref_name.to_selector(&editor))
        .transpose()?;
    let target_tips = tips_since(repo, target_ref.as_ref()).unwrap_or_default();
    let follows_target = |editor: &Editor<'_, '_, M>, name: &gix::refs::FullNameRef| {
        let (_, commit) = editor.find_reference_target(name)?;
        only_follows_target(repo, name, commit.id, target_ref.as_ref(), &target_tips)
    };
    let mut select_head_by_reference = match &direct_checkout_head_ref_name {
        Some(name) => follows_target(&editor, name.as_ref())?,
        None => false,
    };
    if let Some(head_ref_selector) = direct_checkout_head_ref_selector {
        for selector in editor.step_references(head_commit_id)? {
            if selector != head_ref_selector
                && matches!(
                    editor.lookup_step(selector)?,
                    Step::Reference { refname, .. }
                        if refname.category() == Some(gix::refs::Category::LocalBranch)
                            && !resting_on_target.contains(&refname)
                )
            {
                select_head_by_reference = true;
                break;
            }
        }
    }

    // Select an empty checked-out branch by reference so same-tip local refs retain their distinct
    // identities. A direct reference update has the same requirement; ordinary non-empty direct
    // checkouts stay on the existing commit-based path.
    let direct_checkout_ref_selector = if select_head_by_reference {
        direct_checkout_head_ref_selector
    } else {
        direct_checkout_head_ref_name
            .as_ref()
            .and_then(|head_ref_name| {
                updates
                    .iter()
                    .zip(&updates_with_selectors)
                    .find_map(|(update, (selector, _))| match &update.selector {
                        RelativeTo::Reference(ref_name) if ref_name == head_ref_name => {
                            Some(*selector)
                        }
                        _ => None,
                    })
            })
    };

    let target_ref_selector = target_ref.to_selector(&editor)?;
    let target_sha_selector = target_sha.to_selector(&editor)?;
    // A fetch can move the upstream once the graph is built. What it brought then waits for the
    // next update. If a local target moved, the rebase would move it back, so look up the live
    // commit instead, which fails as the graph lacks it.
    let local_tip = repo.find_reference(local_target)?.peel_to_id()?.detach();
    let local_target_moved = (editor.find_reference_target(local_target))
        .is_ok_and(|(_, commit)| commit.id != local_tip);
    if target_ref.category() != Some(gix::refs::Category::LocalBranch) && !local_target_moved {
        target_ref_commit = editor.find_reference_target(target_ref.as_ref())?.1.id;
    }
    let target_ref_commit_selector = target_ref_commit.to_selector(&editor)?;

    let from_target_ref = traverse_nodes(&editor, target_ref_selector)?;
    let mut from_target_sha = traverse_nodes(&editor, target_sha_selector)?;
    from_target_sha.extend(editor.step_references(target_sha_selector)?);

    let worktree_heads = worktree_tips
        .iter()
        .map(|tip| match &tip.ref_name {
            Some(ref_name) => ref_name.to_selector(&editor),
            None => editor.select_commit(beneath_unchanged_padding(tip.id, repo)?),
        })
        .collect::<Result<Vec<_>>>()?;

    let direct_checkout_head = match direct_checkout_ref_selector {
        Some(selector) => selector,
        None => editor.select_commit(head_commit_id)?,
    };

    let mut stacks = collect_stacks(
        head_commit,
        head_is_workspace_commit,
        direct_checkout_head,
        worktree_heads.clone(),
        &editor,
        from_target_sha,
        from_target_ref.clone(),
        target_sha,
        target_ref.as_ref(),
        target_ref_commit,
        review_hints,
    )?;

    // These have no commits that could have landed, so they move along instead of being removed.
    let mut following_target = HashSet::new();
    for (selector, attrs) in stacks.iter().flat_map(|stack| &stack.nodes) {
        if let Some(name) = &attrs.reference_integrated
            && follows_target(&editor, name.as_ref())?
        {
            following_target.insert(*selector);
        }
    }

    // Validate described updates and find commits to rebase
    for stack in &mut stacks {
        let relevant_updates = updates_with_selectors
            .iter()
            .filter(|(s, _)| stack.bottoms.contains(s))
            .collect::<Vec<_>>();

        if relevant_updates
            .iter()
            .any(|(_, kind)| *kind == BottomUpdateKind::Merge)
        {
            if relevant_updates.len() > 1 {
                bail!("Found multiple updates for a stack using the merge strategy");
            }
            if stack.heads.len() != 1 || stack.bottoms.len() != 1 {
                bail!(
                    "Merge strategy must only be used on stacks with one head and one bottom commit"
                );
            }

            stack.to_merge = true
        } else {
            // currently the only other kind is rebase.
            let mut tips = relevant_updates.iter().map(|(s, _)| *s).collect::<Vec<_>>();
            let mut seen = tips.iter().cloned().collect::<HashSet<_>>();

            while let Some(tip) = tips.pop() {
                for c in editor
                    .direct_children(tip)?
                    .iter()
                    .filter_map(|(c, _)| stack.nodes.contains_key(c).then_some(*c))
                {
                    if seen.insert(c) {
                        tips.push(c);
                    }
                }
            }

            for seen in seen {
                if let Some(attrs) = stack.nodes.get_mut(&seen) {
                    attrs.to_rebase = true;
                }
            }
        }
    }

    // Determine which stacks (or branches) are integrated, and remove them from the workspace
    // if any.
    let workspace_commit_selector = head_is_workspace_commit
        .then(|| editor.select_commit(head_commit_id))
        .transpose()?;
    let mut fully_integrated_workspace_parents = HashSet::new();
    let mut direct_checkout_replacement_ref: Option<(Selector, gix::refs::FullName)> = None;
    let mut selected_stack_nodes = HashSet::new();
    for stack in &stacks {
        let is_selected = stack.nodes.values().any(|attrs| attrs.to_rebase)
            || stack.to_merge
            || updates_with_selectors
                .iter()
                .any(|(selector, _)| stack.bottoms.contains(selector));
        let is_fully_integrated = stack
            .nodes
            .values()
            .all(|attrs| attrs.is_integrated() || attrs.reference_integrated.is_some());
        if is_selected {
            selected_stack_nodes.extend(stack.nodes.keys().copied());
        }

        if is_selected && is_fully_integrated {
            // If we're not in the managed workspace, we haven't determined a
            // ref replacement yet and we were checked out on a local branch.
            if !head_is_workspace_commit
                && stack.heads.contains(&direct_checkout_head)
                && !following_target.contains(&direct_checkout_head)
                && direct_checkout_replacement_ref.is_none()
                && let Some(head_ref_name) = direct_checkout_head_ref_name.as_ref()
                && should_delete_integrated_local_branch(
                    head_ref_name.as_ref(),
                    target_ref.as_ref(),
                    local_target_ref.as_ref().map(|name| name.as_ref()),
                )
            {
                direct_checkout_replacement_ref = Some(replace_checkout_ref_with_fallback(
                    &mut editor,
                    repo,
                    head_ref_name.as_ref(),
                    target_ref_commit_selector,
                    local_target_ref.as_ref().map(|name| name.as_ref()),
                )?);
            }
            // A fully integrated lane can be headed by the upstream reference itself, or by a commit.
            // Disconnecting its workspace edge must not be confused with deleting the ref.
            fully_integrated_workspace_parents
                .extend(stack.heads.difference(&following_target).copied());
        }

        // Remove integrated refs from the workspace and from git, whether or not their stack is
        // rebased. A checked-out ref is replaced instead, which moves its checkout, so only when
        // its stack is.
        for (selector, attrs) in &stack.nodes {
            if following_target.contains(selector) {
                if is_selected {
                    // Only the target's own line goes back to where the branch was. Anything else
                    // on top, like the workspace commit, moves with it.
                    let children = (editor.direct_children(*selector)?.into_iter())
                        .map(|(child, _)| child)
                        .filter(|child| from_target_ref.contains(child))
                        .collect::<Vec<_>>();
                    let children = if children.is_empty() {
                        SelectorSet::None
                    } else {
                        SelectorSet::Some(SomeSelectors::new(children)?)
                    };
                    move_ref_to_target_tip(
                        &mut editor,
                        *selector,
                        target_ref_commit_selector,
                        children,
                    )?;
                }
                continue;
            }
            if worktree_heads.contains(selector) {
                if is_selected
                    && let Some(ref_name) = attrs.reference_integrated.as_ref()
                    && should_delete_integrated_local_branch(
                        ref_name.as_ref(),
                        target_ref.as_ref(),
                        local_target_ref.as_ref().map(|name| name.as_ref()),
                    )
                {
                    replace_checkout_ref_with_fallback(
                        &mut editor,
                        repo,
                        ref_name.as_ref(),
                        target_ref_commit_selector,
                        None,
                    )?;
                }
                continue;
            }
            if let Some(ref_name) = attrs.reference_integrated.as_ref()
                && should_delete_integrated_local_branch(
                    ref_name.as_ref(),
                    target_ref.as_ref(),
                    local_target_ref.as_ref().map(|name| name.as_ref()),
                )
            {
                if direct_checkout_replacement_ref
                    .as_ref()
                    .is_some_and(|(replacement_selector, _)| replacement_selector == selector)
                    || (!is_selected && direct_checkout_head_ref_name.as_ref() == Some(ref_name))
                {
                    continue;
                }
                editor.replace_with_none(*selector)?;
            }
        }
    }

    // Disconnect all stack heads from the workspace commit, if any.
    if let Some(workspace_commit_selector) = workspace_commit_selector {
        for selector in &fully_integrated_workspace_parents {
            editor.remove_edges(workspace_commit_selector, *selector)?;
        }
        // The workspace doesn't list a parent that the stored target has, such as a merged branch
        // whose name is gone, so callers can't select it. Listed branches without commits can be
        // there as well, and those stay.
        let parents = editor.direct_parents(workspace_commit_selector)?;
        let is_only_parent = parents.len() == 1;
        let mut leftovers = Vec::new();
        for (parent, order) in &parents {
            let Some(commit) = selector_commit_id(&editor, *parent)? else {
                continue;
            };
            // A workspace that is already on the target has nothing to update.
            let is_current = is_only_parent && commit == target_ref_commit;
            if is_current || selected_stack_nodes.contains(parent) {
                continue;
            }
            // Resting on just the stored target, the workspace moves along with it, listed or not,
            // or its files would be those of the old target.
            let rests_on_target = is_only_parent && commit == target_sha;
            let is_listed = matches!(
                editor.lookup_step(*parent)?,
                Step::Reference { refname, .. } if listed_lanes.contains(&refname)
            );
            if rests_on_target
                || (follow_checked_out_target
                    && !is_listed
                    && repo.is_ancestor(commit, target_sha)?)
            {
                leftovers.push((*parent, *order));
            }
        }
        let has_lanes = leftovers.len() < parents.len();
        let has_updated_lane = (parents.iter()).any(|(p, _)| selected_stack_nodes.contains(p));
        // The files of leftovers are in the target, so something has to bring that in.
        if has_updated_lane || !has_lanes {
            for (parent, _) in &leftovers {
                editor.remove_edges(workspace_commit_selector, *parent)?;
            }
        }
        if !has_lanes {
            if let Some((_, order)) = leftovers.first() {
                editor.add_edge(workspace_commit_selector, target_ref_selector, *order)?;
            } else if !fully_integrated_workspace_parents.is_empty() {
                // A managed workspace must not become empty. Prefer the local target for its
                // checkout, falling back to a uniquely named canned branch, just like a fully
                // integrated direct checkout.
                let workspace_ref_name = workspace_ref_name
                    .as_ref()
                    .map(|name| name.as_ref())
                    .context("Managed workspace has no reference")?;
                replace_checkout_ref_with_fallback(
                    &mut editor,
                    repo,
                    workspace_ref_name,
                    target_ref_commit_selector,
                    local_target_ref.as_ref().map(|name| name.as_ref()),
                )?;
            }
        }
    }

    for stack in &stacks {
        if stack.to_merge {
            let head = stack
                .heads
                .iter()
                .next()
                .context("BUG: Head should exist")?;
            let head_step = editor.lookup_step(*head)?;

            let insert_side = match head_step {
                Step::Pick(_) | Step::None => InsertSide::Above,
                Step::Reference { .. } => InsertSide::Below,
            };

            let mut merge_commit = editor.empty_commit()?;
            merge_commit.message = format!("Merge {target_ref} into merge").into();
            let merge_commit =
                editor.new_commit(merge_commit, DateMode::CommitterKeepAuthorKeep)?;
            let merge_commit = editor.insert(
                *head,
                Step::Pick(Pick::new_untracked_pick(merge_commit)),
                insert_side,
            )?;
            editor.add_edge(merge_commit, target_ref_selector, 1)?;
        } else {
            let mut edges_to_replace = HashSet::new();

            // What an integrated merge adds to its first parent is upstream, so drop the others.
            // If the first parent isn't rebased, the merge stays to bring in the target instead.
            let mut merges_to_keep = HashSet::new();
            for (node, attrs) in &stack.nodes {
                if !attrs.to_rebase || !attrs.is_integrated() || attrs.historically_integrated {
                    continue;
                }
                let parents = parents_in_order(&editor, *node)?;
                let Some((first, others)) = parents.split_first() else {
                    continue;
                };
                let is_first_rebased = (stack.nodes.get(first))
                    .is_none_or(|attrs| attrs.to_rebase || attrs.historically_integrated);
                for parent in others {
                    if is_first_rebased {
                        editor.remove_edges(*node, *parent)?;
                    } else {
                        edges_to_replace.insert((*node, *parent));
                        merges_to_keep.insert(*node);
                    }
                }
            }

            // Everything on top of a commit that isn't integrated, which includes integrated ones.
            // Merges don't count, as they only combine other commits.
            let mut above_unintegrated = HashSet::new();
            let mut tips = Vec::new();
            for (node, attrs) in &stack.nodes {
                if !attrs.is_integrated()
                    && matches!(editor.lookup_step(*node)?, Step::Pick(_))
                    && editor.direct_parents(*node)?.len() < 2
                {
                    tips.push(*node);
                }
            }
            while let Some(tip) = tips.pop() {
                for (child, _) in editor.direct_children(tip)? {
                    if stack.nodes.contains_key(&child) && above_unintegrated.insert(child) {
                        tips.push(child);
                    }
                }
            }

            // Currently, if I have a diamond (A<-B, A<-C, B<-D, C<-D), and `C`
            // was historically integrated, we end up with both `B` and `D` with
            // a graph (target<-B, target<-D, B<-D).
            //
            // The edge `target<-D` is superfluous.
            //
            // We should be able to drop edges under the following condition:
            // "If a commit that has an edge we would consider re-parenting; if
            // it has a parent commit that also has an edge that we're going to
            // re-parent to pointing to target, we drop this commit's edge
            // instead"
            for (node, attrs) in stack.nodes.iter() {
                if !attrs.to_rebase {
                    continue;
                };
                if attrs.historically_integrated {
                    continue;
                };
                let step = editor.lookup_step(*node)?;
                if attrs.is_integrated() && !merges_to_keep.contains(node) {
                    editor.replace_with_none(*node)?;
                }

                let parents = editor.direct_parents(*node)?;
                // A root has no edge to replace. One that isn't and wasn't in the local target is
                // unrelated to the target on purpose, like that of a `gh-pages` branch.
                if parents.is_empty()
                    && let Step::Pick(Pick { id: root, .. }) = step
                    && never_shared_history(repo, root, target_ref.as_ref())?
                    && !never_shared_history(repo, root, local_target)?
                {
                    editor.add_edge(*node, target_ref_selector, 0)?;
                }
                for (parent, _) in parents {
                    let Some(p_attrs) = stack.nodes.get(&parent) else {
                        edges_to_replace.insert((*node, parent));
                        continue;
                    };

                    if p_attrs.is_integrated() && !above_unintegrated.contains(&parent) {
                        edges_to_replace.insert((*node, parent));
                    }
                }
            }

            for (child, parent) in edges_to_replace {
                let is_checked_out_ref = !head_is_workspace_commit
                    && matches!(
                        editor.lookup_step(child)?,
                        Step::Reference { refname, .. }
                            if direct_checkout_head_ref_name.as_ref() == Some(&refname)
                    );
                if is_checked_out_ref {
                    // The target reference can sit on top of the checked-out branch, so using it as
                    // the parent could make a cycle. Use the target's tip commit instead.
                    // Disconnect the branch while it still has its parent, because that's where its
                    // children, such as the target reference, move to.
                    move_ref_to_target_tip(
                        &mut editor,
                        child,
                        target_ref_commit_selector,
                        SelectorSet::All,
                    )?;
                    continue;
                }

                let removed = editor.remove_edges(child, parent)?;
                // Add back the lowest ordered parent that was removed.
                // We could add back multiple, but it's likely unintentional
                // that there were two parents in the first place.
                if let Some(removed) = removed.iter().min() {
                    editor.add_edge(child, target_ref_selector, *removed)?;
                }
            }

            // Without the integrated commits in between, two parents of a merge can end up being
            // the same commit. Make the second one the target instead.
            for (node, attrs) in &stack.nodes {
                if !attrs.to_rebase || attrs.is_integrated() {
                    continue;
                }
                let parents = parents_in_order(&editor, *node)?;
                if parents.len() < 2 {
                    continue;
                }
                let mut commits = HashSet::new();
                for parent in parents {
                    let commit = match editor.lookup_step(parent)? {
                        Step::Pick(_) => Some(parent),
                        _ => editor.commit_parents(parent)?.first().copied(),
                    };
                    if !commits.insert(commit)
                        && let Some(order) = editor.remove_edges(*node, parent)?.first()
                    {
                        editor.add_edge(*node, target_ref_selector, *order)?;
                    }
                }
            }
        }
    }

    let mut project_meta = project_meta;
    project_meta.target_commit_id = Some(target_ref_commit);
    editor.use_union_merge_driver();
    let mut rebase = leave_unnecessary_workspace(editor.rebase()?.into_editor())?;
    // Materializing re-projects the workspace from the graph's own project meta, and the
    // dry-run overlay reads its target from there too. Without this the outcome is projected
    // against the old base, with the target's commits folded into the stacks as integrated.
    rebase.project_meta_mut().target_commit_id = project_meta.target_commit_id;
    Ok(IntegrateUpstreamOutcome {
        project_meta,
        rebase,
    })
}

/// Whether `commit` has no commit in common with `upstream`, nor with where `upstream` was before,
/// as far back as its reflog goes.
///
/// That's so for local commits if someone else's first commit got upstream before them. It isn't
/// for history that was upstream until an unrelated one replaced it, as the reflog still has that.
pub fn never_shared_history(
    repo: &gix::Repository,
    commit: gix::ObjectId,
    upstream: &gix::refs::FullNameRef,
) -> Result<bool> {
    let tip = repo.find_reference(upstream)?.peel_to_id()?.detach();
    // What a shallow clone leaves out can be what they share.
    if repo.is_shallow()? || repo.merge_base(commit, tip)?.is_some() {
        return Ok(false);
    }
    let tips = tips_so_far(repo, upstream)?;
    Ok(repo.merge_bases_many(commit, &tips)?.is_empty())
}

/// Whether `commit` is or was in `upstream`, so that a branch pointing to it follows the upstream.
///
/// It has to be in `cutoff`, as what's above that is the user's own, even if it was pushed once.
/// And the reflog must know the cutoff, as one from before there was an upstream is local.
fn is_or_was_upstream(
    repo: &gix::Repository,
    commit: gix::ObjectId,
    cutoff: gix::ObjectId,
    upstream: &gix::refs::FullNameRef,
) -> Result<bool> {
    Ok(repo.is_ancestor(commit, cutoff)? && has_or_had(repo, upstream, cutoff)?)
}

/// Whether `commit` is in `reference`, or was as far back as its reflog goes.
fn has_or_had(
    repo: &gix::Repository,
    reference: &gix::refs::FullNameRef,
    commit: gix::ObjectId,
) -> Result<bool> {
    let bases = repo.merge_bases_many(commit, &tips_so_far(repo, reference)?)?;
    Ok(bases.iter().any(|base| *base == commit))
}

/// Where `reference` is, and was before as far back as its reflog goes.
pub(crate) fn tips_so_far(
    repo: &gix::Repository,
    reference: &gix::refs::FullNameRef,
) -> Result<Vec<gix::ObjectId>> {
    let mut reference = repo.find_reference(reference)?;
    let mut tips = vec![reference.peel_to_id()?.detach()];
    let mut log = reference.log_iter();
    for line in log.rev()?.into_iter().flatten().flatten() {
        if repo.try_find_header(line.previous_oid)?.is_some() {
            tips.push(line.previous_oid);
        }
    }
    Ok(tips)
}

#[allow(clippy::too_many_arguments)]
fn collect_stacks<'ws, 'meta, M: RefMetadata>(
    head_commit: gix::Commit<'_>,
    head_is_workspace_commit: bool,
    direct_checkout_head: Selector,
    worktree_heads: Vec<Selector>,
    editor: &Editor<'ws, 'meta, M>,
    from_target_sha: HashSet<Selector>,
    from_target_ref: HashSet<Selector>,
    target_sha: gix::ObjectId,
    target_ref_name: &gix::refs::FullNameRef,
    target_ref_commit: gix::ObjectId,
    review_hints: &[ReviewIntegrationHint],
) -> Result<Vec<Stack>> {
    let direct_checkout_head_commit_id = head_commit.id;
    let checkout_heads = if head_is_workspace_commit {
        editor
            .direct_parents(head_commit.id)?
            .into_iter()
            .map(|(c, _)| c)
            .collect()
    } else {
        vec![direct_checkout_head]
    };
    let mut stacks = checkout_heads
        .into_iter()
        .chain(worktree_heads)
        .map(|head| Stack {
            to_merge: false,
            nodes: HashMap::from([(head, AnnotatedNode::new())]),
            heads: HashSet::from([head]),
            bottoms: HashSet::new(),
        })
        .collect::<Vec<_>>();
    for stack in &mut stacks {
        let mut tips = stack.nodes.keys().copied().collect::<Vec<_>>();

        while let Some(tip) = tips.pop() {
            for (parent, _order) in editor.direct_parents(tip)? {
                if from_target_sha.contains(&parent) {
                    continue;
                }

                if stack.nodes.insert(parent, AnnotatedNode::new()).is_none() {
                    tips.push(parent);
                }
            }
        }
    }
    let mut output_stacks = vec![];
    while let Some(mut out) = stacks.pop() {
        for bix in (0..stacks.len()).rev() {
            #[expect(clippy::indexing_slicing)]
            if out.nodes.keys().any(|o| stacks[bix].nodes.contains_key(o)) {
                let b = stacks.swap_remove(bix);

                out.nodes.extend(b.nodes);
                out.heads.extend(b.heads);
            }
        }

        output_stacks.push(out);
    }

    let upstream_selectors = from_target_ref
        .iter()
        .filter_map(|s| (!from_target_sha.contains(s)).then_some(*s))
        .collect::<Vec<_>>();
    let upstream_selectors = if upstream_selectors.is_empty() {
        from_target_ref.iter().copied().collect()
    } else {
        upstream_selectors
    };
    let upstream_commits = commit_ids(editor, upstream_selectors)?;
    let mut workspace_selectors = HashSet::new();
    for stack in &output_stacks {
        workspace_selectors.extend(stack.nodes.keys());
    }
    let upstream_lut = compute_upstream_commits_lut(editor.repo(), &upstream_commits)?;
    let matches_by_workspace_commit = identify_matching_content(
        editor.repo(),
        &upstream_lut,
        &commit_ids(editor, workspace_selectors)?,
    )?;

    // Without an upstream the target is a local branch whose segment owns its tip, so branches on
    // that commit are stacked on the target's ref step, while a remote-tracking target ref would
    // sit above them. Such a branch begins at that step.
    let local_target_step = (target_ref_name.category() == Some(gix::refs::Category::LocalBranch))
        .then(|| target_ref_name.to_owned().to_selector(editor))
        .transpose()?;

    let repo = editor.repo();
    let mut graph = None;
    let mut target_contains = |remote_tip_id| {
        // Only open the cache if an empty branch reaches the ancestry check; failures are best-effort.
        let Ok(graph) = graph.get_or_insert_with(|| repo.revision_graph()) else {
            return false;
        };
        repo.is_ancestor_with_graph(remote_tip_id, target_ref_commit, graph)
            .unwrap_or(false)
    };

    for stack in &mut output_stacks {
        let Stack { nodes, bottoms, .. } = stack;

        for node in nodes.keys() {
            // A merge can have its other parents in the stack, but a lane follows only first parents.
            if parents_in_order(editor, *node)?
                .first()
                .is_none_or(|p| !nodes.contains_key(p) || Some(*p) == local_target_step)
            {
                bottoms.insert(*node);
            }
        }

        for (node, attrs) in nodes.iter_mut() {
            let step = editor.lookup_step(*node)?;
            let is_local_reference = matches!(
                &step,
                Step::Reference { refname, .. }
                    if refname.category() == Some(gix::refs::Category::LocalBranch)
            );
            if from_target_ref.contains(node)
                && !(!head_is_workspace_commit && is_local_reference && stack.heads.contains(node))
            {
                attrs.historically_integrated = true;
            }

            if let Step::Pick(Pick { id, .. }) = step
                && matches_by_workspace_commit.contains_key(&id)
            {
                attrs.content_integrated = true;
            }
        }

        apply_review_integration_hints(editor, stack, review_hints)?;

        let reference_nodes = stack
            .nodes
            .keys()
            .filter_map(|n| {
                editor
                    .lookup_step(*n)
                    .map(|step| match step {
                        Step::Reference { refname, .. } => Some((*n, refname)),
                        _ => None,
                    })
                    .transpose()
            })
            .collect::<Result<HashMap<_, _>>>()?;

        // Identify whether all the commits that are exclusively referenced by a
        // given reference in the stack are all integrated upstream.
        //
        // If all the commits are integrated, or if the reference itself is
        // considered historically integrated, we set the `reference_integrated`
        // flag which flags the reference for deletion, if it's a selected
        // target to be updated.
        //
        // A commit can head the stack instead, as when its branch was deleted, so start there too.
        let commit_heads = (stack.heads.iter()).filter(|head| !reference_nodes.contains_key(head));
        for r_sel in reference_nodes.keys().chain(commit_heads) {
            let r_name = reference_nodes.get(r_sel);
            let mut tips = vec![*r_sel];
            let mut seen = tips.iter().cloned().collect::<HashSet<_>>();
            let mut members = Vec::from_iter(r_name.is_none().then_some(*r_sel));
            let mut passed_through_references = Vec::new();
            let mut linear = true;
            let mut base = None;

            while let Some(tip) = tips.pop() {
                let parents = editor.direct_parents(tip)?;
                if parents.len() != 1 {
                    linear = false;
                }
                for (parent, _) in parents {
                    // Another local branch below is where this one starts, but the commits
                    // below a local target's step are this branch's own (see `local_target_step`).
                    if !stack.nodes.contains_key(&parent)
                        || (Some(parent) != local_target_step
                            && reference_nodes.get(&parent).is_some_and(|parent_ref| {
                                parent_ref.category() == Some(gix::refs::Category::LocalBranch)
                            }))
                    {
                        base = Some(parent);
                        continue;
                    }
                    if seen.insert(parent) {
                        if reference_nodes.contains_key(&parent) {
                            passed_through_references.push(parent);
                        } else {
                            members.push(parent);
                        }
                        tips.push(parent);
                    }
                }
            }

            let traversed_commits = !members.is_empty();
            let mut all_integrated = members.iter().all(|m| {
                stack
                    .nodes
                    .get(m)
                    .is_some_and(|attrs| attrs.is_integrated())
            });
            let is_local_reference = r_name
                .is_some_and(|name| name.category() == Some(gix::refs::Category::LocalBranch));
            let is_tip = is_local_reference || stack.heads.contains(r_sel);

            // Commits the target has itself are no work of the branch, like those it was started on.
            let own = (members.iter())
                .position(|member| from_target_ref.contains(member))
                .unwrap_or(members.len());
            if is_tip
                && own > 1
                && !all_integrated
                && linear
                && let Some(base) = members.get(own).copied().or(base)
                && let (Some(base_id), Some(top_id)) = (
                    selector_commit_id(editor, base)?,
                    selector_commit_id(editor, *r_sel)?,
                )
                && squash_in_lut(editor.repo(), &upstream_lut, base_id, top_id)?.is_some()
            {
                all_integrated = true;
                for member in &members {
                    if let Some(attrs) = stack.nodes.get_mut(member) {
                        attrs.content_integrated = true;
                    }
                }
            }

            if is_tip && traversed_commits && all_integrated {
                for passed_sel in &passed_through_references {
                    if let (Some(node), Some(passed_name)) = (
                        stack.nodes.get_mut(passed_sel),
                        reference_nodes.get(passed_sel),
                    ) {
                        node.reference_integrated = Some(passed_name.clone());
                    }
                }
            }

            let Some(node) = stack.nodes.get_mut(r_sel) else {
                continue;
            };
            if traversed_commits {
                // The remote-tip check is only an empty-segment fallback. Once
                // we have traversed local commits, those commits decide whether
                // the segment is integrated so local work ahead of its tracking
                // branch is not discarded.
                if all_integrated {
                    node.reference_integrated = r_name.cloned();
                }
                continue;
            }
            let Some(r_name) = r_name else { continue };

            let remote_tip_integrated = empty_local_reference_remote_tip_integrated(
                editor,
                *r_sel,
                r_name.as_ref(),
                &reference_nodes,
                &from_target_ref,
                target_sha,
                target_ref_name,
                target_ref_commit,
                &mut target_contains,
            )?;
            if !head_is_workspace_commit && stack.heads.contains(r_sel) && is_local_reference {
                // A local ref pointing to target-reachable history is not by itself evidence that
                // the branch was integrated. For an empty local segment, require branch-specific
                // evidence from its configured remote-tracking ref or its associated merged
                // review.
                let review_integrated =
                    configured_tracking_branch_short_name(editor.repo(), r_name.as_ref())
                        .is_some_and(|pushed_branch| {
                            review_hints_match_pushed_branch(
                                review_hints,
                                &pushed_branch,
                                direct_checkout_head_commit_id,
                            )
                        });
                if remote_tip_integrated || review_integrated {
                    node.reference_integrated = Some(r_name.clone());
                }
            } else if node.is_integrated() || remote_tip_integrated {
                node.reference_integrated = Some(r_name.clone());
            }
        }
    }

    Ok(output_stacks)
}

/// Return the configured remote/pushed branch name without requiring its tracking ref to exist.
/// Forge hosts commonly delete merged source branches, while the local branch configuration stays.
fn configured_tracking_branch_short_name(
    repo: &gix::Repository,
    ref_name: &gix::refs::FullNameRef,
) -> Option<String> {
    let remote_ref_name = repo
        .branch_remote_tracking_ref_name(ref_name, gix::remote::Direction::Fetch)
        .transpose()
        .ok()
        .flatten()?;
    let (_, short_name) = but_core::extract_remote_name_and_short_name(
        remote_ref_name.as_ref(),
        &repo.remote_names(),
    )?;
    short_name.to_str().ok().map(ToOwned::to_owned)
}

/// Match the forge's source branch and review head against the checked-out branch. A uniquely
/// matching `owner:branch` fork head is accepted, while ambiguous fork heads remain conservative.
fn review_hints_match_pushed_branch(
    review_hints: &[ReviewIntegrationHint],
    pushed_branch: &str,
    branch_tip: gix::ObjectId,
) -> bool {
    if review_hints
        .iter()
        .any(|hint| hint.source_branch == pushed_branch && hint.head_commit_at_merge == branch_tip)
    {
        return true;
    }

    let mut fork_matches = review_hints.iter().filter(|hint| {
        hint.head_commit_at_merge == branch_tip
            && hint
                .source_branch
                .rsplit_once(':')
                .is_some_and(|(_, branch)| branch == pushed_branch)
    });
    fork_matches.next().is_some() && fork_matches.next().is_none()
}

/// Return `true` if an empty local branch can be treated as integrated because
/// its tracking branch tip is already contained in the target branch.
///
/// Empty branch segments have no local commits to compare content-wise, so this
/// looks at the branch's configured remote-tracking ref instead. The check is
/// deliberately conservative: it only applies to local branches, ignores the
/// target branch itself, rejects stale tracking refs that still point at the old
/// target, and preserves an empty branch if it sits on top of another local
/// branch that is not itself target-integrated.
#[allow(clippy::too_many_arguments)]
fn empty_local_reference_remote_tip_integrated<'ws, 'meta, M: RefMetadata>(
    editor: &Editor<'ws, 'meta, M>,
    selector: Selector,
    ref_name: &gix::refs::FullNameRef,
    reference_nodes: &HashMap<Selector, gix::refs::FullName>,
    from_target_ref: &HashSet<Selector>,
    target_sha: gix::ObjectId,
    target_ref_name: &gix::refs::FullNameRef,
    target_ref_commit: gix::ObjectId,
    target_contains: impl FnOnce(gix::ObjectId) -> bool,
) -> Result<bool> {
    if ref_name.category() != Some(gix::refs::Category::LocalBranch) {
        return Ok(false);
    }
    if editor.direct_parents(selector)?.iter().any(|(parent, _)| {
        reference_nodes.get(parent).is_some_and(|parent_ref| {
            parent_ref.category() == Some(gix::refs::Category::LocalBranch)
                && !from_target_ref.contains(parent)
                && !reference_points_to_target(
                    editor.repo(),
                    parent_ref.as_ref(),
                    target_sha,
                    target_ref_commit,
                )
        })
    }) {
        return Ok(false);
    }

    let Ok(remote_ref_name) =
        resolve_tracking_branch_ref_name(ref_name, editor.repo(), editor.project_meta())
    else {
        return Ok(false);
    };
    if *remote_ref_name == *target_ref_name {
        return Ok(false);
    }

    let Some(remote_tip_id) = editor
        .repo()
        .try_find_reference(remote_ref_name.as_ref())?
        .and_then(|mut reference| reference.peel_to_id().ok())
        .map(|id| id.detach())
    else {
        return Ok(false);
    };
    if remote_tip_id == target_sha && remote_tip_id != target_ref_commit {
        return Ok(false);
    }

    Ok(target_contains(remote_tip_id))
}

/// Return `true` if `ref_name` currently resolves to either the old target
/// commit or the advanced target tip.
///
/// This is used when checking the parent refs of an empty branch. Parent refs
/// that point at either target boundary are safe to treat as target-frame
/// anchors, while other local parent refs keep the empty branch alive.
fn reference_points_to_target(
    repo: &gix::Repository,
    ref_name: &gix::refs::FullNameRef,
    target_sha: gix::ObjectId,
    target_ref_commit: gix::ObjectId,
) -> bool {
    repo.try_find_reference(ref_name)
        .ok()
        .flatten()
        .and_then(|mut reference| reference.peel_to_id().ok())
        .map(|id| {
            let id = id.detach();
            id == target_sha || id == target_ref_commit
        })
        .unwrap_or(false)
}

/// Only local branches are eligible for deletion here. As a conservative
/// heuristic, never delete local `main` or `master`, even if the graph marks
/// them as integrated. Those names often represent a user's primary local
/// branch, so keeping them is safer than treating them like disposable topic
/// branches.
fn should_delete_integrated_local_branch(
    ref_name: &gix::refs::FullNameRef,
    target_ref: &gix::refs::FullNameRef,
    local_target_ref: Option<&gix::refs::FullNameRef>,
) -> bool {
    // The integration target might not be called main or master. Some teams for example use develop.
    if ref_name == target_ref || local_target_ref == Some(ref_name) {
        return false;
    }
    let Some((gix::refs::Category::LocalBranch, short_name)) = ref_name.category_and_short_name()
    else {
        return false;
    };

    // But lets still be extra careful about deleting main or master
    short_name != "main" && short_name != "master"
}

/// Mark stack commits as integrated when they are covered by merged-review hints.
///
/// Hints are review heads recorded at the time a forge review was merged. If a
/// hinted review head is still present in the local stack, the review confirms
/// that commit and all stack-local ancestors below it have landed upstream.
/// Commits above the hinted head are intentionally left local, which lets a
/// branch keep extra post-merge commits while dropping the already-merged prefix.
fn apply_review_integration_hints<M: RefMetadata>(
    editor: &Editor<'_, '_, M>,
    stack: &mut Stack,
    review_hints: &[ReviewIntegrationHint],
) -> Result<()> {
    let mut selectors_by_commit_id = HashMap::<gix::ObjectId, Selector>::new();
    for selector in stack.nodes.keys().copied() {
        if let Step::Pick(Pick { id, .. }) = editor.lookup_step(selector)? {
            selectors_by_commit_id.insert(id, selector);
        }
    }

    let matching_heads = review_hints
        .iter()
        .filter_map(|hint| {
            selectors_by_commit_id
                .get(&hint.head_commit_at_merge)
                .copied()
        })
        .collect::<Vec<_>>();
    if matching_heads.is_empty() {
        return Ok(());
    }

    let highest_heads = highest_review_heads(editor, stack, &matching_heads)?;
    for head in highest_heads {
        let mut tips = vec![head];
        let mut seen = HashSet::new();

        while let Some(tip) = tips.pop() {
            if !seen.insert(tip) {
                continue;
            }
            if let Some(attrs) = stack.nodes.get_mut(&tip) {
                attrs.review_integrated = true;
            }
            for (parent, _) in editor.direct_parents(tip)? {
                if stack.nodes.contains_key(&parent) {
                    tips.push(parent);
                }
            }
        }
    }

    Ok(())
}

/// Return only the highest matching review heads within the stack graph.
///
/// Multiple review hints can match commits in the same ancestry chain. Marking
/// from the highest matched head is enough because the traversal from that head
/// already covers lower matched ancestors. Keeping only the highest heads avoids
/// repeated ancestor walks while preserving independent matched branches in a
/// multi-head stack.
fn highest_review_heads<M: RefMetadata>(
    editor: &Editor<'_, '_, M>,
    stack: &Stack,
    matching_heads: &[Selector],
) -> Result<Vec<Selector>> {
    let candidates = matching_heads.iter().copied().collect::<HashSet<_>>();
    let mut discard = HashSet::new();

    for head in matching_heads {
        let mut tips = vec![*head];
        let mut seen = HashSet::from([*head]);

        while let Some(tip) = tips.pop() {
            for (parent, _) in editor.direct_parents(tip)? {
                if !stack.nodes.contains_key(&parent) {
                    continue;
                }
                if candidates.contains(&parent) {
                    discard.insert(parent);
                }
                if seen.insert(parent) {
                    tips.push(parent);
                }
            }
        }
    }

    let mut out = Vec::new();
    let mut added = HashSet::new();
    for head in matching_heads {
        if !discard.contains(head) && added.insert(*head) {
            out.push(*head);
        }
    }
    Ok(out)
}

/// Use the commit ids with great care as they might go out of date or have
/// expected parentages after mutations in the editor.
///
/// Prefer using the selectors if possible.
fn commit_ids<'ws, 'meta, M: RefMetadata>(
    editor: &Editor<'ws, 'meta, M>,
    selectors: impl IntoIterator<Item = Selector>,
) -> Result<Vec<gix::ObjectId>> {
    selectors
        .into_iter()
        .filter_map(|s| {
            editor
                .lookup_step(s)
                .map(|s| match s {
                    Step::Pick(Pick { id, .. }) => Some(id),
                    _ => None,
                })
                .transpose()
        })
        .collect()
}

/// The distinct parents of `node`, with the first parent first.
fn parents_in_order<M: RefMetadata>(
    editor: &Editor<'_, '_, M>,
    node: Selector,
) -> Result<Vec<Selector>> {
    let mut parents = editor.direct_parents(node)?;
    parents.sort_by_key(|(_, order)| *order);
    let mut seen = HashSet::new();
    Ok(parents
        .into_iter()
        .filter_map(|(parent, _)| seen.insert(parent).then_some(parent))
        .collect())
}

fn selector_commit_id<M: RefMetadata>(
    editor: &Editor<'_, '_, M>,
    selector: Selector,
) -> Result<Option<gix::ObjectId>> {
    Ok(match editor.lookup_step(selector)? {
        Step::Pick(Pick { id, .. }) => Some(id),
        Step::Reference { refname, .. } => Some(
            editor
                .repo()
                .find_reference(refname.as_ref())?
                .id()
                .detach(),
        ),
        Step::None => match editor.direct_parents(selector)?.as_slice() {
            [(parent, _)] => selector_commit_id(editor, *parent)?,
            _ => None,
        },
    })
}

/// Replace a fully integrated checkout reference with a local branch at the latest target tip.
/// Prefer an existing target branch at or behind that tip and not checked out in another worktree;
/// fast-forward it as part of the rebase, or create a canned branch if it cannot be reused.
///
/// Deleting the checked-out branch or empty managed workspace reference would leave `HEAD`
/// pointing at a missing ref. Instead, reuse the checkout reference step for the replacement
/// branch name and point it at the latest target commit.
///
/// The old checkout reference can be on the target ancestry path. Before repointing the step to
/// the target tip, `disconnect_segment_from()` rewires its children around the old reference to
/// preserve the existing graph and avoid introducing a cycle.
fn replace_checkout_ref_with_fallback<M: RefMetadata>(
    editor: &mut Editor<'_, '_, M>,
    repo: &gix::Repository,
    head_ref_name: &gix::refs::FullNameRef,
    target_tip_selector: Selector,
    preferred_ref: Option<&gix::refs::FullNameRef>,
) -> Result<(Selector, gix::refs::FullName)> {
    let head_ref_selector = head_ref_name.to_selector(editor)?;
    let mut reusable_ref = None;
    if let Some(preferred_ref) = preferred_ref
        && let Some(mut reference) = repo.try_find_reference(preferred_ref)?
        && let Step::Pick(target) = editor.lookup_step(target_tip_selector)?
    {
        let local_tip = reference.peel_to_id()?.detach();
        let can_fast_forward =
            local_tip == target.id || repo.is_ancestor(local_tip, target.id).unwrap_or(false);
        if can_fast_forward
            && but_core::branch::SafeDelete::new(repo)?
                .worktree_dirs_with_ref(&reference)
                .is_none()
        {
            // Relocate the existing reference into the checkout slot. Reparenting below
            // advances it to the target tip in the same rebase that switches the checkout,
            // so previews and materialization agree without an early Git ref mutation.
            let existing_selector = editor.select_reference(preferred_ref)?;
            editor.replace_with_none(existing_selector)?;
            reusable_ref = Some(preferred_ref.to_owned());
        }
    }
    let fallback_ref_name = match reusable_ref {
        Some(ref_name) => ref_name,
        None => find_unique_refname_excluding(repo, canned_refname(repo)?.as_ref(), |name| {
            editor.try_select_reference(name).is_some()
        })?,
    };

    editor.replace_reference(
        editor.select_reference(head_ref_name)?,
        fallback_ref_name.clone(),
    )?;

    move_ref_to_target_tip(
        editor,
        head_ref_selector,
        target_tip_selector,
        SelectorSet::All,
    )?;

    Ok((head_ref_selector, fallback_ref_name))
}

/// Point the reference at `selector` to the target tip, and its `children` to where it was.
fn move_ref_to_target_tip<M: RefMetadata>(
    editor: &mut Editor<'_, '_, M>,
    selector: Selector,
    target_tip_selector: Selector,
    children: SelectorSet,
) -> Result<()> {
    editor.disconnect_segment_from(
        SegmentDelimiter {
            child: selector,
            parent: selector,
        },
        children,
        SelectorSet::All,
        false,
    )?;
    preserve_pick_parents(editor, target_tip_selector)?;
    editor.add_edge(selector, target_tip_selector, 0)
}

fn preserve_pick_parents<M: RefMetadata>(
    editor: &mut Editor<'_, '_, M>,
    selector: Selector,
) -> Result<()> {
    editor.update_pick(selector, |editor, mut pick| {
        let commit = editor.find_commit(pick.id)?;
        // TODO: Teach but-rebase to treat immutable reference parents as object
        // anchors. Until then, preserve the target tip's original parents here so
        // graph-rebase materializes the fallback branch at the exact target ref
        // object instead of replaying merge-based target history into an equivalent
        // local rewrite.
        pick.preserved_parents = Some(commit.inner.parents.iter().copied().collect());
        Ok(pick)
    })?;
    Ok(())
}

/// Fast-forward a local target, or a local branch tracking a remote target.
///
/// `cutoff` is the workspace's cutoff before this update. A local target at or beneath it follows a
/// force push too. Missing tracking branches, checked-out branches, and other updates that aren't
/// fast-forwards are left unchanged.
pub fn fast_forward_local_tracking_branch(
    repo: &gix::Repository,
    target_ref: &gix::refs::FullNameRef,
    target_id: gix::ObjectId,
    cutoff: Option<gix::ObjectId>,
) -> Result<()> {
    let Some(local_ref_name) =
        local_tracking_branch_to_fast_forward(repo, target_ref, target_id, cutoff)?
    else {
        return Ok(());
    };
    let local_id = repo.find_reference(&local_ref_name)?.id().detach();

    repo.reference(
        local_ref_name,
        target_id,
        gix::refs::transaction::PreviousValue::ExistingMustMatch(gix::refs::Target::Object(
            local_id,
        )),
        "integrate upstream: move local target",
    )?;
    Ok(())
}

/// Return the local tracking branch that can safely be moved to `target_id`, with `cutoff` as
/// [`fast_forward_local_tracking_branch()`] takes it.
pub fn local_tracking_branch_to_fast_forward(
    repo: &gix::Repository,
    target_ref: &gix::refs::FullNameRef,
    target_id: gix::ObjectId,
    cutoff: Option<gix::ObjectId>,
) -> Result<Option<gix::refs::FullName>> {
    let local_ref_name = match target_ref.category() {
        Some(gix::refs::Category::LocalBranch) => Some(target_ref.to_owned()),
        Some(gix::refs::Category::RemoteBranch) => {
            let target_short_name =
                but_core::extract_remote_name_and_short_name(target_ref, &repo.remote_names())
                    .map(|(_, short_name)| short_name);
            let tracks_target = |name: &gix::refs::FullNameRef| -> Result<bool> {
                Ok(repo
                    .branch_remote_tracking_ref_name(name, gix::remote::Direction::Fetch)
                    .transpose()?
                    .is_some_and(|name| name.as_bstr() == target_ref.as_bstr()))
            };
            let preferred = if let Some(short_name) = target_short_name.as_ref() {
                let preferred =
                    gix::refs::Category::LocalBranch.to_full_name(short_name.as_bstr())?;
                if let Some(reference) = repo.try_find_reference(&preferred)?
                    && tracks_target(reference.name())?
                {
                    Some(preferred)
                } else {
                    None
                }
            } else {
                None
            };
            if preferred.is_some() {
                preferred
            } else {
                let mut fallback = None;
                for reference in repo.references()?.prefixed("refs/heads/")? {
                    let Ok(reference) = reference else {
                        continue;
                    };
                    if !tracks_target(reference.name())? {
                        continue;
                    }
                    fallback.get_or_insert_with(|| reference.name().to_owned());
                }
                fallback
            }
        }
        _ => None,
    };
    let Some(local_ref_name) = local_ref_name else {
        return Ok(None);
    };
    let mut local_ref = repo.find_reference(&local_ref_name)?;
    let local_id = local_ref.peel_to_id()?.detach();
    if local_id == target_id {
        return Ok(None);
    }
    if !repo.is_ancestor(local_id, target_id).unwrap_or(false) {
        let upstream = repo
            .branch_remote_tracking_ref_name(local_ref_name.as_ref(), gix::remote::Direction::Fetch)
            .transpose()?;
        let (Some(cutoff), Some(upstream)) = (cutoff, upstream) else {
            return Ok(None);
        };
        if !is_or_was_upstream(repo, local_id, cutoff, upstream.as_ref()).unwrap_or(false) {
            return Ok(None);
        }
    }
    if but_core::branch::SafeDelete::new(repo)?
        .worktree_dirs_with_ref(&local_ref)
        .is_some()
    {
        return Ok(None);
    }

    Ok(Some(local_ref_name))
}

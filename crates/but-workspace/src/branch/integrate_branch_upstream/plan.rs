use std::collections::{HashMap, HashSet};

use anyhow::{Context as _, Result, bail};
use but_core::{ChangeId, RefMetadata, RepositoryExt};
use but_error::bail_precondition;
use but_rebase::{
    commit::DateMode,
    graph_rebase::{Editor, Selector, Step, mutate::SegmentDelimiter},
};

use crate::divergence::TargetCommitRelation;
use crate::graph_manipulation::{
    already_connected_parent_for_step, connect_parent_step, disconnect_selector_from_all_parents,
};

use super::{InteractiveIntegrationStep, display::relation_for};

/// Preset used to generate the initial editable branch integration steps.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum BranchIntegrationStrategy {
    /// Rebase local commits on top of the upstream commits.
    #[default]
    PullRebase,
    /// Keep local commits first, then merge the upstream tip.
    Merge,
    /// Rebuild the branch by picking upstream commits only.
    PickRemote,
    /// Fold upstream commits with matching explicit Change-Ids into local commits.
    SmartSquash,
}

/// Build the initial editable integration script for the selected strategy.
///
/// `local_commits` and `upstream_commits` are ordered child-to-parent from the
/// graph traversal. The returned steps are ordered parent-to-child for
/// execution by the integration editor.
pub(super) fn initial_integration_steps(
    strategy: BranchIntegrationStrategy,
    local_commits: &[gix::ObjectId],
    upstream_commits: &[gix::ObjectId],
    target_relations: &HashMap<gix::ObjectId, TargetCommitRelation>,
    change_ids: &HashMap<gix::ObjectId, ChangeId>,
) -> Vec<InteractiveIntegrationStep> {
    match strategy {
        BranchIntegrationStrategy::PullRebase => {
            pull_rebase_steps(local_commits, upstream_commits, target_relations)
        }
        BranchIntegrationStrategy::Merge => {
            let mut steps = editable_local_commits(local_commits, target_relations)
                .map(|commit_id| InteractiveIntegrationStep::Pick { commit_id })
                .collect::<Vec<_>>();
            if let Some(upstream_tip) = upstream_commits.first().copied() {
                steps.push(InteractiveIntegrationStep::Merge {
                    commit_id: upstream_tip,
                });
            }
            steps
        }
        BranchIntegrationStrategy::PickRemote => upstream_commits
            .iter()
            .rev()
            .copied()
            .map(|commit_id| InteractiveIntegrationStep::Pick { commit_id })
            .collect::<Vec<_>>(),
        BranchIntegrationStrategy::SmartSquash => smart_squash_steps(
            local_commits,
            upstream_commits,
            target_relations,
            change_ids,
        ),
    }
}

fn pull_rebase_steps(
    local_commits: &[gix::ObjectId],
    upstream_commits: &[gix::ObjectId],
    target_relations: &HashMap<gix::ObjectId, TargetCommitRelation>,
) -> Vec<InteractiveIntegrationStep> {
    upstream_commits
        .iter()
        .rev()
        .copied()
        .map(|commit_id| InteractiveIntegrationStep::Pick { commit_id })
        .chain(
            editable_local_commits(local_commits, target_relations)
                .map(|commit_id| InteractiveIntegrationStep::Pick { commit_id }),
        )
        .collect()
}

pub(super) fn editable_local_commits<'a>(
    local_commits: &'a [gix::ObjectId],
    target_relations: &'a HashMap<gix::ObjectId, TargetCommitRelation>,
) -> impl Iterator<Item = gix::ObjectId> + 'a {
    local_commits
        .iter()
        .rev()
        .copied()
        .filter(|commit_id| !relation_for(target_relations, *commit_id).is_integrated())
}

fn smart_squash_steps(
    local_commits: &[gix::ObjectId],
    upstream_commits: &[gix::ObjectId],
    target_relations: &HashMap<gix::ObjectId, TargetCommitRelation>,
    change_ids: &HashMap<gix::ObjectId, ChangeId>,
) -> Vec<InteractiveIntegrationStep> {
    // Step 1: Find all the local commits associated with a change ID.
    // If multiple local commits are associated with the same change ID,
    // pick the child-most.
    let mut local_targets_by_change_id = HashMap::<ChangeId, gix::ObjectId>::new();
    // Iterate over all the non-integrated commits.
    for commit_id in local_commits
        .iter()
        .copied()
        .filter(|commit_id| !relation_for(target_relations, *commit_id).is_integrated())
    {
        if let Some(change_id) = change_ids.get(&commit_id) {
            local_targets_by_change_id
                .entry(change_id.clone())
                .or_insert(commit_id);
        }
    }

    // If there are no local commits that have change IDs, fallback to returning pull-rebase steps.
    if local_targets_by_change_id.is_empty() {
        return pull_rebase_steps(local_commits, upstream_commits, target_relations);
    }

    // Step 2: Figure out which upstream-commits to squash into which local commits.
    // We already know which local commits are associated to which change IDs.
    // Based on that, we find all upstream commits that are associated with the same
    // change ID and track them.
    let mut upstream_commits_by_target = HashMap::<gix::ObjectId, Vec<gix::ObjectId>>::new();
    let mut matched_upstream_commits = HashSet::<gix::ObjectId>::new();
    for upstream_commit_id in upstream_commits.iter().rev().copied() {
        let Some(change_id) = change_ids.get(&upstream_commit_id) else {
            continue;
        };
        let Some(local_target) = local_targets_by_change_id.get(change_id) else {
            continue;
        };
        upstream_commits_by_target
            .entry(*local_target)
            .or_default()
            .push(upstream_commit_id);
        matched_upstream_commits.insert(upstream_commit_id);
    }

    // If there are no upstream commits tha have matched change IDs, fallback to returning the pull-rebase steps.
    if matched_upstream_commits.is_empty() {
        return pull_rebase_steps(local_commits, upstream_commits, target_relations);
    }

    // Step 3: Return the steps in the right order.
    // We pick the unmatched upstream commits first, and then the local non-integrated
    // commits. If they have matching upstream commits, we return squash steps of all the
    // matching upstream commits into the local commit.
    upstream_commits
        .iter()
        .rev()
        .copied()
        .filter(|commit_id| !matched_upstream_commits.contains(commit_id))
        .map(|commit_id| InteractiveIntegrationStep::Pick { commit_id })
        .chain(
            editable_local_commits(local_commits, target_relations).map(|commit_id| {
                if let Some(upstream_commits) = upstream_commits_by_target.get(&commit_id) {
                    let mut commits = Vec::with_capacity(upstream_commits.len() + 1);
                    commits.push(commit_id);
                    commits.extend(upstream_commits.iter().copied());
                    InteractiveIntegrationStep::Squash {
                        commits,
                        message: None,
                    }
                } else {
                    InteractiveIntegrationStep::Pick { commit_id }
                }
            }),
        )
        .collect()
}

#[derive(Debug, Clone)]
pub(super) enum PreparedIntegrationStep {
    Pick { commit_id: gix::ObjectId },
    Merge { commit_id: gix::ObjectId },
}

/// Prepare user-facing integration steps for execution in the graph editor.
///
/// The main role of this function is to pre-compute the squash commits, before
/// we start altering the editor graph. Turning them into normal pick steps for the
/// chain build.
///
/// `editor` provides the current repository and graph state needed to
/// materialize derived steps such as scripted squashes.
///
/// `steps` is the editable integration script in parent-to-child execution
/// order.
pub(super) fn prepare_integration_steps_for_editor<M: RefMetadata>(
    editor: &Editor<'_, '_, M>,
    steps: &[InteractiveIntegrationStep],
) -> Result<Vec<PreparedIntegrationStep>> {
    let mut prepared = Vec::with_capacity(steps.len());
    let mut commit_ids = HashSet::new();

    for step in steps {
        let step = match step {
            InteractiveIntegrationStep::Pick { commit_id } => PreparedIntegrationStep::Pick {
                commit_id: *commit_id,
            },
            InteractiveIntegrationStep::Merge { commit_id } => PreparedIntegrationStep::Merge {
                commit_id: *commit_id,
            },
            InteractiveIntegrationStep::Squash { commits, message } => {
                PreparedIntegrationStep::Pick {
                    commit_id: prepare_squash_step_for_editor(editor, commits, message.as_deref())?,
                }
            }
        };
        let commit_id = match &step {
            PreparedIntegrationStep::Pick { commit_id }
            | PreparedIntegrationStep::Merge { commit_id } => *commit_id,
        };
        if !commit_ids.insert(commit_id) {
            bail_precondition!(
                "Integration plan is invalid: prepared commit {commit_id} appears more than once"
            );
        }
        prepared.push(step);
    }

    Ok(prepared)
}

/// Precompute the squash payload from the current editor/repository state,
/// before later integration graph mutations can rewire step-graph ancestry.
fn prepare_squash_step_for_editor<M: RefMetadata>(
    editor: &Editor<'_, '_, M>,
    commit_ids: &[gix::ObjectId],
    message: Option<&str>,
) -> Result<gix::ObjectId> {
    if commit_ids.len() < 2 {
        bail!("Squash step must have at least two commits");
    }

    let maybe_selectors = commit_ids
        .iter()
        .map(|commit_id| editor.try_select_commit(*commit_id))
        .collect::<Vec<_>>();
    let ordered_commit_ids = if maybe_selectors.iter().all(Option::is_some) {
        let ordered_selectors = editor.order_commit_selectors_by_parentage(
            maybe_selectors
                .into_iter()
                .map(|selector| selector.expect("checked all selectors are present"))
                .collect::<Vec<_>>(),
        )?;
        ordered_selectors
            .iter()
            .map(|selector| {
                editor
                    .find_selectable_commit(*selector)
                    .map(|(_, commit)| commit.id)
            })
            .collect::<Result<Vec<_>>>()?
    } else {
        commit_ids.to_vec()
    };

    let target_commit_id = *ordered_commit_ids
        .first()
        .expect("validated non-empty squash commit list");
    let merge_subject_ids = commit_ids
        .iter()
        .copied()
        .filter(|commit_id| *commit_id != target_commit_id)
        .collect::<Vec<_>>();
    let merge_outcome = editor.merge_commit_changes_to_tree(
        target_commit_id,
        merge_subject_ids,
        editor.repo().merge_options_force_ours()?,
    )?;
    // Base the squash on what its commits were made on, not on their own merge-base. That can be one
    // of them, or a commit one of them merged, and replaying the squash would then drop its changes.
    let first_parents = ordered_commit_ids
        .iter()
        .map(|commit_id| {
            let commit = editor.find_commit(*commit_id)?;
            let first_parent = commit.parents.first().copied();
            first_parent.context("Cannot squash a commit without parents")
        })
        .collect::<Result<Vec<_>>>()?;
    let squashed_parent = editor
        .repo()
        .merge_base_octopus(first_parents)
        .context("failed to compute squash merge-base")?
        .context("Could not find a merge-base for the commits to squash")?
        .detach();

    let tip_commit_id = *ordered_commit_ids
        .last()
        .expect("validated non-empty squash commit list");
    let mut squashed_commit = editor.find_commit(tip_commit_id)?;
    squashed_commit.inner.parents = vec![squashed_parent].into();
    if let Some(message) = message {
        squashed_commit.message = message.as_bytes().into();
    }
    merge_outcome.apply_to(editor.repo(), &mut squashed_commit)?;

    editor.new_commit(squashed_commit, DateMode::CommitterUpdateAuthorKeep)
}

/// Builds and inserts the integrated commit chain under `ref_name` down to the last step.
///
/// `ref_name` is the branch reference whose parent chain should be rebuilt.
///
/// `steps` is the prepared execution plan to insert under `ref_name`, ending
/// at the deepest rebuilt parent step.
///
/// Returns the delimiter spanning from the reference node to the deepest
/// inserted parent.
pub(crate) fn integration_steps_into_segment_nodes<M: RefMetadata>(
    editor: &mut Editor<'_, '_, M>,
    ref_name: &gix::refs::FullNameRef,
    steps: &[PreparedIntegrationStep],
) -> Result<SegmentDelimiter<Selector, Selector>> {
    // Step 1: We interpret the integration steps and transform them into graph steps disconnected from their parents.
    // We disconnect them in order to be able to allow for reordering.
    let segment_steps = integration_steps_to_segment_steps_for_editor(editor, steps)?;

    // Step 2. We build the new local branch out of the steps.
    // We start by disconnecting all the parents of the local branch reference step, as we will connect it to the new
    // set of commits.
    let child_most = editor.select_reference(ref_name)?;
    disconnect_selector_from_all_parents(editor, child_most)?;
    let mut parent_most = child_most;

    for step in segment_steps.into_iter() {
        if let Some(existing_parent) = already_connected_parent_for_step(editor, parent_most, step)?
        {
            parent_most = existing_parent;
            continue;
        }

        parent_most = connect_parent_step(editor, parent_most, step)?;
    }

    Ok(SegmentDelimiter {
        child: child_most,
        parent: parent_most,
    })
}

/// Build a private first-parent chain. Original picks remain in place for the
/// branches that share them. In particular a squash consumes no existing edges.
pub(super) fn build_target_chain<M: RefMetadata>(
    editor: &mut Editor<'_, '_, M>,
    mut parent: Selector,
    steps: Vec<PreparedIntegrationStep>,
) -> Result<Selector> {
    for step in steps {
        let (id, sides) = match step {
            PreparedIntegrationStep::Pick { commit_id } => {
                let commit = editor.find_commit(commit_id)?;
                (
                    commit_id,
                    commit.inner.parents.into_iter().skip(1).collect::<Vec<_>>(),
                )
            }
            PreparedIntegrationStep::Merge { commit_id } => {
                (new_merge_commit(editor, commit_id)?, vec![commit_id])
            }
        };
        // These are copies, not replacements of commits in the existing graph.
        let pick = editor.add_step(Step::new_untracked_pick(id))?;
        editor.add_edge(pick, parent, 0)?;
        for (index, side) in sides.into_iter().enumerate() {
            // A merge may reach beyond the graph's traversal boundary.
            let mut anchor = but_rebase::graph_rebase::Pick::new_untracked_pick(side);
            anchor.mutable = false;
            let side = editor.add_step(Step::Pick(anchor))?;
            editor.add_edge(pick, side, index + 1)?;
        }
        parent = pick;
    }
    Ok(parent)
}

fn new_merge_commit<M: RefMetadata>(
    editor: &Editor<'_, '_, M>,
    commit_id: gix::ObjectId,
) -> Result<gix::ObjectId> {
    let mut merge = editor.empty_commit()?;
    merge.message = format!("Merge {commit_id} into previous commit").into();
    editor.new_commit(merge, DateMode::CommitterKeepAuthorKeep)
}

/// Convert user-provided integration steps into graph steps in insertion order.
///
/// `editor` is the mutable graph editor used to reuse existing picks, create
/// synthetic merge steps, and detach reusable commits from their current parent
/// edges.
///
/// `steps` is the prepared integration plan in execution order.
fn integration_steps_to_segment_steps_for_editor<M: RefMetadata>(
    editor: &mut Editor<'_, '_, M>,
    steps: &[PreparedIntegrationStep],
) -> Result<Vec<gix::ObjectId>> {
    let mut out: Vec<gix::ObjectId> = vec![];

    for step in steps.iter().rev() {
        match step {
            PreparedIntegrationStep::Pick { commit_id, .. } => {
                detach_first_parent_and_make_mutable_if_existing(editor, *commit_id)?;
                out.push(*commit_id);
            }
            PreparedIntegrationStep::Merge { commit_id } => {
                let merge_commit = new_merge_commit(editor, *commit_id)?;
                let preserved_parents = editor
                    .find_commit(*commit_id)?
                    .inner
                    .parents
                    .iter()
                    .copied()
                    .collect::<Vec<_>>();
                let mut commit_to_merge = Step::new_untracked_pick(*commit_id);
                let Step::Pick(pick) = &mut commit_to_merge else {
                    bail!("BUG: expected merge side parent to be a pick step");
                };
                pick.preserved_parents = Some(preserved_parents);
                let commit_to_merge = editor.add_step(commit_to_merge)?;
                out.push(merge_commit);
                let merge_commit = editor.add_step(Step::new_untracked_pick(merge_commit))?;
                editor.add_edge(merge_commit, commit_to_merge, 1)?;
            }
        }
    }

    Ok(out)
}

/// Detaches the first-parent edge of the step for `commit_id` and makes it mutable, if it exists.
///
/// The chain rebuild supplies the new first parent. Edges with an order above 0 are the
/// commit's other parents and stay, so a reused merge keeps the history it merges. The
/// first-parent edge may already be gone when the integrated segment was detached from it.
fn detach_first_parent_and_make_mutable_if_existing<M: RefMetadata>(
    editor: &mut Editor<'_, '_, M>,
    commit_id: gix::ObjectId,
) -> Result<()> {
    if let Some(existing) = editor.try_select_commit(commit_id) {
        for (parent, order) in editor.direct_parents(existing)? {
            if order == 0 {
                editor.remove_edges(existing, parent)?;
            }
        }

        // The integration rebuilds this commit onto new parents, so it must be
        // cherry-picked. Reused upstream commits live in immutable segments
        // (they aren't reachable from HEAD), so force them mutable here.
        editor.update_pick(existing, |_editor, mut pick| {
            pick.mutable = true;
            Ok(pick)
        })?;
        return Ok(());
    }

    Ok(())
}

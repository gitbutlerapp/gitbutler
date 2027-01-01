use std::{
    collections::{HashMap, HashSet},
    fmt,
};

use anyhow::{Result, bail};
use but_core::{RefMetadata, commit::Headers};
use but_error::bail_precondition;
use but_rebase::graph_rebase::{
    Editor, LookupStep, Pick, Step, SuccessfulRebase, ToSelector,
    mutate::{SegmentDelimiter, SelectorSet},
};

use crate::graph_manipulation::{EdgeSelection, connect_segment_to_edges, selected_edges_from_set};
use crate::{
    branch::integrate_branch_upstream::plan::{
        editable_local_commits, initial_integration_steps, integration_steps_into_segment_nodes,
    },
    divergence::{
        BranchMergeBaseCommits, classify_selectors_against_target_ref, commit_ids_from_selectors,
        find_local_commit_until_merge_base, get_commits_until_merge_base, is_workspace_target,
        traverse_pick_ancestor_ids,
    },
};
use crate::{graph_manipulation::determine_parent_selector, resolve_tracking_branch_ref_name};

mod display;
mod parsing;
mod plan;

pub use display::{
    IntegrationDivergenceCommit, IntegrationDivergenceDisplay, IntegrationDivergenceTargetRelation,
};
use display::{add_ref_label, divergence_commit, relation_for};
pub use parsing::{parse_integration_steps_script, render_integration_steps_script};
pub use plan::BranchIntegrationStrategy;
use plan::prepare_integration_steps_for_editor;
/// The steps to be followed when integrating upstream changes into the local one.
#[derive(Debug)]
pub enum InteractiveIntegrationStep {
    /// Pick a commit, keeping it in the branch.
    Pick { commit_id: gix::ObjectId },
    Squash {
        commits: Vec<gix::ObjectId>,
        message: Option<String>,
    },
    /// Merge a commit into the previous one.
    Merge { commit_id: gix::ObjectId },
}

impl fmt::Display for InteractiveIntegrationStep {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Pick { commit_id } => write!(f, "pick {commit_id}"),
            Self::Merge { commit_id } => write!(f, "merge {commit_id}"),
            Self::Squash { commits, message } => {
                write!(f, "squash")?;
                for commit_id in commits {
                    write!(f, " {commit_id}")?;
                }
                if let Some(message) = message {
                    write!(f, " | message={message:?}")?;
                }
                Ok(())
            }
        }
    }
}

#[derive(Debug)]
pub struct InteractiveIntegration {
    /// Local tip observed when planning an isolated workspace target update.
    pub expected_target_tip: Option<gix::ObjectId>,
    /// Tracking tip that determines which exact upstream objects may be reused.
    pub expected_upstream_tip: Option<gix::ObjectId>,
    pub steps: Vec<InteractiveIntegrationStep>,
    /// Merge base between the upstream and the local reference.
    pub merge_base: gix::ObjectId,
    /// The first parent-to-child local commit that is not historically integrated into target.
    pub first_local_not_integrated: Option<gix::ObjectId>,
}

impl fmt::Display for InteractiveIntegration {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "merge-base {}", self.merge_base)?;
        for step in &self.steps {
            writeln!(f, "{step}")?;
        }
        Ok(())
    }
}

/// The initial integration proposal for a branch.
#[derive(Debug)]
pub struct InitialBranchIntegration {
    /// The editable execution plan for integrating the branch upstream.
    pub integration: InteractiveIntegration,
    /// The current divergence between local branch and upstream for display.
    pub divergence: IntegrationDivergenceDisplay,
}

/// Integrate the upstream changes in the order of the provided steps.
///
/// `ref_name` - The full reference name of the local branch we're integrating the upstream changes into.
///
/// `steps` - The vector of steps in the application order (parent to child) that describe the actions to perform
///   for the integration of the changes.
pub fn integrate_branch_with_steps<'ws, 'meta, M: RefMetadata>(
    ref_name: &gix::refs::FullNameRef,
    integration: InteractiveIntegration,
    workspace: &'ws mut but_graph::Workspace,
    meta: &'meta mut M,
    repo: &gix::Repository,
    db: &'meta mut but_db::DbHandle,
) -> Result<SuccessfulRebase<'ws, 'meta, M>> {
    if integration.steps.is_empty() {
        bail!("Integration steps cannot be empty")
    }
    // Archived worktrees aren't checked out by the editor. Moving their target
    // would leave the files and index behind at the old commit.
    let visible_checkouts = workspace
        .graph
        .worktree_tips
        .iter()
        .filter(|tip| tip.ref_name.as_ref().map(|name| name.as_ref()) == Some(ref_name))
        .count();
    // The editor maps every segment in the graph, including the remote
    // reference of the branch we're integrating.
    let mut editor = Editor::create(workspace, meta, repo, db)?;
    let updating_target = is_workspace_target(&editor, ref_name);
    if !updating_target
        && (integration.expected_target_tip.is_some()
            || integration.expected_upstream_tip.is_some())
    {
        bail_precondition!("The workspace target changed. Refresh the plan.");
    }
    if updating_target
        && let Some(paths) = but_core::branch::SafeDelete::new(repo)?
            .worktree_dirs_with_ref(&repo.find_reference(ref_name)?)
        && paths.len() > visible_checkouts
    {
        bail_precondition!(
            "Cannot update '{ref_name}' while it is checked out in a worktree outside the workspace. Unarchive the worktree before updating the target."
        );
    }
    if updating_target {
        return integrate_workspace_target(editor, ref_name, integration);
    }
    // Step 1: We prepare the steps before building.
    // At this point, we construct the commits for the squash steps in memory.
    let prepared_steps = prepare_integration_steps_for_editor(&editor, &integration.steps)?;

    let delimiter_child = editor.select_reference(ref_name)?;
    let delimiter_parent = match integration.first_local_not_integrated {
        Some(commit_id) => {
            let selector = find_local_commit_until_merge_base(
                ref_name,
                commit_id,
                integration.merge_base,
                &editor,
            )?;
            let Some(selector) = selector else {
                bail_precondition!(
                    "Integration plan is stale: the first local commit {commit_id} is no longer reachable from the selected branch. Refresh the integration plan and try again"
                );
            };
            selector
        }
        None => delimiter_child,
    };
    // Segment, from local-ref to the parent-most non-integrated local commit.
    // This represents the bounds of the commit chain we're about to manipulate and rebuild.
    let segment_delimiter = SegmentDelimiter {
        child: delimiter_child,
        parent: delimiter_parent,
    };

    // Step 2: We determine which children to disconnect from the segment above, and its parent.
    // We keep track of them so that we can connect them after we've done the chain-rebuild.
    let children_to_disconnect = SelectorSet::All;
    let parents_to_connect = determine_parent_selector(&editor, delimiter_parent)?;

    let children_to_reconnect = selected_edges_from_set(
        &editor,
        segment_delimiter.child,
        &children_to_disconnect,
        EdgeSelection::Children,
    )?;
    let integration_commit_ids = integration_step_commit_ids(&integration.steps);
    // Commits outside the workspace, like the side of a remote merge, can hang off the
    // branch reference because their parent is the branch's old tip. They can't be
    // rewritten, so they stay on that old tip instead of following the moved reference.
    let old_tip = {
        let mut parents = editor.direct_parents(delimiter_child)?;
        parents.sort_by_key(|(_, order)| *order);
        parents.first().map(|(selector, _)| *selector)
    };
    let (children_of_old_tip, children_to_reconnect): (Vec<_>, Vec<_>) = children_to_reconnect
        .into_iter()
        .filter(|(selector, _)| match editor.lookup_pick(*selector) {
            Ok(commit_id) => !integration_commit_ids.contains(&commit_id),
            Err(_) => true,
        })
        .partition(|(selector, _)| {
            old_tip.is_some()
                && matches!(
                    editor.lookup_step(*selector),
                    Ok(Step::Pick(Pick { mutable: false, .. }))
                )
        });
    let parents_to_reconnect = selected_edges_from_set(
        &editor,
        segment_delimiter.parent,
        &parents_to_connect,
        EdgeSelection::Parents,
    )?
    .into_iter()
    .map(|(selector, order)| {
        if selector == delimiter_child {
            editor
                .select_commit(integration.merge_base)
                .map(|merge_base| (merge_base, order))
        } else {
            Ok((selector, order))
        }
    })
    .collect::<Result<Vec<_>>>()?;

    // Step 3: Disconnect the segment from its children, so that we can freely manipulate it.
    // Its commits keep their parents, as other branches can still build on the ones that the steps
    // leave out. The ones that the steps pick get new parents in step 4.
    editor.disconnect_segment_from(
        segment_delimiter,
        children_to_disconnect,
        SelectorSet::None,
        true,
    )?;

    // Step 4: Based on the prepared steps, we rebuild the chain.
    let new_segment_delimiter =
        integration_steps_into_segment_nodes(&mut editor, ref_name, &prepared_steps)?;
    // Step 5: Once we have our new chain, we reconnect it to the original children and parents.
    connect_segment_to_edges(
        &mut editor,
        new_segment_delimiter,
        &children_to_reconnect,
        &parents_to_reconnect,
    )?;
    if let Some(old_tip) = old_tip {
        for (child, order) in children_of_old_tip {
            editor.add_edge(child, old_tip, order)?;
        }
    }

    // The steps can leave out commits that nothing uses anymore. Rewriting one of them could fail
    // the whole update, for example a merge that can't be redone.
    editor.freeze_unused_picks()?;
    editor.rebase()
}

/// Updating the managed target must not move any stack resting on its history.
/// A target can itself be a parent of upstream merges or of the workspace.
fn integrate_workspace_target<'ws, 'meta, M: RefMetadata>(
    mut editor: Editor<'ws, 'meta, M>,
    ref_name: &gix::refs::FullNameRef,
    integration: InteractiveIntegration,
) -> Result<SuccessfulRebase<'ws, 'meta, M>> {
    let upstream = resolve_tracking_branch_ref_name(ref_name, editor.repo())?;
    let upstream_tip = editor
        .repo()
        .find_reference(upstream.as_ref())?
        .peel_to_id()?
        .detach();
    let Some(expected_tip) = integration.expected_target_tip else {
        bail_precondition!("The target integration plan is missing its local tip. Refresh it.");
    };
    if integration.expected_upstream_tip != Some(upstream_tip)
        || editor.original_reference_tip(upstream.as_ref()) != Some(upstream_tip)
        || editor.original_reference_tip(ref_name) != Some(expected_tip)
    {
        bail_precondition!(
            "The local target or tracking branch changed. Refresh the integration plan."
        );
    }
    let current = get_commits_until_merge_base(ref_name, upstream, &editor)?;
    let base = editor.lookup_pick(current.merge_base)?;
    let local = commit_ids_from_selectors(&editor, current.local_commits)?;
    let mut incoming = commit_ids_from_selectors(&editor, current.upstream_commits)?;
    let retained = traverse_pick_ancestor_ids(&editor, current.merge_base)?;
    incoming.retain(|id| !retained.contains(id));
    let candidates: HashSet<_> = local.iter().chain(&incoming).copied().collect();
    // The editor omits checkout padding. Validate its underlying commit for
    // replay but keep the original, padded ref value for the transaction.
    let effective_tip = local.first().copied().unwrap_or(base);
    if (expected_tip != effective_tip
        && crate::ref_info::beneath_unchanged_padding(expected_tip, editor.repo())?
            != effective_tip)
        || base != integration.merge_base
        || local.last().copied() != integration.first_local_not_integrated
        || !integration_step_commit_ids(&integration.steps).is_subset(&candidates)
    {
        bail_precondition!(
            "The target integration plan is stale or invalid. Refresh it and try again."
        );
    }

    // Keep a complete upstream prefix as its exact Git object. Even an unedited
    // first-parent replay can change a merge whose second parent contains the base.
    // This also handles pick-remote and a rebase with local commits after the prefix.
    let use_upstream = incoming.first() == Some(&upstream_tip)
        && integration.steps.len() >= incoming.len()
        && integration.steps.iter().zip(incoming.iter().rev()).all(|(step, id)| {
            matches!(step, InteractiveIntegrationStep::Pick { commit_id } if commit_id == id)
        })
        && editor.repo().is_ancestor(base, upstream_tip)?;
    let mut steps = prepare_integration_steps_for_editor(&editor, &integration.steps)?;
    let parent = if use_upstream {
        steps.drain(..incoming.len());
        editor.select_commit(upstream_tip)?
    } else {
        current.merge_base
    };
    let reference = editor.isolate_reference(ref_name, expected_tip)?;
    let tip = plan::build_target_chain(&mut editor, parent, steps)?;
    editor.add_edge(reference, tip, 0)?;
    editor.rebase()
}

fn integration_step_commit_ids(steps: &[InteractiveIntegrationStep]) -> HashSet<gix::ObjectId> {
    let mut out = HashSet::new();
    for step in steps {
        match step {
            InteractiveIntegrationStep::Pick { commit_id }
            | InteractiveIntegrationStep::Merge { commit_id } => {
                out.insert(*commit_id);
            }
            InteractiveIntegrationStep::Squash { commits, .. } => {
                out.extend(commits.iter().copied());
            }
        }
    }
    out
}

/// The branch isn't part of what is checked out, so an update can't move it by itself.
///
/// It sits below the [`but_error::Context`] with the message, so callers can tell this refusal
/// from other preconditions by downcasting to it.
#[derive(Debug)]
pub struct BranchNotApplied(gix::refs::FullName);

impl fmt::Display for BranchNotApplied {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = self.0.shorten();
        write!(f, "Cannot update '{name}' because it is not applied")
    }
}

/// Whether the target has everything that `ref_name` has.
fn is_in_target_history(
    ref_name: &gix::refs::FullNameRef,
    project_meta: &but_core::ref_metadata::ProjectMeta,
    repo: &gix::Repository,
) -> Result<bool> {
    let target = project_meta.remote_target_ref(repo)?.or_else(|| {
        let local = project_meta.target_ref.as_ref()?;
        Some(local.as_local_full_name_ref().to_owned())
    });
    let Some(mut target) = target
        .map(|name| repo.try_find_reference(name.as_ref()))
        .transpose()?
        .flatten()
    else {
        return Ok(false);
    };
    let tip = repo.find_reference(ref_name)?.peel_to_id()?;
    Ok(repo.merge_base(target.peel_to_id()?, tip)? == Some(tip))
}

/// Get the initial integration steps for a branch.
///
/// The returned steps are ordered for application from parent to child so they
/// can be passed directly to integration without reordering by the caller.
///
/// It fails with [`BranchNotApplied`] if integrating the steps couldn't move `ref_name`, or would
/// move the target with it.
pub fn get_initial_integration_steps_for_branch<M: RefMetadata>(
    ref_name: &gix::refs::FullNameRef,
    strategy: BranchIntegrationStrategy,
    workspace: &mut but_graph::Workspace,
    meta: &mut M,
    repo: &gix::Repository,
    db: &mut but_db::DbHandle,
) -> Result<InitialBranchIntegration> {
    // Step 1: We create the editor, which maps every segment in the graph -
    // including the remote branch to integrate and the project's target ref.
    let project_meta = &workspace.graph.project_meta;
    let upstream_ref_name = resolve_tracking_branch_ref_name(ref_name, repo, project_meta)?;
    let target_ref_name = project_meta
        .remote_target_ref(repo)?
        .filter(|target_ref_name| *target_ref_name != *upstream_ref_name);

    // The target's own commits are on top of such a branch. Moving it would rewrite them, and
    // move the local target along.
    let would_move_target = !workspace.refname_is_segment(ref_name)
        && !workspace.is_target_or_upstream(ref_name, repo)?
        && is_in_target_history(ref_name, project_meta, repo)?;

    let editor = Editor::create(workspace, meta, repo, db)?;
    // The graph can lack a branch that isn't applied, or have it only for reading. Integrating
    // into the latter would report success without changing anything.
    let can_move = editor
        .try_select_reference(ref_name)
        .map(|selector| editor.lookup_step(selector))
        .transpose()?
        .is_some_and(|step| matches!(step, Step::Reference { mutable: true, .. }));
    if !can_move || would_move_target {
        let refusal = BranchNotApplied(ref_name.to_owned());
        let context = but_error::Context::new(refusal.to_string())
            .with_code(but_error::Code::PreconditionFailed);
        return Err(anyhow::Error::msg(refusal).context(context));
    }

    // Step 2: We traverse the editor graph and determine the divergence between the local and remote branch.
    let BranchMergeBaseCommits {
        local_commits: local_commit_selectors,
        upstream_commits: upstream_commit_selectors,
        merge_base: merge_base_selector,
    } = get_commits_until_merge_base(ref_name, upstream_ref_name.clone(), &editor)?;
    let local_commits = commit_ids_from_selectors(&editor, local_commit_selectors.iter().copied())?;
    let upstream_commits =
        commit_ids_from_selectors(&editor, upstream_commit_selectors.iter().copied())?;
    let merge_base = editor.lookup_pick(merge_base_selector)?;

    // Step 3: We determine the integration state of all the relevant commits, to know which are editable
    // and for display purposes.
    // All upstream commits are editable, regardless of integration.
    // Only the non-integrated local commits are editable.
    let candidate_selectors = local_commit_selectors
        .iter()
        .chain(upstream_commit_selectors.iter())
        .copied()
        .chain(std::iter::once(merge_base_selector))
        .collect::<Vec<_>>();
    let target_relations = target_ref_name
        .as_ref()
        .map(|target_ref_name| {
            let target_ref_selector = target_ref_name.as_ref().to_selector(&editor)?;
            classify_selectors_against_target_ref(
                &editor,
                target_ref_selector,
                &candidate_selectors,
            )
        })
        .transpose()?
        .unwrap_or_default();

    let first_local_not_integrated =
        editable_local_commits(&local_commits, &target_relations).next();
    let retained_base_selector = match first_local_not_integrated {
        Some(commit_id) => local_commits
            .iter()
            .position(|candidate| *candidate == commit_id)
            .and_then(|index| local_commit_selectors.get(index + 1).copied())
            .unwrap_or(merge_base_selector),
        None => local_commit_selectors
            .first()
            .copied()
            .unwrap_or(merge_base_selector),
    };
    let retained_ancestor_ids = traverse_pick_ancestor_ids(&editor, retained_base_selector)?;
    // Replaying an upstream commit already present below the rebuilt segment would make reconnecting
    // a retained local merge cyclic. Commits reachable only through the segment being replaced must
    // remain in the plan, notably when PickRemote discards that local merge.
    let upstream_commits = upstream_commits
        .into_iter()
        .filter(|id| !retained_ancestor_ids.contains(id))
        .collect::<Vec<_>>();

    // Step 4: Build the initial set of integration steps.
    let change_ids = if matches!(strategy, BranchIntegrationStrategy::SmartSquash) {
        explicit_change_ids(
            repo,
            local_commits.iter().chain(upstream_commits.iter()).copied(),
        )?
    } else {
        HashMap::new()
    };
    let initial_steps = initial_integration_steps(
        strategy,
        &local_commits,
        &upstream_commits,
        &target_relations,
        &change_ids,
    );

    // Step 5: Build the return payload, including the integration steps recommended
    // and the divergence display information.

    // We turn the commits into divergence commits, which are just decorated with extra information,
    // for display purposes.
    let divergence_local_only = local_commits
        .iter()
        .copied()
        .map(|commit_id| {
            divergence_commit(repo, commit_id, relation_for(&target_relations, commit_id))
        })
        .collect::<Result<Vec<_>>>()?;
    let divergence_upstream_only = upstream_commits
        .iter()
        .copied()
        .map(|commit_id| {
            divergence_commit(repo, commit_id, relation_for(&target_relations, commit_id))
        })
        .collect::<Result<Vec<_>>>()?;

    let (expected_target_tip, expected_upstream_tip) = if is_workspace_target(&editor, ref_name) {
        let (Some(local), Some(upstream)) = (
            editor.original_reference_tip(ref_name),
            editor.original_reference_tip(upstream_ref_name.as_ref()),
        ) else {
            bail_precondition!(
                "Refresh the workspace to load the target and tracking branch tips."
            );
        };
        (Some(local), Some(upstream))
    } else {
        (None, None)
    };
    let integration = InteractiveIntegration {
        expected_target_tip,
        expected_upstream_tip,
        steps: initial_steps,
        merge_base,
        first_local_not_integrated,
    };
    let mut divergence = IntegrationDivergenceDisplay {
        branch_ref_name: ref_name.to_owned(),
        upstream_ref_name: upstream_ref_name.into_owned(),
        local_only: divergence_local_only,
        upstream_only: divergence_upstream_only,
        merge_base: divergence_commit(
            repo,
            merge_base,
            relation_for(&target_relations, merge_base),
        )?,
    };
    let local_tip = divergence
        .local_only
        .first()
        .map(|commit| commit.id)
        .or(Some(merge_base));
    let upstream_tip = divergence
        .upstream_only
        .first()
        .map(|commit| commit.id)
        .or(Some(merge_base));
    add_ref_label(
        &mut divergence.local_only,
        &mut divergence.merge_base,
        local_tip,
        divergence.branch_ref_name.shorten().to_string(),
    );
    add_ref_label(
        &mut divergence.upstream_only,
        &mut divergence.merge_base,
        upstream_tip,
        divergence.upstream_ref_name.shorten().to_string(),
    );

    Ok(InitialBranchIntegration {
        integration,
        divergence,
    })
}

fn explicit_change_ids(
    repo: &gix::Repository,
    commit_ids: impl IntoIterator<Item = gix::ObjectId>,
) -> Result<HashMap<gix::ObjectId, but_core::ChangeId>> {
    commit_ids
        .into_iter()
        .map(|commit_id| {
            let raw_commit = repo.find_commit(commit_id)?;
            let commit = raw_commit.decode()?;
            let change_id = Headers::try_from_commit_headers(|| commit.extra_headers())
                .and_then(|headers| headers.change_id);
            Ok((commit_id, change_id))
        })
        .filter_map(|result| match result {
            Ok((commit_id, Some(change_id))) => Some(Ok((commit_id, change_id))),
            Ok((_, None)) => None,
            Err(err) => Some(Err(err)),
        })
        .collect()
}

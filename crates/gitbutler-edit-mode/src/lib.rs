use std::collections::HashMap;

use anyhow::{Context as _, Result, bail};
use bstr::{BString, ByteSlice};
use but_core::{
    Commit, IgnoredWorktreeTreeChangeStatus, RepositoryExt, TreeChange,
    commit::{Headers, SignCommit},
    ensure_files_available,
    ref_metadata::StackId,
    update_head_reference,
    worktree::checkout,
};
use but_ctx::{
    Context,
    access::{RepoExclusive, RepoShared},
};
use but_oxidize::{ObjectIdExt as _, gix_to_git2_index};
use but_rebase::graph_rebase::{Editor, Pick};
use git2::build::CheckoutBuilder;
use gitbutler_operating_modes::{
    EDIT_BRANCH_REF, EditModeMetadata, OperatingMode, WORKSPACE_BRANCH_REF,
    delete_edit_mode_metadata, operating_mode, read_edit_mode_metadata, write_edit_mode_metadata,
};
use gix::prelude::ObjectIdExt as _;
use serde::Serialize;

pub mod commands;

const UNCOMMITTED_CHANGES_REF: &str = "refs/gitbutler/edit-uncommitted-changes";

fn commit_title_to_merge_conflict_label(message: &bstr::BStr) -> String {
    gix::objs::commit::MessageRef::from_bytes(
        but_core::commit::strip_conflict_markers(message).as_ref(),
    )
    .title
    // For some reason, the title sometimes contains newlines at the end, so trim it.
    .trim_ascii_end()
    .to_str_lossy()
    .chars()
    .take(80)
    .collect()
}

/// Returns an index of the tree of `commit` if it is unconflicted, *or* produce a merged tree
/// if `commit` is conflicted. That tree is turned into an index that records the conflicts that occurred
/// during the merge.
fn get_commit_index(ctx: &Context, commit_id: gix::ObjectId) -> Result<git2::Index> {
    let repo = &*ctx.repo.get()?;
    let commit = Commit::from_id(commit_id.attach(repo))?;

    if let Some((base, ours, theirs)) = commit.conflicted_tree_ids()? {
        let repo = repo.clone().for_tree_diffing()?;
        // Merge without favoring a side this time to get a tree containing the actual conflicts.
        let merge_result = repo.merge_trees(
            base,
            ours,
            theirs,
            repo.default_merge_labels(),
            repo.tree_merge_options()?,
        )?;
        let conflict_kind = gix::merge::tree::TreatAsUnresolved::git();
        if !merge_result.index.has_unmerged_entries(conflict_kind) {
            tracing::warn!(
                "There must be an issue with conflict-commit creation as re-merging the conflicting trees didn't yield a conflicting index."
            );
        }
        let index = merge_result.index(conflict_kind, None)?;
        gix_to_git2_index(&index)
    } else {
        let commit_tree_id = commit.tree_id_or_auto_resolution()?;
        let index = repo.index_from_tree(&commit_tree_id)?;
        gix_to_git2_index(&index)
    }
}

/// Which sides of each conflicted path the merge of a conflicted `commit_id` records as index
/// stages, by path. An unconflicted commit has none.
fn conflict_presence(
    repo: &gix::Repository,
    commit_id: gix::ObjectId,
) -> Result<HashMap<BString, ConflictEntryPresence>> {
    let Some((base, ours, theirs)) =
        Commit::from_id(commit_id.attach(repo))?.conflicted_tree_ids()?
    else {
        return Ok(HashMap::new());
    };
    let repo = repo.clone().for_tree_diffing()?;
    let merge = repo.merge_trees(
        base,
        ours,
        theirs,
        repo.default_merge_labels(),
        repo.tree_merge_options()?,
    )?;
    let index = merge.index(gix::merge::tree::TreatAsUnresolved::git(), None)?;
    let mut presence = HashMap::<BString, ConflictEntryPresence>::new();
    for entry in index.entries() {
        let stage = entry.stage();
        if stage == gix::index::entry::Stage::Unconflicted {
            continue;
        }
        let sides =
            presence
                .entry(entry.path(&index).to_owned())
                .or_insert(ConflictEntryPresence {
                    ours: false,
                    theirs: false,
                    ancestor: false,
                });
        match stage {
            gix::index::entry::Stage::Base => sides.ancestor = true,
            gix::index::entry::Stage::Ours => sides.ours = true,
            gix::index::entry::Stage::Theirs => sides.theirs = true,
            gix::index::entry::Stage::Unconflicted => {}
        }
    }
    Ok(presence)
}

/// Make the ours side of a conflicted commit the HEAD of the edit branch.
///
/// The conflict is always resolved on top of that side, so it is the base to edit from.
fn create_base_commit(
    repo: &gix::Repository,
    concrete_commit: gix::objs::Commit,
    base_tree: gix::ObjectId,
) -> Result<gix::ObjectId> {
    let extra_headers: Vec<(BString, BString)> = Headers::try_from_commit(&concrete_commit)
        .map(|commit_headers| {
            let headers = Headers {
                conflicted: None,
                ..commit_headers
            };
            (&headers).into()
        })
        .unwrap_or_default();
    let message = but_core::commit::strip_conflict_markers(concrete_commit.message.as_ref());
    let commit = gix::objs::Commit {
        tree: base_tree,
        extra_headers,
        message,
        ..concrete_commit
    };
    Ok(repo.write_object(&commit)?.detach())
}

/// Write the tree of the worktree, uncommitted changes included.
///
/// The checkouts of edit mode delete untracked files, so it has them even if
/// `status.showUntrackedFiles` hides them.
fn worktree_tree(repo: &gix::Repository) -> Result<gix::ObjectId> {
    let mut repo = repo.clone();
    repo.config_snapshot_mut()
        .set_value(&gix::config::tree::Status::SHOW_UNTRACKED_FILES, "all")?;
    // The tree would lack its changes, and a checkout can fail halfway.
    let ignored = but_core::diff::worktree_changes_no_renames(&repo)?.ignored_changes;
    if let Some(change) = (ignored.iter())
        .find(|change| change.status == IgnoredWorktreeTreeChangeStatus::Inaccessible)
    {
        bail!(
            "There is no permission to access '{}'. Allow access to it and its directory, then try again",
            change.path
        );
    }
    #[expect(deprecated)]
    repo.create_wd_tree(0)
}

fn commit_uncommitted_changes(
    repo: &gix::Repository,
    uncommitted_changes: gix::ObjectId,
) -> Result<()> {
    repo.reference(
        UNCOMMITTED_CHANGES_REF,
        uncommitted_changes,
        gix::refs::transaction::PreviousValue::Any,
        "",
    )?;
    Ok(())
}

fn get_uncommitted_changes(repo: &gix::Repository) -> Result<gix::ObjectId> {
    let uncommitted_changes = repo
        .find_reference(UNCOMMITTED_CHANGES_REF)?
        .peel_to_tree()?
        .id;
    Ok(uncommitted_changes)
}

fn checkout_edit_branch(ctx: &Context, commit_id: gix::ObjectId) -> Result<()> {
    let repo = &*ctx.repo.get()?;
    #[expect(deprecated, reason = "checkout/index materialization boundary")]
    let git2_repo = &*ctx.git2_repo.get()?;
    let commit = Commit::from_id(commit_id.attach(repo))?;
    let their_label = format!(
        "Current commit: {}",
        commit_title_to_merge_conflict_label(commit.message.as_ref())
    );
    let parent_title = match commit.parents.first() {
        Some(id) => commit_title_to_merge_conflict_label(repo.find_commit(*id)?.message_raw()?),
        None => "(no commit)".to_owned(),
    };
    let our_label = format!("New base: {parent_title}");
    let base_commit_id = match commit.conflicted_tree_ids()? {
        Some((_, ours, _)) => create_base_commit(repo, commit.inner, ours.detach())?,
        None => commit_id,
    };
    let edit_branch_ref: gix::refs::FullName = EDIT_BRANCH_REF.try_into()?;
    repo.reference(
        edit_branch_ref.as_ref(),
        base_commit_id,
        gix::refs::transaction::PreviousValue::Any,
        "enter edit mode",
    )?;
    update_head_reference(
        repo,
        gix::refs::Target::Symbolic(edit_branch_ref),
        false,
        "enter edit mode",
        EDIT_BRANCH_REF.into(),
        0,
    )?;

    // Checkout the commit as unstaged changes
    // TODO this may not be necessary if the commit is unconflicted
    let mut index = get_commit_index(ctx, commit_id)?;

    git2_repo.checkout_index(
        Some(&mut index),
        Some(
            CheckoutBuilder::new()
                .force()
                .remove_untracked(true)
                .conflict_style_diff3(true)
                .ancestor_label("Common ancestor")
                .our_label(&our_label)
                .their_label(&their_label),
        ),
    )?;

    Ok(())
}

fn open_workspace_ref<'repo>(repo: &'repo gix::Repository) -> Result<gix::Reference<'repo>> {
    repo.find_reference(WORKSPACE_BRANCH_REF).with_context(|| {
        format!("expected the open workspace ref to exist: {WORKSPACE_BRANCH_REF}")
    })
}

/// TODO: This function must go away as it recreates an artificial traversal from the workspace,
/// probably because at some point the surrounding workspace couldn't be found anymore and was strictly required.
/// By now, edit-mode won't fully detach the commit-to-edit anymore, so the surrounding workspace should still be
/// found.
#[deprecated = "extra traversals must not be done and shouldn't be needed here."]
fn workspace_from_workspace_ref(ctx: &Context) -> Result<but_graph::Workspace> {
    let repo = ctx.repo.get()?;
    let meta = ctx.meta()?;
    let mut workspace_ref = open_workspace_ref(&repo)?;
    let workspace_commit_id = workspace_ref.peel_to_id()?.detach();
    but_graph::nosegment::workspace(
        &repo,
        &meta,
        but_graph::init::Overlay::default(),
        ctx.project_meta()?,
        Some(workspace_ref.name()),
        Some(workspace_commit_id),
        [],
        Vec::new(),
        false,
        but_graph::init::Options::limited().commits_limit_hint,
    )
}

fn ensure_stack_in_workspace(ctx: &Context, stack_id: StackId) -> Result<()> {
    #[allow(deprecated)]
    workspace_from_workspace_ref(ctx)?.try_find_stack_by_id(stack_id)?;
    Ok(())
}

pub(crate) fn enter_edit_mode(
    ctx: &Context,
    commit_oid: gix::ObjectId,
    stack_id: StackId,
    perm: &mut RepoExclusive,
) -> Result<EditModeMetadata> {
    let repo = &*ctx.repo.get()?;
    let edit_mode_metadata = EditModeMetadata {
        commit_oid,
        stack_id,
    };

    ensure_stack_in_workspace(ctx, stack_id)?;
    // Leaving it with changes to the commit would fail otherwise.
    but_core::branch::ensure_all_readable(repo)?;

    // Fail before writing anything if the index is already locked, as checkout would only
    // notice after refs and HEAD were moved. The probe is released so checkout can take it.
    drop(
        gix::lock::File::acquire(
            repo.index_path(),
            gix::lock::acquire::Fail::Immediately,
            None,
            repo.refs.shared_repository_permissions,
            Some(&gix::lock::acquire::resolve_symlink),
        )
        .context("Repository index is locked by another process")?,
    );

    // Leaving needs files that entering removes, so make sure they can be brought back.
    let edited = Commit::from_id(commit_oid.attach(repo))?
        .tree_id_or_auto_resolution()?
        .detach();
    let uncommitted = worktree_tree(repo)?;
    let workspace = repo.head_tree_id()?.detach();
    for (from, to) in [
        (uncommitted, edited),
        (edited, uncommitted),
        (edited, workspace),
    ] {
        ensure_files_available(repo, from, to)?;
    }

    commit_uncommitted_changes(repo, uncommitted)?;
    write_edit_mode_metadata(ctx, &edit_mode_metadata).context("Failed to persist metadata")?;
    if let Err(err) = checkout_edit_branch(ctx, commit_oid) {
        if let Err(err) = abort_and_return_to_workspace(ctx, true, perm) {
            tracing::error!(?err, "Failed to return to the workspace");
        }
        return Err(err.context("Failed to checkout edit branch"));
    }

    Ok(edit_mode_metadata)
}

/// Remove the references and metadata that [`enter_edit_mode`] created.
///
/// `HEAD` must already point back at the workspace branch before this is called, otherwise
/// deleting [`EDIT_BRANCH_REF`] would leave `HEAD` dangling.
fn cleanup_edit_mode(ctx: &Context, repo: &gix::Repository) -> Result<()> {
    for ref_name in [EDIT_BRANCH_REF, UNCOMMITTED_CHANGES_REF] {
        // Tolerate an already-absent ref, but surface real lookup failures.
        if let Some(reference) = repo.try_find_reference(ref_name)? {
            reference
                .delete()
                .with_context(|| format!("Failed to delete reference {ref_name}"))?;
        }
    }
    delete_edit_mode_metadata(ctx)?;
    Ok(())
}

pub(crate) fn abort_and_return_to_workspace(
    ctx: &Context,
    force: bool,
    perm: &mut RepoExclusive,
) -> Result<()> {
    let repo = &*ctx.repo.get()?;
    // Reading edits that are discarded anyway can fail, which would leave no way out.
    let worktree = (!force).then(|| worktree_tree(repo)).transpose()?;
    if let Some(worktree) = worktree
        && !changes_since_entering(ctx, perm.read_permission(), worktree)?.is_empty()
    {
        bail!(
            "The working tree differs from the original commit. A forced abort is necessary.\nIf you are seeing this message, please report it as a bug. The UI should have prevented this line getting hit."
        );
    }

    return_to_workspace(ctx, repo, worktree)?;
    cleanup_edit_mode(ctx, repo)
}

/// Check out the workspace with the uncommitted changes that entering saved. What the worktree holds
/// now is discarded, but if `worktree` is given, only as long as it is that.
fn return_to_workspace(
    ctx: &Context,
    repo: &gix::Repository,
    worktree: Option<gix::ObjectId>,
) -> Result<()> {
    #[expect(deprecated)]
    let mut workspace = workspace_from_workspace_ref(ctx)?;
    let mut meta = ctx.meta()?;
    let mut db = ctx.db.get_cache_mut()?;
    let mut editor = Editor::create(&mut workspace, &mut meta, repo, &mut db)?;
    editor.swap_uncommitted_changes(checkout::SwapUncommittedChanges {
        worktree,
        base: open_workspace_ref(repo)?.peel_to_tree()?.id,
        changed: get_uncommitted_changes(repo)?,
    })?;
    editor.rebase()?.materialize(Default::default())?;
    Ok(())
}

pub(crate) fn save_and_return_to_workspace(ctx: &Context, _perm: &mut RepoExclusive) -> Result<()> {
    let edit_mode_metadata = read_edit_mode_metadata(ctx).context("Failed to read metadata")?;
    #[expect(deprecated, reason = "checkout/index materialization boundary")]
    let git2_repo = &*ctx.git2_repo.get()?;
    let repo = &*ctx.repo.get()?;

    let head_commit = repo.head_commit()?;
    let decoded_head_commit = head_commit.decode()?;
    // Write out all the changes, including unstaged changes to a tree for re-committing
    let tree_id = worktree_tree(repo)?;
    let new_commit_oid = if decoded_head_commit.tree() == tree_id {
        head_commit.id
    } else {
        let commit = gix::objs::Commit::try_from(decoded_head_commit.clone())?;
        but_rebase::commit::create(
            repo,
            gix::objs::Commit {
                tree: tree_id,
                ..commit
            },
            but_rebase::commit::DateMode::CommitterUpdateAuthorKeep,
            SignCommit::IfSignCommitsEnabled,
            None,
        )?
    };

    let old_workspace_tree = {
        let workspace_commit = repo
            .find_reference(WORKSPACE_BRANCH_REF)?
            .peel_to_commit()?;
        let workspace_ref = gix::refs::FullName::try_from(WORKSPACE_BRANCH_REF)?;
        let mut meta = ctx.meta()?;
        let mut db = ctx.db.get_cache_mut()?;
        let mut workspace = but_graph::nosegment::workspace(
            repo,
            &meta,
            but_graph::init::Overlay::default(),
            ctx.project_meta()?,
            Some(workspace_ref.as_ref()),
            Some(workspace_commit.id),
            [],
            Vec::new(),
            false,
            but_graph::init::Options::limited().commits_limit_hint,
        )?;
        let mut editor = Editor::create(&mut workspace, &mut meta, repo, &mut db)?;
        let (target_selector, _commit) =
            editor.find_selectable_commit(edit_mode_metadata.commit_oid)?;

        editor.update_pick(target_selector, |_editor, _pick| {
            let mut pick = Pick::new_pick(new_commit_oid);
            // Do not replace new_commit_oid's parents with the parents of
            // edit_mode_metadata.commit_oid
            pick.preserved_parents = Some(decoded_head_commit.parents().collect());
            Ok(pick)
        })?;
        let outcome = editor.rebase()?;
        // HEAD is EDIT_BRANCH_REF and we do not need to re-checkout it (we
        // are checking out WORKSPACE_BRANCH_REF after this). As for needing to
        // "cherry pick" uncommitted changes from the old HEAD, we do not need to,
        // because there are none (they have been written to a tree earlier in this
        // function). Therefore, use `materialize_without_checkout`.
        outcome.materialize_without_checkout()?;
        workspace_commit.tree_id()?.detach()
    };
    ctx.invalidate_workspace_cache()?;

    git2_repo
        .set_head(WORKSPACE_BRANCH_REF)
        .context("Failed to set head reference")?;
    git2_repo.checkout_head(Some(CheckoutBuilder::new().force()))?;

    let mut index = git2_repo.merge_trees(
        &git2_repo.find_tree(old_workspace_tree.to_git2())?,
        &git2_repo.find_tree(get_uncommitted_changes(repo)?.to_git2())?,
        &git2_repo.head()?.peel_to_tree()?,
        None,
    )?;
    git2_repo.checkout_index(
        Some(&mut index),
        Some(
            CheckoutBuilder::new()
                .force()
                .remove_untracked(true)
                .conflict_style_diff3(true),
        ),
    )?;

    // Currently if the index goes wonky then files don't appear quite right.
    // This just makes sure the index is all good.
    let mut index = git2_repo.index()?;
    index.read_tree(&git2_repo.head()?.peel_to_tree()?)?;
    index.write()?;

    let session = git_meta_lib::Session::open(repo.path())?;
    session
        .target(&git_meta_lib::Target::commit(
            &new_commit_oid.to_hex().to_string(),
        )?)
        .set_add(
            "evolution-parent",
            &edit_mode_metadata.commit_oid.to_hex().to_string(),
        )?;

    cleanup_edit_mode(ctx, repo)?;

    Ok(())
}

#[derive(Serialize, Debug, Clone)]
#[cfg_attr(feature = "export-schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct ConflictEntryPresence {
    pub ours: bool,
    pub theirs: bool,
    pub ancestor: bool,
}
#[cfg(feature = "export-schema")]
but_schemars::register_sdk_type!(ConflictEntryPresence);

pub(crate) fn starting_index_state(
    ctx: &Context,
    perm: &RepoShared,
) -> Result<Vec<(TreeChange, Option<ConflictEntryPresence>)>> {
    let OperatingMode::Edit(metadata) = operating_mode(ctx, perm)? else {
        bail!("Starting index state can only be fetched while in edit mode")
    };

    let repo = &*ctx.repo.get()?;
    let commit = repo.find_commit(metadata.commit_oid)?;
    let but_commit = but_core::Commit::try_from(commit.clone())?;
    let commit_parent_tree = if but_commit.is_conflicted() {
        but_commit
            .tree_id_or_kind(but_core::commit::TreeKind::Base)?
            .detach()
    } else {
        commit
            .parent_ids()
            .next()
            .context("edited commit had no parent")?
            .object()?
            .try_into_commit()?
            .tree_id()?
            .detach()
    };

    let conflicts = conflict_presence(repo, metadata.commit_oid)?;

    let repo = ctx.repo.get()?;

    let tree_changes = but_core::diff::tree_changes(
        &repo,
        Some(commit_parent_tree),
        but_core::Commit::try_from(commit.clone())?
            .tree_id_or_kind(but_core::commit::TreeKind::Theirs)?
            .detach(),
    )?;

    let outcome = tree_changes
        .into_iter()
        .map(|tc| (tc.clone(), conflicts.get(&tc.path).cloned()))
        .collect();

    Ok(outcome)
}

pub(crate) fn changes_from_initial(ctx: &Context, perm: &RepoShared) -> Result<Vec<TreeChange>> {
    let worktree = worktree_tree(&*ctx.repo.get()?)?;
    changes_since_entering(ctx, perm, worktree)
}

/// What differs between the commit being edited and `worktree`.
fn changes_since_entering(
    ctx: &Context,
    perm: &RepoShared,
    worktree: gix::ObjectId,
) -> Result<Vec<TreeChange>> {
    let OperatingMode::Edit(metadata) = operating_mode(ctx, perm)? else {
        bail!("Starting index state can only be fetched while in edit mode")
    };

    let repo = &*ctx.repo.get()?;
    let commit = repo.find_commit(metadata.commit_oid)?;
    let base = but_core::Commit::try_from(commit)?.tree_id_or_auto_resolution()?;

    let repo = ctx.repo.get()?;
    let tree_changes = but_core::diff::tree_changes(&repo, Some(base.into()), worktree)?;
    Ok(tree_changes)
}

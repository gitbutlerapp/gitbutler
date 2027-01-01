//! Project initialization: set the default target without entering the managed workspace.
//!
//! This is the replacement for the legacy `set_base_branch()`, which coupled setting the
//! target with moving the user onto `refs/heads/gitbutler/workspace`. Now that the
//! application can operate on any branch, the target can be set at any time.

use anyhow::{Context as _, Result};
use bstr::{BString, ByteSlice};
use but_core::{
    git_config::{
        edit_repo_config, ensure_config_value, open_repo_local_config_for_reading, set_config_value,
    },
    ref_metadata::{LocalRefName, PROJECT_TARGET_REF, ProjectMeta, UnresolvedLegacyTargetRefError},
};
use but_error::bail_precondition;

const FALLBACK_TARGET_BRANCHES: &[&str] = &["main", "master"];

/// The chosen target tracks a branch that its remote doesn't have, as when the remote renamed it.
#[derive(Debug)]
pub struct MissingUpstreamError {
    /// The missing remote-tracking branch, such as `refs/remotes/origin/main`.
    pub upstream: gix::refs::FullName,
    /// The remote's branch to target instead, if its branches make that choice clear.
    pub replacement: Option<gix::refs::FullName>,
}

impl std::fmt::Display for MissingUpstreamError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "The target branch tracks {}, which the remote doesn't have",
            self.upstream.shorten()
        )
    }
}

impl std::error::Error for MissingUpstreamError {}

/// Infer a default target branch without changing repository state.
///
/// If the repository has an unambiguous default fetch remote, prefer the unique local branch
/// tracking its symbolic `HEAD`, followed by those tracking its `main` and `master` branches.
/// Skip remote candidates without a unique local counterpart, then try local `main` and `master`.
/// A repository without remotes and with a single branch, whatever its name, targets that branch.
/// Candidates must resolve to a commit, and can't be the workspace branch, which a clone of a
/// repository in workspace mode starts on. Returns `None` if no suitable local branch is found.
pub fn infer_default_target_ref(repo: &gix::Repository) -> Result<Option<LocalRefName>> {
    if let Some(remote_name) = repo.remote_default_name(gix::remote::Direction::Fetch) {
        let remote_name = remote_name
            .to_str()
            .context("default remote name is not UTF-8")?;

        let remote_head_ref = format!("refs/remotes/{remote_name}/HEAD");
        if let Ok(head_ref) = repo.find_reference(remote_head_ref.as_str())
            && let Some(branch_name) = head_ref.target().try_name()
            && is_existing_branch_on_remote(repo, branch_name, remote_name)?
            && let Some(local_target) = infer_local_tracking_target(repo, branch_name)?
        {
            return Ok(Some(local_target));
        }

        for branch_name in FALLBACK_TARGET_BRANCHES {
            let full_name: gix::refs::FullName =
                format!("refs/remotes/{remote_name}/{branch_name}").try_into()?;
            if is_existing_branch_on_remote(repo, full_name.as_ref(), remote_name)?
                && let Some(local_target) = infer_local_tracking_target(repo, full_name.as_ref())?
            {
                return Ok(Some(local_target));
            }
        }
    }

    for branch_name in FALLBACK_TARGET_BRANCHES {
        let full_name: gix::refs::FullName = format!("refs/heads/{branch_name}").try_into()?;

        if repo
            .try_find_reference(full_name.as_ref())?
            .is_some_and(|mut reference| reference.peel_to_commit().is_ok())
        {
            return Ok(Some(LocalRefName::new(full_name)?));
        }
    }

    if repo.remote_names().is_empty() {
        return only_local_branch(repo);
    }
    Ok(None)
}

/// The repository's only local branch, not counting GitButler's own under `gitbutler/`, if it
/// resolves to a commit. One that can't be read counts as another branch.
fn only_local_branch(repo: &gix::Repository) -> Result<Option<LocalRefName>> {
    let references = repo.references()?;
    let mut branches = references.local_branches()?.filter(|branch| {
        !(branch.as_ref()).is_ok_and(|branch| branch.name().shorten().starts_with(b"gitbutler/"))
    });
    let (Some(Ok(mut branch)), None) = (branches.next(), branches.next()) else {
        return Ok(None);
    };
    if branch.peel_to_commit().is_err() {
        return Ok(None);
    }
    Ok(Some(LocalRefName::new(branch.name().to_owned())?))
}

/// Find the unique local branch whose configured upstream is `remote_ref`.
///
/// Returns `None` if no branch matches, multiple branches match, or the local tip
/// cannot resolve to a commit.
fn infer_local_tracking_target(
    repo: &gix::Repository,
    remote_ref: &gix::refs::FullNameRef,
) -> Result<Option<LocalRefName>> {
    use but_core::ref_metadata::{LocalTrackingBranchMatch, find_local_tracking_branch};

    let candidate = match find_local_tracking_branch(remote_ref, repo)? {
        LocalTrackingBranchMatch::Unique(name) => name,
        LocalTrackingBranchMatch::None | LocalTrackingBranchMatch::Ambiguous { .. } => {
            return Ok(None);
        }
    };
    if but_core::is_workspace_ref_name(candidate.as_local_full_name_ref()) {
        return Ok(None);
    }
    Ok(repo
        .try_find_reference(candidate.as_local_full_name_ref())?
        .is_some_and(|mut reference| reference.peel_to_commit().is_ok())
        .then_some(candidate))
}

fn is_existing_branch_on_remote(
    repo: &gix::Repository,
    ref_name: &gix::refs::FullNameRef,
    expected_remote: &str,
) -> Result<bool> {
    let belongs_to_expected_remote =
        but_core::extract_remote_name_and_short_name(ref_name, &repo.remote_names())
            .is_some_and(|(remote_name, _)| remote_name == expected_remote);
    if !belongs_to_expected_remote {
        return Ok(false);
    }

    Ok(repo
        .try_find_reference(ref_name)?
        .is_some_and(|mut reference| reference.peel_to_commit().is_ok()))
}

/// Return the merge-base of `head` and `target_head`, or an actionable precondition failure when
/// their histories are unrelated or incomplete.
fn merge_base_with_target(
    repo: &gix::Repository,
    head: gix::ObjectId,
    target_head: gix::ObjectId,
) -> Result<gix::ObjectId> {
    match repo.merge_base(head, target_head) {
        Ok(Some(id)) => Ok(id.detach()),
        Ok(None) => bail_precondition!(
            "The selected target has no common history with HEAD. Fetch more history or choose another branch."
        ),
        Err(err) => Err(err).context(format!(
            "Failed to calculate merge base between {head} and {target_head}"
        )),
    }
}

/// Return whether `commit` exists and is reachable from `target_head`.
fn target_contains_commit(
    repo: &gix::Repository,
    target_head: gix::ObjectId,
    commit: gix::ObjectId,
) -> Result<bool> {
    if repo.try_find_object(commit)?.is_none() {
        return Ok(false);
    }
    repo.is_ancestor(commit, target_head).with_context(|| {
        format!("Failed to validate existing target commit {commit} against {target_head}")
    })
}

/// Resolve the cutoff when explicitly changing targets, using stable tip snapshots.
pub fn resolve_target_commit(
    repo: &gix::Repository,
    head: gix::ObjectId,
    target_head: gix::ObjectId,
    existing: Option<gix::ObjectId>,
) -> Result<gix::ObjectId> {
    let merge_base = merge_base_with_target(repo, head, target_head)?;
    match existing {
        Some(existing) if target_contains_commit(repo, target_head, existing)? => Ok(existing),
        _ => Ok(merge_base),
    }
}

/// Make the local branch `target_ref` the project's default target and initialize project metadata,
/// without changing the currently checked out branch.
///
/// This performs the metadata-only parts of the legacy `set_base_branch()`:
///
/// * repair partially migrated target metadata before applying the target change,
/// * store the target as [`ProjectMeta`] via [`ProjectMeta::persist()`],
/// * set `log.excludeDecoration = refs/gitbutler` in the repository-local Git config,
/// * make `target_ref` track the default remote's branch of the same name if it tracks nothing.
///
/// The workspace branch and a stored cutoff whose object is missing are rejected without
/// changing metadata.
/// Re-setting the same target preserves its stored cutoff. Without a stored cutoff, initialization
/// uses the configured upstream tip, or the local tip if no upstream is configured. An unavailable
/// upstream is a [`MissingUpstreamError`], not a reason to use local history instead. The exception
/// is a remote without branches, as in a clone of an empty repository: the cutoff is then the
/// target's first commit.
/// Changing targets retains the old cutoff if reachable from the new local target, otherwise it
/// uses the merge-base with `HEAD`. A target that starts tracking an upstream here changes to the
/// upstream's tip in the same way, so a cutoff past it, left by pulls onto a target that tracked
/// nothing, isn't kept. The local target is always validated against `HEAD` before writing.
/// `push_remote`, if `Some`, is validated and stored; if `None`, an existing push remote
/// is kept as is.
///
/// A legacy remote target that no local branch or several local branches track is replaced by
/// `target_ref` as if it was the same target, so its stored cutoff and push remote are kept.
///
/// Unlike `set_base_branch()`, this neither creates stacks, nor updates the workspace
/// commit, nor checks anything out. The caller is expected to hold exclusive worktree
/// access, and to reload `repo` and invalidate any cached workspace projection afterwards.
pub fn set_target_ref_and_init_project(
    repo: &gix::Repository,
    target_ref: &LocalRefName,
    push_remote: Option<String>,
) -> Result<()> {
    if but_core::is_workspace_ref_name(target_ref.as_local_full_name_ref()) {
        bail_precondition!(
            "GitButler manages {target_ref} itself, so it can't be the target. Choose another branch."
        );
    }
    let project_meta = match ProjectMeta::resolve(repo) {
        Ok(project_meta) => project_meta,
        // Choosing a target is how the user picks the local branch for a legacy remote target
        // that doesn't identify one, so read the stored metadata as if the choice was stored already.
        Err(err) if err.is::<UnresolvedLegacyTargetRefError>() => {
            let mut config = open_repo_local_config_for_reading(repo)?;
            set_config_value(&mut config, PROJECT_TARGET_REF, target_ref.to_string())?;
            ProjectMeta::try_from_config(&config, repo)?
        }
        Err(err) => return Err(err),
    };
    if let Some(cutoff) = project_meta.target_commit_id
        && repo.try_find_object(cutoff)?.is_none()
    {
        bail_precondition!(
            "The stored workspace cutoff commit {cutoff} is missing. Fetch or restore the missing history before setting the target."
        );
    }
    let mut updated =
        but_core::ref_metadata::repair_target_metadata_for_migration(&project_meta, repo);
    updated.target_ref = Some(target_ref.clone());

    let target_head = repo
        .try_find_reference(target_ref.as_local_full_name_ref())?
        .with_context(|| format!("target branch '{target_ref}' not found"))?
        .peel_to_commit()
        .with_context(|| format!("failed to peel branch '{target_ref}' to commit"))?
        .id;

    let head = repo.head_id().context("Failed to resolve HEAD")?.detach();
    let upstream = upstream_to_track(repo, target_ref, target_head)?;
    let changing_target = project_meta
        .target_ref
        .as_ref()
        .is_some_and(|existing| existing != target_ref);
    let target_sha = match &upstream {
        Some((_, _, tip)) => {
            merge_base_with_target(repo, head, target_head)?;
            resolve_target_commit(repo, head, *tip, updated.target_commit_id)?
        }
        None if changing_target => {
            resolve_target_commit(repo, head, target_head, updated.target_commit_id)?
        }
        None => {
            merge_base_with_target(repo, head, target_head)?;
            if updated.target_commit_id.is_none()
                && let Some(upstream) = updated.remote_target_ref(repo)?
                && repo.try_find_reference(upstream.as_ref())?.is_none()
            {
                if !remote_is_empty(repo, upstream.as_ref())? {
                    let replacement = replacement_for_upstream(repo, upstream.as_ref(), head);
                    return Err(MissingUpstreamError {
                        upstream,
                        replacement,
                    }
                    .into());
                }
                first_commit(repo, target_head)?
            } else {
                updated.resolve_target_commit(repo)?
            }
        }
    };

    updated.push_remote = match push_remote {
        Some(name) => {
            repo.find_remote(name.as_str())
                .with_context(|| format!("failed to find remote {name}"))?;
            Some(name)
        }
        // Unlike the legacy `set_base_branch()`, keep an existing push remote instead of
        // clearing it - the target may be (re-)set at any time.
        None => updated.push_remote,
    };

    // Before the target is stored, so it's never stored without the upstream it fetches from.
    edit_repo_config(repo, gix::config::Source::Local, |config| {
        ensure_config_value(config, "log.excludeDecoration", "refs/gitbutler")
            .context("failed to set log.excludeDecoration")?;
        if let Some((remote, merge, _)) = &upstream {
            let mut branch = config.section_mut_or_create_new(
                "branch",
                Some(target_ref.as_local_full_name_ref().shorten()),
            )?;
            branch.set(gix::config::tree::Branch::REMOTE.name, remote.as_bstr())?;
            branch.set(gix::config::tree::Branch::MERGE.name, merge.as_bstr())?;
        }
        Ok(())
    })?;
    updated.target_commit_id = Some(target_sha);
    updated.persist(repo)?;
    Ok(())
}

/// Whether the remote that the remote-tracking branch `name` is of has no branches here, as before
/// the first push to a new repository.
pub fn remote_is_empty(repo: &gix::Repository, name: &gix::refs::FullNameRef) -> Result<bool> {
    let Some((remote, _)) =
        but_core::extract_remote_name_and_short_name(name, &repo.remote_names())
    else {
        return Ok(false);
    };
    Ok(repo
        .references()?
        .prefixed(format!("refs/remotes/{remote}/").as_str())?
        .all(|branch| branch.is_ok_and(|branch| branch.name().as_bstr().ends_with(b"/HEAD"))))
}

/// The branch to target in place of the missing `upstream`: the one its remote's `HEAD` names,
/// `main`, `master`, or its only one if `HEAD` still names `upstream`, which the remote then had.
/// `None` if there is no such branch, or if it can't be the target as it shares no history with
/// `head`. Lookup errors also give `None`, so they can't replace the error this is a hint for.
fn replacement_for_upstream(
    repo: &gix::Repository,
    upstream: &gix::refs::FullNameRef,
    head: gix::ObjectId,
) -> Option<gix::refs::FullName> {
    let (remote, _) = but_core::extract_remote_name_and_short_name(upstream, &repo.remote_names())?;
    let prefix = format!("refs/remotes/{remote}/");
    let find = |name: &str| repo.find_reference(format!("{prefix}{name}").as_str()).ok();

    let remote_head = find("HEAD");
    let had_upstream =
        (remote_head.as_ref()).is_some_and(|head| head.target().try_name() == Some(upstream));
    let only_branch = || {
        let references = repo.references().ok()?;
        let mut branches = (references.prefixed(prefix.as_str()).ok()?)
            .filter_map(Result::ok)
            .filter(|branch| !branch.name().as_bstr().ends_with(b"/HEAD"));
        branches.next().filter(|_| branches.next().is_none())
    };
    let mut branch = remote_head
        .and_then(|head| head.follow()?.ok())
        .or_else(|| FALLBACK_TARGET_BRANCHES.iter().find_map(|name| find(name)))
        .or_else(|| had_upstream.then(only_branch)?)?;
    let tip = branch.peel_to_commit().ok()?.id;
    repo.merge_base(head, tip).ok()??;
    Some(branch.name().to_owned())
}

/// The commit that the first-parent history of `tip` starts with.
fn first_commit(repo: &gix::Repository, tip: gix::ObjectId) -> Result<gix::ObjectId> {
    let first = repo.rev_walk([tip]).first_parent_only().all()?.last();
    Ok(first.context("BUG: history includes its tip")??.id)
}

/// The upstream to make `target_ref` track if it tracks nothing: the branch named as it on the
/// default remote, like origin/main for main, as `git branch --set-upstream-to=origin/main main`
/// would. A target without an upstream is never fetched, so a `main` pushed without `-u` would
/// otherwise not see what lands on the remote.
///
/// Returns the remote, the branch on it, and the tip of its remote-tracking branch. A branch with
/// an upstream of its own gets `None`, and so does one the remote has no related branch for.
/// [`set_target_ref_and_init_project()`] makes the target track it.
pub fn upstream_to_track(
    repo: &gix::Repository,
    target_ref: &LocalRefName,
    target_head: gix::ObjectId,
) -> Result<Option<(BString, gix::refs::FullName, gix::ObjectId)>> {
    let name = target_ref.as_local_full_name_ref();
    let fetch = gix::remote::Direction::Fetch;
    // A configured upstream counts even where no refspec maps it, like one on `.`.
    if repo.branch_remote_ref_name(name, fetch).is_some()
        || repo.branch_remote_name(name.shorten(), fetch).is_some()
    {
        return Ok(None);
    }
    let Some(mut tracking) = repo.remote_default_name(fetch) else {
        return Ok(None);
    };
    tracking.push(b'/');
    tracking.extend_from_slice(name.shorten());
    let tracking = gix::refs::Category::RemoteBranch.to_full_name(tracking.as_bstr())?;
    let Some(mut tracking_ref) = repo.try_find_reference(tracking.as_ref())? else {
        return Ok(None);
    };
    let tip = tracking_ref.peel_to_commit()?.id;
    // One of the same name but unrelated, like a hosted repository's first commit, is another branch.
    if repo.merge_base(target_head, tip)?.is_none() {
        return Ok(None);
    }
    let (merge, remote) =
        match repo.upstream_branch_and_remote_for_tracking_branch(tracking.as_ref()) {
            Ok(Some(found)) => found,
            // No remote fetches into it, like gb-local which only has a URL.
            Ok(None) => return Ok(None),
            Err(err) => {
                tracing::warn!(
                    "not tracking {tracking}, as the remotes can't tell what fetches it: {err}"
                );
                return Ok(None);
            }
        };
    let remote = remote
        .name()
        .expect("a remote loaded by name is never anonymous")
        .as_bstr()
        .to_owned();
    Ok(Some((remote, merge, tip)))
}

/// Set the remote used to publish branches without changing the default target.
///
/// The remote and existing target are validated before project metadata is persisted. The caller
/// is expected to hold exclusive repository access and invalidate cached workspace projections
/// afterwards.
pub fn set_push_remote(repo: &gix::Repository, push_remote: String) -> Result<()> {
    let mut project_meta = but_core::ref_metadata::repair_target_metadata_for_migration(
        &ProjectMeta::resolve(repo)?,
        repo,
    );
    project_meta
        .target_ref_or_err()
        .context("cannot set push remote without a default target")?;
    repo.find_remote(push_remote.as_str())
        .with_context(|| format!("failed to find remote {push_remote}"))?;

    project_meta.push_remote = Some(push_remote);
    project_meta.persist(repo)?;
    Ok(())
}

/// Make `commit`, created without a parent, the first commit of the unborn branch `branch`, as
/// `git commit` does in a new repository: the index takes the commit's tree, then `branch` is
/// created. A project without a target then takes the one [`infer_default_target_ref()`] finds
/// now that there is history.
///
/// The caller is expected to hold exclusive worktree access, and to invalidate any cached
/// workspace projection afterwards.
pub fn publish_first_commit(
    repo: &gix::Repository,
    branch: &gix::refs::FullNameRef,
    commit: gix::ObjectId,
) -> Result<()> {
    let tree_id = repo.find_commit(commit)?.tree_id()?;
    let tree_index = repo.index_from_tree(&tree_id)?;
    let mut index = repo.index_or_empty()?.into_owned_or_cloned();
    let removed_paths: Vec<_> = index
        .entries()
        .iter()
        .filter(|entry| {
            tree_index
                .entry_by_path_and_stage(entry.path(&index), gix::index::entry::Stage::Unconflicted)
                .is_none()
        })
        .map(|entry| entry.path(&index).to_owned())
        .collect();
    let mut edit = but_core::index::Edit::new(&mut index);
    for path in removed_paths {
        edit.remove(path.as_ref());
    }
    for entry in tree_index.entries() {
        edit.upsert(
            entry.path(&tree_index),
            entry.id,
            entry.mode,
            but_core::index::Stat::Unknown,
        );
    }
    edit.finish();

    // Persist the index before publishing the commit, so an index-write failure leaves HEAD unborn.
    index.write(
        Default::default(),
        repo.refs.shared_repository_permissions,
        repo.fsync_settings()
            .method_for(gix::config::fsync::Components::INDEX),
    )?;

    repo.reference(
        branch,
        commit,
        gix::refs::transaction::PreviousValue::MustNotExist,
        "commit (initial): initial commit",
    )?;

    // Target inference found nothing while HEAD was unborn. Initialize it now so that
    // workspace projections built right after can resolve it. Only a target this root commit
    // starts shares history with it: on an orphan branch beside an existing one, as a new
    // `gh-pages`, the commit stands and the project keeps no target.
    let mut project_meta = ProjectMeta::resolve(repo)?;
    if project_meta.target_ref.is_none()
        && let Some(target) = infer_default_target_ref(repo)?
        && target.as_local_full_name_ref() == branch
    {
        project_meta.target_ref = Some(target.clone());
        if project_meta.target_commit_id.is_none()
            && let Some(upstream) = project_meta.remote_target_ref(repo)?
            && repo.try_find_reference(upstream.as_ref())?.is_none()
        {
            // The upstream doesn't exist until the first push. Setting the target accepts that only
            // while the remote is empty, so store the cutoff here for one with other branches.
            project_meta.target_commit_id = Some(commit);
            project_meta.persist(repo)?;
        }
        set_target_ref_and_init_project(repo, &target, None)?;
    }
    Ok(())
}

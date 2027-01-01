//! This module makes an attempt to build a push implementation that is as
//! non-legacy as possible without doing some larger re-plumbing around the
//! gitbutler-git crate.
//!
//! This module should avoid legacy data structures where possible.

use std::str::FromStr as _;

use anyhow::{Context as _, Result};
use bstr::{BStr, BString, ByteSlice, ByteVec};
use but_core::{
    RepositoryExt as _,
    commit::{SignCommit, TreeKind},
    ensure_files_available, extract_remote_name_and_short_name,
    ref_metadata::ProjectMeta,
};
use but_db::DbHandle;
use but_rebase::graph_rebase::cherry_pick::{
    CherryPickOutcome, PickMode, TreeMergeMode, cherry_pick,
};
pub use gitbutler_git::is_remote_rejection;
use gitbutler_git::{
    PushResult, fetch_push_destination_with_askpass, fetch_with_askpass, push_with_askpass,
};
use gitbutler_reference::RemoteRefname;
use gitbutler_repo::hooks;
use gix::{prelude::ObjectIdExt as _, refs::Category};
use indexmap::IndexMap;
use itertools::Itertools as _;

use crate::{
    RefInfo, WorkspaceCommit,
    ref_info::{LocalCommitRelation, Segment},
    ui::PushStatus,
    upstream_integration::tips_so_far,
};

/// The repository's `pre-push` hook turned a push down, with what the hook printed.
///
/// It sits below the [`but_error::Context`] with the message, so callers can tell this refusal
/// from other preconditions by downcasting to it.
#[derive(Debug)]
pub struct PrePushHookFailed(pub String);

impl std::fmt::Display for PrePushHookFailed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "pre-push hook failed:\n{}", self.0)
    }
}

impl PrePushHookFailed {
    fn refusal(output: &str) -> anyhow::Error {
        let failed = Self(output.trim_end().to_owned());
        let refusal = but_error::Context::new(failed.to_string())
            .with_code(but_error::Code::PreconditionFailed);
        anyhow::anyhow!(failed).context(refusal)
    }
}

/// The local target branch while the remote it tracks doesn't have it, as after the first commit in
/// a clone of an empty repository.
pub struct UnpublishedTarget {
    /// The local target branch, such as `refs/heads/main`.
    pub branch: gix::refs::FullName,
    /// The commit the branch points to.
    pub tip: gix::ObjectId,
    /// The remote-tracking branch that a push creates, such as `refs/remotes/origin/main`.
    pub upstream: gix::refs::FullName,
    /// The name of the remote.
    pub remote: String,
    /// The tips of the remote's branches as of the last fetch, none if the remote is empty.
    pub remote_tips: Vec<gix::ObjectId>,
}

impl UnpublishedTarget {
    /// Return `None` if the target is on its remote or tracks none, and with Gerrit, which only
    /// takes changes for a branch it already has.
    pub fn find(repo: &gix::Repository, project_meta: &ProjectMeta) -> Result<Option<Self>> {
        if let Some(target) = &project_meta.target_ref
            && let Some(upstream) = project_meta.remote_target_ref(repo)?
            && repo.try_find_reference(upstream.as_ref())?.is_none()
            && let Some(mut branch) = repo.try_find_reference(target.as_local_full_name_ref())?
            && let Some((remote, _)) =
                extract_remote_name_and_short_name(upstream.as_ref(), &repo.remote_names())
            && !repo.git_settings()?.gitbutler_gerrit_mode.unwrap_or(false)
        {
            let remote_tips = repo
                .references()?
                .prefixed(format!("refs/remotes/{remote}/").as_str())?
                .filter_map(|reference| Some(reference.ok()?.peel_to_commit().ok()?.id))
                .collect();
            return Ok(Some(Self {
                tip: branch.peel_to_commit()?.id,
                branch: branch.name().to_owned(),
                upstream,
                remote,
                remote_tips,
            }));
        }
        Ok(None)
    }

    /// The commits of the target that the remote doesn't have, starting at the tip.
    pub fn commits(&self, repo: &gix::Repository) -> Result<Vec<gix::ObjectId>> {
        repo.rev_walk([self.tip])
            .with_hidden(self.remote_tips.iter().copied())
            .all()?
            .map(|info| Ok(info?.id))
            .collect()
    }
}

/// Whether a push may replace what is on the remote.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Force {
    /// Only add to it, as Git does by itself.
    No,
    /// Replace it, as when the user was asked first.
    Yes,
    /// Replace it, but never [`RemoteCommits`], and leave out branches beneath the pushed one that
    /// are only behind their remote. This is for a push that forces without asking.
    KeepTheirs,
}

/// What a remote branch has that its local branch doesn't, as when a teammate pushed to it.
///
/// A push with [`Force::KeepTheirs`] is refused with [`but_error::Code::GitForcePushProtection`],
/// or [`but_error::Code::GitNonFastForward`] on the target's upstream, rather than replace that.
/// This sits below the code, so callers can name the commits by downcasting to it.
#[derive(Debug)]
pub struct RemoteCommits {
    /// The local branch, such as `refs/heads/feature`.
    pub branch: gix::refs::FullName,
    /// The remote-tracking branch, such as `refs/remotes/origin/feature`.
    pub upstream: gix::refs::FullName,
    /// The commits to pick onto the branch to keep their changes, oldest first.
    pub commits: Vec<gix::ObjectId>,
}

impl std::fmt::Display for RemoteCommits {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (upstream, branch) = (self.upstream.shorten(), self.branch.shorten());
        write!(f, "'{upstream}' has commits that '{branch}' doesn't")
    }
}

impl RemoteCommits {
    /// What a push of `branch` would refuse to replace, if `upstream` had such commits at the last
    /// fetch. A remote can push to another place than it fetches from, and only what is there counts.
    pub fn find_before_push(
        repo: &gix::Repository,
        project_meta: &ProjectMeta,
        force_push_protection: bool,
        branch: &gix::refs::FullNameRef,
        upstream: &gix::refs::FullNameRef,
    ) -> Result<Option<Self>> {
        let find = |tip| {
            Self::find(
                repo,
                project_meta,
                force_push_protection,
                branch,
                upstream,
                tip,
            )
        };
        if find(remote_before_sha(repo, upstream)?)?.is_none() {
            return Ok(None);
        }
        match fetch_push_destination_with_askpass(repo, upstream)? {
            Some(tip) => find(tip),
            None => Ok(None),
        }
    }

    /// Return `None` if a push of `branch` may replace `remote_tip`, where `upstream` is on the remote.
    ///
    /// It may if the branch once pointed to the same commit, or if the branch has some version of
    /// each commit there, or had it when it was last pushed. That is so after picking them, and after
    /// GitHub rebased the branch once the pull request below was merged. With `force_push_protection`,
    /// that version has to have the same author and message. On the target's upstream every commit
    /// counts, as others build on it.
    fn find(
        repo: &gix::Repository,
        project_meta: &ProjectMeta,
        force_push_protection: bool,
        branch: &gix::refs::FullNameRef,
        upstream: &gix::refs::FullNameRef,
        remote_tip: gix::ObjectId,
    ) -> Result<Option<Self>> {
        if remote_tip.is_null() {
            return Ok(None);
        }
        let had = tips_so_far(repo, branch)?;
        let tip = *had.first().context("the branch has a tip")?;
        if had.contains(&remote_tip) || repo.is_ancestor(remote_tip, tip)? {
            return Ok(None);
        }
        let target = project_meta.remote_target_ref(repo)?;
        let to_target = target
            .as_ref()
            .is_some_and(|name| name.as_ref() == upstream);
        let last_pushed = match to_target {
            true => Vec::new(),
            false => last_pushed(repo, upstream, &had)?,
        };
        let tips: Vec<_> = [tip].into_iter().chain(last_pushed).collect();
        let target_tip = match target {
            Some(target) if !to_target => Some(remote_before_sha(repo, target.as_ref())?),
            _ => None,
        }
        .filter(|id| !id.is_null());

        // What stays the same when a commit is picked, rebased, amended or its conflict is resolved.
        let origin = |id| -> Result<_> {
            let commit = repo.find_commit(id)?;
            let message = but_core::commit::strip_conflict_markers(commit.message_raw()?);
            Ok((commit.author()?.to_owned()?, message.trim_end().to_owned()))
        };
        let base = repo.merge_base(tip, remote_tip)?.map(|id| id.detach());
        let commits_of = |tips: &[gix::ObjectId]| -> Result<Vec<_>> {
            repo.rev_walk(tips.iter().copied())
                .with_hidden(target_tip.into_iter().chain(base))
                .all()?
                .map(|info| {
                    let id = info?.id;
                    Ok((id, origin(id)?))
                })
                .collect()
        };
        let ours = commits_of(&tips)?;
        let versions = commits_of(&[&tips[..], &had].concat())?;
        let in_memory = repo.clone().with_object_memory();
        let has = |tip, commit| has_changes_of(&in_memory, tip, commit);
        let is_ours = |id, needs_version: bool| -> Result<bool> {
            let origin = origin(id)?;
            if !ours.iter().any(|(_, ours)| *ours == origin) {
                return Ok(!needs_version && has(tip, id)?);
            }
            // Someone else's amend keeps the author and message, and can take something out.
            for (version, _) in versions.iter().filter(|(_, version)| *version == origin) {
                if has(*version, id)? && has(id, *version)? {
                    return Ok(true);
                }
            }
            Ok(false)
        };

        let mut theirs = repo
            .rev_walk([remote_tip])
            .with_hidden(tips.iter().copied().chain(target_tip))
            .sorting(gix::revision::walk::Sorting::ByCommitTime(
                gix::traverse::commit::simple::CommitTimeOrder::NewestFirst,
            ))
            .all()?
            .collect::<Result<Vec<_>, _>>()?;
        theirs.reverse();
        let mut commits = Vec::new();
        for info in theirs {
            // What follows a missing commit can build on it, like its revert. Merges only bring in
            // what is checked on its own, like the target with GitHub's "Update branch".
            let is_merge = info.parent_ids().count() > 1;
            let needs_version = !is_merge && (force_push_protection || !commits.is_empty());
            let is_ours = match to_target {
                true => Ok(false),
                false => is_ours(info.id, needs_version),
            };
            if is_ours.is_err() && lacks_files_of(repo, &info) {
                let theirs = upstream.shorten();
                let target = target_tip.map_or(String::new(), |tip| format!(" {tip}"));
                but_error::bail_precondition!(
                    "This partial clone hasn't downloaded the files of all commits on '{theirs}'. Run `git log -m --stat {remote_tip} --not {tip}{target}` to download them, then try again."
                );
            }
            if !is_ours? {
                commits.push(info.id);
            }
        }
        Ok((!commits.is_empty()).then(|| Self {
            branch: branch.to_owned(),
            upstream: upstream.to_owned(),
            commits,
        }))
    }
}

/// The newest commits that were pushed from here to `upstream`, or that its branch `had`. A branch
/// that is deleted and restored no longer knows them.
fn last_pushed(
    repo: &gix::Repository,
    upstream: &gix::refs::FullNameRef,
    had: &[gix::ObjectId],
) -> Result<Vec<gix::ObjectId>> {
    let mut pushed = Vec::new();
    for name in [PUSHED.try_into()?, upstream] {
        let Some(reference) = repo.try_find_reference(name)? else {
            continue;
        };
        let mut log = reference.log_iter();
        for line in log.rev()?.into_iter().flatten().flatten() {
            let is_push = if name == upstream {
                line.message == "update by push" || had.contains(&line.new_oid)
            } else {
                line.message == upstream.as_bstr()
            };
            if is_push && repo.try_find_header(line.new_oid)?.is_some() {
                pushed.push(line.new_oid);
                break;
            }
        }
    }
    Ok(pushed)
}

/// Its log has the commits pushed from here, with the remote-tracking branch as message. Git only
/// logs a push if the clone fetches that branch, and forgets it once the branch is pruned.
const PUSHED: &str = "refs/gitbutler/pushed";

fn record_push(
    repo: &gix::Repository,
    upstream: &gix::refs::FullNameRef,
    pushed: gix::ObjectId,
) -> Result<()> {
    let mut repo = repo.clone();
    repo.refs.write_reflog = gix::refs::store::WriteReflog::Always;
    let any = gix::refs::transaction::PreviousValue::Any;
    repo.reference(PUSHED, pushed, any, upstream.as_bstr().to_owned())?;
    Ok(())
}

/// Whether this is a partial clone without all files that `commit` changed.
fn lacks_files_of(repo: &gix::Repository, commit: &gix::revision::walk::Info<'_>) -> bool {
    commit.parent_ids().any(|parent| {
        ensure_files_available(repo, parent.detach(), commit.id).is_err()
            || ensure_files_available(repo, commit.id, parent.detach()).is_err()
    })
}

/// Whether picking `commit` onto `tip` changes nothing, or `tip` is that pick with its conflict.
fn has_changes_of(
    repo: &gix::Repository,
    tip: gix::ObjectId,
    commit: gix::ObjectId,
) -> Result<bool> {
    let tip = but_core::Commit::from_id(tip.attach(repo))?;
    if tip.is_conflicted() {
        let picked = tip.tree_id_or_kind(TreeKind::Theirs)?;
        return Ok(picked == repo.find_commit(commit)?.tree_id()?);
    }
    let pick = cherry_pick(
        repo,
        commit,
        &[tip.id.detach()],
        PickMode::Force,
        TreeMergeMode::WithRenames,
        SignCommit::No,
    )?;
    Ok(match pick {
        CherryPickOutcome::Commit {
            id,
            conflicted: false,
            ..
        } => repo.find_commit(id)?.tree_id()? == tip.tree,
        _ => false,
    })
}

/// Whether `upstream` has all of `branch`, and more that the branch never pointed to and wasn't
/// pushed from here, so there is nothing to push.
pub fn is_only_behind(
    repo: &gix::Repository,
    branch: &gix::refs::FullNameRef,
    upstream: &gix::refs::FullNameRef,
) -> Result<bool> {
    let remote_tip = remote_before_sha(repo, upstream)?;
    let had = tips_so_far(repo, branch)?;
    let tip = *had.first().context("the branch has a tip")?;
    if remote_tip.is_null() || !repo.is_ancestor(tip, remote_tip)? {
        return Ok(false);
    }
    let last_pushed = last_pushed(repo, upstream, &had)?;
    let mut more = repo.rev_walk([remote_tip]).with_hidden([tip]).all()?;
    Ok(more.all(|info| {
        info.is_ok_and(|info| !had.contains(&info.id) && !last_pushed.contains(&info.id))
    }))
}

/// Push a given branch and its ancestors.
///
/// The target branch is in no lane, but can be pushed while it is an [`UnpublishedTarget`]. That
/// push is never forced, as it must not replace a branch that the remote got in the meantime.
///
/// Others push to the target's upstream too, so a push there never replaces [`RemoteCommits`],
/// whatever `force` is. With `force_push_protection`, Git's own check applies instead, unless
/// `force` is [`Force::KeepTheirs`]. `skip_force_push_protection` turns off both.
///
/// Refuses before pushing anything when that would publish GitButler's workspace commit.
#[allow(clippy::too_many_arguments)]
pub fn workspace_branch_and_ancestors_push(
    repo: &gix::Repository,
    ws: &but_graph::Workspace,
    ref_info: &RefInfo,
    db: &mut DbHandle,
    gerrit_mode: bool,
    force: Force,
    skip_force_push_protection: bool,
    force_push_protection: bool,
    branch: &gix::refs::FullNameRef,
    run_hooks: bool,
    run_husky_hooks: bool,
    push_opts: Vec<but_gerrit::PushFlag>,
) -> Result<PushResult> {
    let graph = &ws.graph;
    let unpublished_target = UnpublishedTarget::find(repo, &graph.project_meta)?;
    // A lane with commits of the target pushes it like any other branch.
    let target_to_push = unpublished_target.as_ref().filter(|target| {
        target.branch.as_ref() == branch
            && branch_and_ancestor_segments(ref_info, branch)
                .first()
                .is_none_or(|(_, segment)| segment.commits.is_empty())
    });
    let target_commits = match target_to_push {
        Some(target) => target.commits(repo)?,
        None => Vec::new(),
    };
    if pushes_workspace_commit(repo, ref_info, branch, &target_commits) {
        anyhow::bail!(
            "{} is built on GitButler's workspace commit, which merges every applied branch, so \
             pushing it would publish all of them. Rebase its own commits onto the target branch \
             first.",
            branch.shorten()
        );
    }

    let remote_names = repo.remote_names();
    let target_upstream = graph.project_meta.remote_target_ref(repo)?;
    let target_branch_name = if gerrit_mode {
        let upstream = target_upstream
            .as_ref()
            .context("Gerrit push requires a target upstream")?;
        Some(target_branch_name_from_ref_name(
            upstream.as_ref(),
            &remote_names,
        )?)
    } else {
        None
    };
    let push_remote = ws
        .push_remote_name(repo)?
        .context("failed to get target push remote name")?;
    let mut result = PushResult {
        remote: push_remote.clone(),
        branch_to_remote: vec![],
        branch_sha_updates: vec![],
    };

    let mut to_push = Vec::new();
    if let Some(target) = target_to_push {
        to_push.push((None, branch, target.tip, target.upstream.clone()));
    } else {
        let branches = branches_to_push(repo, ref_info, branch, force)?;
        for (segment, ref_name) in branches.into_iter().rev() {
            let Some(local_sha) = graph.tip_skip_empty(segment.id) else {
                continue;
            };
            let remote_refname = match &segment.remote_tracking_ref_name {
                Some(r) => r.clone(),
                None => format_remote_refname(ref_name, &push_remote)?,
            };
            to_push.push((Some(segment), ref_name, local_sha.id, remote_refname));
        }
    }

    for (segment, ref_name, local_sha, remote_refname) in to_push {
        let (remote_name, remote_branch_name) =
            extract_remote_name_and_short_name(remote_refname.as_ref(), &remote_names)
                .with_context(|| {
                    format!("failed to determine remote name for `{remote_refname}`")
                })?;
        let mut before_sha = remote_before_sha(repo, remote_refname.as_ref())?;
        let remote = repo.find_remote(remote_name.as_str())?;
        let remote_url = remote
            .url(gix::remote::Direction::Push)
            .or_else(|| remote.url(gix::remote::Direction::Fetch))
            .with_context(|| format!("Remote named {remote_name} didn't have a URL"))?;

        if run_hooks {
            match hooks::pre_push(
                repo,
                &remote_name,
                &remote_url.to_bstring().to_str_lossy(),
                local_sha,
                &RemoteRefname::from_str(&remote_refname.as_bstr().to_str_lossy())?,
                run_husky_hooks,
            )? {
                hooks::HookResult::Success | hooks::HookResult::NotConfigured => Ok(()),
                hooks::HookResult::Failure(error_data) => {
                    Err(PrePushHookFailed::refusal(&error_data.error))
                }
            }?;
        }

        let gerrit_push_args = gerrit_push_args(
            gerrit_mode,
            local_sha,
            target_branch_name.as_ref().map(|name| name.as_bstr()),
            &push_opts,
        )?;
        let to_target = !gerrit_mode && target_upstream.as_ref() == Some(&remote_refname);
        let publishes_target = to_target && before_sha.is_null();
        // A push that keeps theirs has a check of its own.
        let git_protects = force_push_protection
            && !skip_force_push_protection
            && (gerrit_mode || force != Force::KeepTheirs);
        let keeps_theirs = match force {
            Force::No => false,
            Force::Yes => to_target && !git_protects,
            Force::KeepTheirs => true,
        };
        let protect =
            keeps_theirs && !gerrit_mode && !publishes_target && !skip_force_push_protection;
        let mut fetched = false;
        let push_output = loop {
            let theirs = if protect {
                RemoteCommits::find(
                    repo,
                    &graph.project_meta,
                    force_push_protection,
                    ref_name,
                    remote_refname.as_ref(),
                    before_sha,
                )?
            } else {
                None
            };
            if fetched && let Some(theirs) = theirs {
                let code = if to_target {
                    but_error::Code::GitNonFastForward
                } else {
                    but_error::Code::GitForcePushProtection
                };
                return Err(anyhow::Error::msg(theirs).context(code));
            }
            // Git refuses this by itself if the remote has more, so it needs no look at the remote.
            let only_adds =
                protect && (before_sha.is_null() || repo.is_ancestor(before_sha, local_sha)?);
            let pushed = push_with_askpass(
                repo,
                local_sha,
                remote_refname.as_ref(),
                force != Force::No && !publishes_target && !only_adds && theirs.is_none(),
                git_protects,
                // Git refuses if the remote branch is at another commit, or exists and this is null.
                protect.then_some(before_sha),
                gerrit_push_args.refspec.clone(),
                // Historically we have tried to pass a stackId to the frontend when
                // doing askpass... but as far as I can tell, it's never used in a
                // meaningful way and doesn't seem to actually be required.
                Some(None),
                gerrit_push_args.push_opts.clone(),
            );
            match pushed {
                Err(err)
                    if protect
                        && force == Force::KeepTheirs
                        && !fetched
                        && is_refused_by_git(&err) =>
                {
                    // The remote branch isn't where the last fetch saw it, or the clone doesn't
                    // fetch it, so look and decide again. GitHub can have merged a newer target.
                    fetched = true;
                    let target_remote = target_upstream.as_ref().and_then(|target| {
                        extract_remote_name_and_short_name(target.as_ref(), &remote_names)
                    });
                    let target_remote = target_remote.map(|(remote, _)| remote);
                    for remote in [Some(remote_name.clone()), target_remote]
                        .into_iter()
                        .flatten()
                        .dedup()
                    {
                        let action = Some("push".to_owned());
                        if let Err(err) = fetch_with_askpass(repo.git_dir(), &remote, action) {
                            tracing::warn!(?err, "couldn't fetch {remote}");
                        }
                    }
                    before_sha =
                        fetch_push_destination_with_askpass(repo, remote_refname.as_ref())?
                            .unwrap_or(repo.object_hash().null());
                }
                Err(err) if fetched && !to_target && is_refused_by_git(&err) => {
                    return Err(err.context(but_error::Code::GitForcePushProtection));
                }
                pushed => break pushed?,
            }
        };

        if let Some(segment) = segment {
            maybe_record_gerrit_push_metadata(repo, db, gerrit_mode, segment, &push_output)?;
        }
        if !gerrit_mode {
            track_pushed_branch(repo, ref_name, remote_refname.as_ref());
            if let Err(err) = record_push(repo, remote_refname.as_ref(), local_sha) {
                tracing::warn!(?err, "couldn't record the push to {remote_refname}");
            }
        }
        let branch_name = ref_name.shorten().to_str_lossy().to_string();
        result.branch_to_remote.push((
            branch_name.clone(),
            remote_refname,
            remote_branch_name.to_str_lossy().to_string(),
        ));
        result.branch_sha_updates.push((
            branch_name,
            before_sha.to_string(),
            local_sha.to_string(),
        ));
    }

    Ok(result)
}

/// Whether Git refused the push behind `err` to not lose commits on the remote.
fn is_refused_by_git(err: &anyhow::Error) -> bool {
    use but_error::Code::{GitForcePushProtection, GitNonFastForward};
    matches!(
        err.downcast_ref(),
        Some(GitNonFastForward | GitForcePushProtection)
    )
}

/// Make `remote_refname`, just pushed, the upstream of `ref_name` where its config names none,
/// as `git push -u` does, so Git outside GitButler knows where the branch goes. The push
/// succeeded, so failing to record that only logs.
fn track_pushed_branch(
    repo: &gix::Repository,
    ref_name: &gix::refs::FullNameRef,
    remote_refname: &gix::refs::FullNameRef,
) {
    if repo
        .branch_remote_tracking_ref_name(ref_name, gix::remote::Direction::Fetch)
        .is_some()
    {
        return;
    }
    let tracked = crate::branch::setup_local_tracking_configuration(repo, ref_name, remote_refname)
        .and_then(|(config, _)| but_core::git_config::commit_config(config));
    if let Err(err) = tracked {
        tracing::warn!(
            ?err,
            "couldn't make {remote_refname} the upstream of {ref_name}"
        );
    }
}

/// Return the segment of the selected local branch and every segment beneath it in top-to-base
/// order, crossing into the lane a worktree rests on.
///
/// This is the logical scope of a push operation: every commit the push transfers sits in one of
/// these segments, whether or not a branch names it. [`branches_to_push()`] picks the ones pushed
/// as refs.
pub fn branch_and_ancestor_segments<'a>(
    ref_info: &'a RefInfo,
    branch: &gix::refs::FullNameRef,
) -> IndexMap<but_graph::SegmentIndex, &'a Segment> {
    ref_info
        .lane_chain(branch)
        .into_iter()
        .flat_map(|(lane, index)| lane.segments_from(index))
        .map(|segment| (segment.id, segment))
        .collect()
}

/// The segments of [`branch_and_ancestor_segments()`] that pushing `branch` pushes, in top-to-base
/// order, each with the local branch naming it: those not already current on the
/// remote, nor integrated, unless they have no remote branch. [`Force::KeepTheirs`] leaves out more.
///
/// [`workspace_branch_and_ancestors_push()`] pushes exactly these, besides an
/// [`UnpublishedTarget`], so a preview of the push must list them too.
pub fn branches_to_push<'a>(
    repo: &gix::Repository,
    ref_info: &'a RefInfo,
    branch: &gix::refs::FullNameRef,
    force: Force,
) -> Result<Vec<(&'a Segment, &'a gix::refs::FullNameRef)>> {
    let mut branches = Vec::new();
    for segment in branch_and_ancestor_segments(ref_info, branch).into_values() {
        let Some(ref_name) = segment
            .ref_name()
            .filter(|name| name.category() == Some(Category::LocalBranch))
        else {
            continue;
        };
        let has_something_to_push = match (segment.push_status, &segment.remote_tracking_ref_name) {
            (PushStatus::NothingToPush, _) => false,
            // Pushing the target first, as to an empty remote, lands the branches it holds
            // before they're pushed themselves.
            (PushStatus::Integrated, upstream) => upstream.is_none(),
            (PushStatus::UnpushedCommitsRequiringForce, Some(upstream))
                if force == Force::KeepTheirs && ref_name != branch =>
            {
                !is_only_behind(repo, ref_name, upstream.as_ref())?
            }
            _ => true,
        };
        if has_something_to_push {
            branches.push((segment, ref_name));
        }
    }
    Ok(branches)
}

/// Whether pushing `branch` sends GitButler's workspace commit, which merges every applied
/// branch. A branch made with `git checkout -b` on the workspace holds it, and a worktree made
/// from the main checkout's `HEAD`, or one stacked on such a worktree, rests on it. A workspace
/// commit the remote already has publishes nothing new.
fn pushes_workspace_commit(
    repo: &gix::Repository,
    ref_info: &RefInfo,
    branch: &gix::refs::FullNameRef,
    target_commits: &[gix::ObjectId],
) -> bool {
    let managed = |id: gix::ObjectId| {
        WorkspaceCommit::from_id(id.attach(repo)).is_ok_and(|commit| commit.is_managed())
    };
    let chain = ref_info.lane_chain(branch);
    let mut unpushed = chain
        .iter()
        .flat_map(|(lane, index)| lane.segments_from(*index))
        .flat_map(|segment| &segment.commits)
        .filter(|c| !matches!(c.relation, LocalCommitRelation::LocalAndRemote(remote) if remote == c.id));
    unpushed.any(|c| managed(c.id))
        || target_commits.iter().copied().any(managed)
        || chain
            .iter()
            .any(|(lane, _)| lane.rests_on.is_some_and(managed))
}

struct GerritPushArgs {
    refspec: Option<String>,
    push_opts: Vec<String>,
}

fn gerrit_push_args(
    gerrit_mode: bool,
    head: gix::ObjectId,
    target_branch_name: Option<&BStr>,
    push_flags: &[but_gerrit::PushFlag],
) -> Result<GerritPushArgs> {
    Ok(if gerrit_mode {
        let target_branch_name =
            target_branch_name.context("Gerrit push requires a target upstream")?;
        GerritPushArgs {
            refspec: Some(format!("{head}:refs/for/{target_branch_name}")),
            push_opts: push_flags.iter().map(|flag| flag.to_string()).collect(),
        }
    } else {
        GerritPushArgs {
            refspec: None,
            push_opts: vec![],
        }
    })
}

/// Derive the target branch name while tolerating stale target remotes.
fn target_branch_name_from_ref_name(
    target_ref_name: &gix::refs::FullNameRef,
    remote_names: &gix::remote::Names,
) -> Result<BString> {
    let (category, shorthand_name) = target_ref_name
        .category_and_short_name()
        .context("Target branch could not be categorized")?;
    if matches!(category, Category::RemoteBranch) {
        if let Some((_remote, short_name)) =
            extract_remote_name_and_short_name(target_ref_name, remote_names)
        {
            return Ok(short_name);
        }
        let remote_ref: RemoteRefname = target_ref_name.to_string().parse()?;
        return Ok(remote_ref.branch().into());
    }
    Ok(shorthand_name.to_owned())
}

fn maybe_record_gerrit_push_metadata(
    repo: &gix::Repository,
    db: &mut DbHandle,
    gerrit_mode: bool,
    segment: &Segment,
    push_output: &str,
) -> Result<()> {
    if !gerrit_mode {
        return Ok(());
    }

    let push_output = but_gerrit::parse::push_output(push_output)?;
    but_gerrit::record_push_metadata(
        repo,
        db,
        segment.commits.iter().map(|c| c.id).collect::<Vec<_>>(),
        push_output,
    )
}

fn format_remote_refname(
    reference: &gix::refs::FullNameRef,
    remote_name: &str,
) -> Result<gix::refs::FullName> {
    let mut out: BString = b"refs/remotes/".into();
    out.push_str(format!("{remote_name}/"));
    out.push_str(reference.shorten());

    Ok(out.try_into()?)
}

/// The commit of `remote_refname` as of the last fetch or push, or null if it doesn't exist.
fn remote_before_sha(
    repo: &gix::Repository,
    remote_refname: &gix::refs::FullNameRef,
) -> Result<gix::ObjectId> {
    Ok(repo
        .try_find_reference(remote_refname)?
        .map(|mut reference| reference.peel_to_commit())
        .transpose()?
        .map(|commit| commit.id)
        .unwrap_or(repo.object_hash().null()))
}

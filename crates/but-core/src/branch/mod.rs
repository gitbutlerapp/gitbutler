use std::{
    borrow::Cow,
    collections::{BTreeMap, HashMap},
    path::PathBuf,
};

use anyhow::{Result, bail};
use gix::remote::Direction;

use crate::ref_metadata::ProjectMeta;

type WorktreePathByRef = BTreeMap<gix::refs::FullName, Vec<PathBuf>>;

mod normalize;
pub use normalize::normalize_short_name;

mod generate;
pub use generate::{
    canned_refname, find_unique_refname, find_unique_refname_excluding, refuse_colliding_refname,
    unique_canned_refname, unique_revert_refname,
};

/// Resolve the remote-tracking ref that corresponds to a local branch ref.
///
/// `repo` provides branch configuration and ref lookup access used to resolve
/// the configured tracking branch or a unique fallback under `refs/remotes/*`.
///
/// Git records the target's upstream for a branch started from it, like with
/// `git switch -c feature origin/main`. A remote branch of the branch's own name goes before that.
pub fn resolve_tracking_branch_ref_name<'a>(
    ref_name: &'a gix::refs::FullNameRef,
    repo: &'a gix::Repository,
    project_meta: &ProjectMeta,
) -> Result<Cow<'a, gix::refs::FullNameRef>> {
    let mut started_from = None;
    if let Some(upstream_ref_name) = repo
        .branch_remote_tracking_ref_name(ref_name, Direction::Fetch)
        .transpose()?
        && repo
            .try_find_reference(upstream_ref_name.as_ref())?
            .is_some()
    {
        let is_target = (project_meta.target_ref.as_ref())
            .is_some_and(|target| target.as_local_full_name_ref() == ref_name);
        if is_target || project_meta.remote_target_ref(repo)?.as_ref() != Some(&upstream_ref_name) {
            return Ok(Cow::Owned(upstream_ref_name));
        }
        started_from = Some(upstream_ref_name);
    }

    let branch_name = ref_name.shorten();
    let mut remote_matches = repo
        .remote_names()
        .iter()
        .filter_map(|remote_name| {
            let full_name = format!("refs/remotes/{remote_name}/{branch_name}");
            repo.try_find_reference(&full_name)
                .transpose()
                .map(|reference| {
                    reference.map(|_| {
                        full_name
                            .try_into()
                            .expect("constructed remote-tracking refname must be valid")
                    })
                })
        })
        .collect::<Result<Vec<gix::refs::FullName>, _>>()?;

    if remote_matches.len() == 1 {
        return Ok(Cow::Owned(
            remote_matches
                .pop()
                .expect("exactly one remote match exists"),
        ));
    }

    match started_from {
        Some(upstream_ref_name) => Ok(Cow::Owned(upstream_ref_name)),
        None => bail!("Branch '{ref_name}' has no tracking branch"),
    }
}

/// When `reference` first got to each commit it is or was at, in seconds since the epoch, as far
/// back as its reflog goes.
pub fn tips_since(
    repo: &gix::Repository,
    reference: &gix::refs::FullNameRef,
) -> Result<HashMap<gix::ObjectId, i64>> {
    let mut reference = repo.find_reference(reference)?;
    let mut tips = HashMap::new();
    for line in (reference.log_iter().all()?.into_iter().flatten()).flatten() {
        if tips.is_empty() {
            tips.insert(line.previous_oid(), i64::MIN);
        }
        (tips.entry(line.new_oid())).or_insert(line.signature.seconds());
    }
    (tips.entry(reference.peel_to_id()?.detach())).or_insert(i64::MIN);
    Ok(tips)
}

/// Whether `branch` on `commit` never had commits of its own, as it was only ever put on a commit
/// that `target_upstream` was already at, going by `target_tips`, its [`tips_since()`].
///
/// A branch that landed by a fast-forward is on such a commit too, but had it first.
/// One with another upstream configured doesn't count, as its commits may be a teammate's.
pub fn only_follows_target(
    repo: &gix::Repository,
    branch: &gix::refs::FullNameRef,
    commit: gix::ObjectId,
    target_upstream: &gix::refs::FullNameRef,
    target_tips: &HashMap<gix::ObjectId, i64>,
) -> Result<bool> {
    if !target_tips.contains_key(&commit) {
        return Ok(false);
    }
    let Some(reference) = repo.try_find_reference(branch)? else {
        return Ok(false);
    };
    let remote_branch = repo
        .branch_remote_tracking_ref_name(branch, gix::remote::Direction::Fetch)
        .transpose()?;
    if remote_branch.is_some_and(|name| name.as_ref() != target_upstream) {
        return Ok(false);
    }
    let mut put_on_commit = false;
    for line in (reference.log_iter().all().into_iter().flatten().flatten()).flatten() {
        // A rename.
        if line.previous_oid == line.new_oid {
            continue;
        }
        let Some(target_since) = target_tips.get(&line.new_oid()) else {
            return Ok(false);
        };
        // By Git, or by us as it started there. A rebase names the commit it goes onto, where only
        // a branch without commits ends up.
        let was_put_there = line.message.starts_with(b"branch: ")
            || line.message.starts_with(b"reset: ")
            || line.message.ends_with(b": Fast-forward")
            || line.message.ends_with(line.new_oid);
        // Our other updates have no message, except for these two of undo.
        let moved_by_us = line.message.is_empty()
            || line.message.starts_with(b"restore snapshot ")
            || line.message == "GitButler reference";
        if line.signature.seconds() < *target_since || !(was_put_there || moved_by_us) {
            return Ok(false);
        }
        // Our commits have no message either, so only the former can tell.
        put_on_commit |= was_put_there && line.new_oid() == commit;
    }
    Ok(put_on_commit)
}

/// Whether `branch`, where it is now, [only follows the target](only_follows_target()), so it has
/// nothing that could have landed. Best-effort: `false` if that can't be read.
pub fn follows_target(
    repo: &gix::Repository,
    project_meta: &ProjectMeta,
    branch: &gix::refs::FullNameRef,
) -> bool {
    let follows_target = || -> Result<bool> {
        let Some(target_upstream) = project_meta.remote_target_ref(repo)? else {
            return Ok(false);
        };
        let commit = repo.find_reference(branch)?.peel_to_id()?.detach();
        let target_tips = tips_since(repo, target_upstream.as_ref())?;
        only_follows_target(repo, branch, commit, target_upstream.as_ref(), &target_tips)
    };
    follows_target().unwrap_or(false)
}

/// Return `true` if `identity` is a GitButler-internal branch name that must not
/// be shown or treated as a user branch.
pub fn is_technical_branch_name(identity: &bstr::BStr) -> bool {
    const TECHNICAL_IDENTITIES: &[&[u8]] = &[
        b"HEAD",
        b"gitbutler/edit",
        b"gitbutler/oplog",
        b"gitbutler/target",
        b"gitbutler/workspace",
    ];
    debug_assert!(
        TECHNICAL_IDENTITIES.is_sorted(),
        "binary search requires sorted technical identities"
    );
    let identity: &[u8] = identity;
    TECHNICAL_IDENTITIES.binary_search(&identity).is_ok()
        || identity.starts_with(b"gitbutler/rename-backup/")
}

/// Fail if a local branch can't be read. To call before commits are replaced or dropped: the graph
/// leaves such a branch out, so if it's on one of them, it would stay behind.
pub fn ensure_all_readable(repo: &gix::Repository) -> anyhow::Result<()> {
    for branch in repo.references()?.local_branches()? {
        match branch {
            // `git pack-refs` moved it meanwhile.
            Err(err) if err.is_not_found() => {}
            Err(err) => but_error::bail_precondition!(
                "Can't change existing commits while a branch can't be read, as it may contain \
                 them: {:#}",
                anyhow::Error::from(err)
            ),
            Ok(_) => {}
        }
    }
    Ok(())
}

/// Whether the reference `name` has a file of its own, readable or not. A lookup by name can't tell,
/// as on Windows it takes a file it isn't allowed to read for none.
pub fn has_loose_file(repo: &gix::Repository, name: &gix::refs::FullNameRef) -> bool {
    let mut path = repo.common_dir().to_owned();
    if let Some(namespace) = &repo.refs.namespace {
        let Ok(namespace) = namespace.to_path() else {
            return false;
        };
        path.push(namespace);
    }
    gix::path::from_bstr(name.as_bstr()).is_ok_and(|name| path.join(name).is_file())
}

/// A way to safely delete branches, which is only the case it's checked out nowhere.
pub mod safe_delete;

/// State for reuse when [safely deleting references](SafeDelete::delete_reference).
#[derive(Debug)]
pub struct SafeDelete {
    /// A mapping of one or more worktree paths that are affected by changes to the keyed reference name.
    worktrees_by_ref: WorktreePathByRef,
}

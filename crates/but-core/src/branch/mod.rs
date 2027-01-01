use std::{borrow::Cow, collections::BTreeMap, path::PathBuf};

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

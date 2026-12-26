//! Putting the landed commit onto the target: a local ref move for a target without an upstream
//! or a self-remote, or a push for a real remote. Both report a moved-target race as a retryable
//! `Code::GitNonFastForward`.
//!
//! Lifted from the `but merge` CLI command. The push path still takes `but_ctx::Context` because the
//! only push helper available today is the legacy `gitbutler_git` one; this is the one piece of land
//! that keeps a `Context` dependency until a graph-shaped push primitive exists.

use but_ctx::Context;
use but_error::bail_precondition;
use gitbutler_git::GitContextExt as _;
use gix::refs::transaction::{PreviousValue, RefEdit};

/// Move the local target branch, `refs/heads/<target_branch_name>`, from `expected_target_oid` to
/// `new_target_oid`. This is how a land without a push updates the target.
///
/// - The branch only moves if it still points at `expected_target_oid`. If something else moved
///   it in the meantime, this fails with `Code::GitNonFastForward`.
/// - For a `gb-local` remote, pass its name as `push_remote_name`. Its tracking ref,
///   `refs/remotes/<remote>/<target_branch_name>`, then moves together with the branch, and both
///   must point at the same commit beforehand. Pass `None` when the target has no upstream.
/// - Fails if the target branch is checked out in any worktree, because moving it would leave
///   that worktree's files out of date.
pub(super) fn update_local_target_refs(
    repo: &gix::Repository,
    new_target_oid: gix::ObjectId,
    expected_target_oid: gix::ObjectId,
    push_remote_name: Option<&str>,
    target_branch_name: &str,
) -> anyhow::Result<()> {
    let head_ref = format!("refs/heads/{target_branch_name}");
    let tracking_ref =
        push_remote_name.map(|remote| format!("refs/remotes/{remote}/{target_branch_name}"));

    if let Some(reference) = repo.try_find_reference(&head_ref)?
        && let Some(dirs) =
            but_core::branch::SafeDelete::new(repo)?.worktree_dirs_with_ref(&reference)
    {
        bail_precondition!(
            "Cannot land onto `{target_branch_name}`: it is checked out in {}. Check out another \
             branch there first.",
            dirs[0].display()
        );
    }

    // The two refs must already point at the same commit. If local `<target>` has diverged from
    // `<remote>/<target>`, the shared compare-and-swap below can never succeed (the head edit keeps
    // failing), so surface that as a clear, non-retryable error rather than looping on it.
    if let (Some(push_remote_name), Some(tracking_ref)) = (push_remote_name, &tracking_ref)
        && let (Some(head), Some(tracking)) = (
            super::peel_ref(repo, &head_ref)?,
            super::peel_ref(repo, tracking_ref)?,
        )
        && head != tracking
    {
        bail_precondition!(
            "Local `{target_branch_name}` ({head}) is out of sync with \
             `{push_remote_name}/{target_branch_name}` ({tracking}). Run `but pull` to resync first."
        );
    }

    // Advance the refs to the landed commit in one transaction, failing if any moved meanwhile.
    let expected = PreviousValue::ExistingMustMatch(expected_target_oid.into());
    let ref_log_message = "GitButler land";
    let edits = std::iter::once(head_ref)
        .chain(tracking_ref)
        .map(|name| {
            Ok(RefEdit::update(
                name.try_into()?,
                new_target_oid,
                expected.clone(),
                ref_log_message,
            ))
        })
        .collect::<anyhow::Result<Vec<_>>>()?;

    match repo.edit_references(edits) {
        Ok(_) => Ok(()),
        // A concurrent move broke the compare-and-swap — the same retryable signal as a
        // non-fast-forward push, so the retry loop re-fetches and tries again.
        Err(err) if is_ref_out_of_date(&err) => {
            Err(anyhow::Error::new(err).context(but_error::Code::GitNonFastForward))
        }
        Err(err) => Err(err.into()),
    }
}

/// Whether a `repo.edit_references` failure was a compare-and-swap mismatch (the expected previous
/// value didn't match), i.e. a ref moved concurrently — as opposed to an I/O or lock failure.
fn is_ref_out_of_date(err: &gix::Error) -> bool {
    err.downcast_any_ref::<gix::refs::file::transaction::prepare::ReferenceOutOfDate>()
        .is_some()
}

/// Real-remote path: push the landed commit onto the target branch. Fast-forward by default
/// (no force); a non-fast-forward rejection surfaces as `Code::GitNonFastForward` for the retry.
pub(super) fn push_to_target(
    ctx: &Context,
    new_target_oid: gix::ObjectId,
    push_remote_name: &str,
    target_branch_name: &str,
) -> anyhow::Result<()> {
    let push_remote_tracking_ref = format!("refs/remotes/{push_remote_name}/{target_branch_name}");
    let refspec = format!("{new_target_oid}:refs/heads/{target_branch_name}");
    push_refspec(
        ctx,
        new_target_oid,
        push_remote_tracking_ref,
        refspec,
        false,
    )
}

/// Land's push convention for one explicit refspec: no push options, and forceless unless
/// `with_lease` asks for `--force-with-lease` against our remote-tracking ref (a compare-and-swap:
/// the push is rejected when the remote no longer matches what we last fetched).
/// `remote_tracking_ref` only names the remote to push to, and `head` is unused when an explicit
/// refspec is given. Enables the askpass broker (`Some(None)`: no stack context) so authenticated
/// remotes get credentials when called from desktop/SDK, where the broker is installed. The CLI
/// disables askpass (`but_askpass::disable()` in main.rs), so there it falls back to git's own
/// non-interactive credential helpers.
fn push_refspec(
    ctx: &Context,
    head: gix::ObjectId,
    remote_tracking_ref: String,
    refspec: String,
    with_lease: bool,
) -> anyhow::Result<()> {
    ctx.push(
        head,
        remote_tracking_ref,
        with_lease,
        with_lease,
        Some(refspec),
        Some(None),
        vec![],
    )?;
    Ok(())
}

/// Both the non-fast-forward push rejection and the self-remote compare-and-swap failure are tagged
/// with `Code::GitNonFastForward`; either means the target moved and we should re-fetch and retry.
pub(super) fn is_retryable_concurrency_error(err: &anyhow::Error) -> bool {
    matches!(
        err.downcast_ref::<but_error::Code>(),
        Some(but_error::Code::GitNonFastForward)
    )
}

/// Best-effort cleanup after a successful land: delete each landed branch's copy on the push
/// remote — the direct-push counterpart of the forge's "delete branch after merge". A stale pushed
/// copy is not just clutter: a branch later created with the same name is auto-associated with the
/// leftover remote-tracking ref and classified as merged upstream, refusing commits.
///
/// Only branches whose remote tip is contained in `target_tip` are deleted, so remote commits that
/// did not land are never discarded. Failures only warn — the land itself already succeeded.
/// Returns the short names of the branches whose remote copy was deleted.
pub(super) fn delete_landed_remote_branches(
    ctx: &Context,
    landed_branches: &[String],
    push_remote_name: &str,
    target_tip: gix::ObjectId,
    local_delivery: bool,
) -> Vec<String> {
    let mut deleted = Vec::new();
    for name in landed_branches {
        match delete_landed_remote_branch(ctx, name, push_remote_name, target_tip, local_delivery) {
            Ok(true) => deleted.push(name.clone()),
            Ok(false) => {}
            Err(err) => {
                tracing::warn!(?err, branch = %name, "failed to delete the landed branch's remote copy");
            }
        }
    }
    deleted
}

/// Delete one landed branch's remote copy, returning whether it existed, was contained in the
/// landed target, and was deleted. On the self-remote path the "remote branch" is the local branch
/// itself (the reconcile removes it), so only the remote-tracking ref is deleted.
fn delete_landed_remote_branch(
    ctx: &Context,
    branch_name: &str,
    push_remote_name: &str,
    target_tip: gix::ObjectId,
    local_delivery: bool,
) -> anyhow::Result<bool> {
    let (tracking_ref_name, remote_branch_name) = {
        let repo = ctx.repo.get()?;
        let local_ref: gix::refs::FullName = format!("refs/heads/{branch_name}").try_into()?;
        // Resolve the same association the merged-upstream classification uses — the configured
        // upstream when set, otherwise a unique name match — rather than assuming
        // `<push remote>/<short name>`. A branch with no remote copy resolves to an error.
        let Ok(tracking_ref) = but_core::branch::resolve_tracking_branch_ref_name(
            local_ref.as_ref(),
            &repo,
            &ctx.project_meta()?,
        ) else {
            return Ok(false);
        };
        let Some((remote_name, remote_branch_name)) = but_core::extract_remote_name_and_short_name(
            tracking_ref.as_ref(),
            &repo.remote_names(),
        ) else {
            return Ok(false);
        };
        // Only the push remote is in scope; never push deletions to another remote. And only a
        // same-named remote branch counts as the landed branch's copy: a differently named
        // configured upstream is a fork point, not a copy — `git checkout -b topic origin/main`
        // makes `topic` track `origin/main`, and deleting that would delete the target itself.
        if remote_name != push_remote_name || remote_branch_name != branch_name {
            return Ok(false);
        }
        let tracking_ref_name = tracking_ref.as_ref().as_bstr().to_string();
        let Some(remote_tip) = super::peel_ref(&repo, &tracking_ref_name)? else {
            return Ok(false);
        };
        if !repo.is_ancestor(remote_tip, target_tip)? {
            return Ok(false);
        }
        (tracking_ref_name, remote_branch_name)
    };
    if !local_delivery {
        // Leased: the delete is rejected if the remote branch moved since our fetch, so commits
        // pushed there mid-land are never discarded on the strength of a stale containment check.
        push_refspec(
            ctx,
            target_tip,
            tracking_ref_name.clone(),
            format!(":refs/heads/{remote_branch_name}"),
            true,
        )?;
    }
    // Best-effort: the remote copy is gone either way, so a failed tracking-ref delete must not
    // make the deletion go unreported.
    let repo = ctx.repo.get()?;
    if let Ok(Some(reference)) = repo.try_find_reference(&tracking_ref_name)
        && let Err(err) = reference.delete()
    {
        tracing::warn!(?err, branch = %branch_name, "failed to delete the local remote-tracking ref");
    }
    Ok(true)
}

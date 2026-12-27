use std::collections::HashSet;

use anyhow::Context as _;
use but_core::ref_metadata::ProjectMeta;
use itertools::Itertools as _;

/// Remove unapplied stacks only when all their heads are missing or integrated into the target.
pub fn garbage_collect(
    repo: &gix::Repository,
    project_meta: &ProjectMeta,
    db: &mut but_db::DbHandle,
) -> anyhow::Result<()> {
    let Some(target) = project_meta.target_commit_id else {
        return Ok(());
    };
    let mut tx = db.immediate_transaction()?;
    let Some(mut snapshot) = tx.virtual_branches().get_snapshot()? else {
        return Ok(());
    };
    let heads_by_stack = snapshot
        .heads
        .iter()
        .rev()
        .filter(|head| !head.archived)
        .into_group_map_by(|head| head.stack_id.as_str());
    let mut graph = repo.revision_graph()?;
    let mut to_remove = HashSet::new();
    'stacks: for stack in snapshot.stacks.iter().filter(|stack| !stack.in_workspace) {
        for head in heads_by_stack.get(stack.id.as_str()).into_iter().flatten() {
            let Ok(oid) = stack_head_oid(repo, head) else {
                // A lookup error isn't evidence that the branch is gone.
                continue 'stacks;
            };
            // New heads have no historical OID to fall back on if the ref disappeared.
            if oid.is_null() || repo.find_commit(oid).is_err() {
                continue;
            }
            let base = repo
                .merge_base_with_graph(oid, target, &mut graph)?
                .map(gix::Id::detach);
            if base != Some(oid) {
                continue 'stacks;
            }
        }
        to_remove.insert(stack.id.clone());
    }
    if to_remove.is_empty() {
        return Ok(());
    }
    snapshot
        .stacks
        .retain(|stack| !to_remove.contains(&stack.id));
    snapshot
        .heads
        .retain(|head| !to_remove.contains(&head.stack_id));
    tx.virtual_branches_mut()?.save_workspace(snapshot)?;
    tx.commit()?;
    Ok(())
}

fn stack_head_oid(
    repo: &gix::Repository,
    head: &but_db::VbStackHead,
) -> anyhow::Result<gix::ObjectId> {
    let full_name = head
        .ref_name()
        .context("Stack head name could not be turned into a full branch reference name")?;
    let Some(reference) = repo.try_find_reference(full_name.as_ref())? else {
        return Ok(gix::ObjectId::from_hex(head.head_sha.as_bytes())?);
    };
    reference
        .try_id()
        .map(|id| id.detach())
        .context("Stack head reference did not point to an object id")
}

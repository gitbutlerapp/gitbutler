//! Concrete metadata views over the project's virtual-branch and branch-order tables.

use std::{
    cell::Cell,
    collections::{HashMap, HashSet},
};

use anyhow::bail;
use bstr::ByteSlice as _;
use but_core::{
    is_workspace_ref_name,
    ref_metadata::{
        Branch, Review, StackId, Workspace, WorkspaceCommitRelation, WorkspaceStack,
        WorkspaceStackBranch,
    },
};
use gix::refs::{FullName, FullNameRef};
use rusqlite::{OptionalExtension, params};

use crate::{
    DbHandle, Transaction, VbStack, VbStackHead, VirtualBranchesSnapshot,
    table::{
        branch_order::{BranchOrderHandle, BranchOrderHandleMut},
        virtual_branches::{VirtualBranchesHandle, insert_heads},
    },
};

/// Read-only workspace and branch metadata on a database connection or transaction.
pub struct Meta<'conn> {
    conn: &'conn rusqlite::Connection,
}

/// Atomic metadata mutations on a database connection or transaction.
pub struct MetaMut<'conn> {
    sp: rusqlite::Savepoint<'conn>,
    refresh_on_commit: bool,
    metadata_changed: Option<&'conn Cell<bool>>,
}

/// Branch data together with the identity needed to write it back.
#[derive(Debug)]
pub struct BranchMetadata {
    /// The full Git reference name, including its namespace.
    pub ref_name: FullName,
    /// The branch data exposed to the graph and API.
    pub branch: Branch,
    /// The stack this occurrence belongs to, or `None` for a new branch.
    /// More than one stack can contain the same reference.
    pub stack_id: Option<StackId>,
}

impl DbHandle {
    /// Access workspace and branch metadata from this database.
    pub fn meta(&self) -> Meta<'_> {
        Meta { conn: &self.conn }
    }
    /// Access atomic workspace and branch metadata mutations.
    pub fn meta_mut(&mut self) -> rusqlite::Result<MetaMut<'_>> {
        let refresh_on_commit = self.conn.is_autocommit();
        Ok(MetaMut {
            sp: self.conn.savepoint()?,
            refresh_on_commit,
            metadata_changed: None,
        })
    }
}
impl Transaction<'_> {
    /// Access metadata within this transaction.
    pub fn meta(&self) -> Meta<'_> {
        Meta { conn: self.inner() }
    }
    /// Access metadata mutations within this transaction.
    pub fn meta_mut(&mut self) -> rusqlite::Result<MetaMut<'_>> {
        Ok(MetaMut {
            sp: self
                .inner
                .as_mut()
                .expect("transaction is active")
                .savepoint()?,
            refresh_on_commit: false,
            metadata_changed: Some(&self.metadata_changed),
        })
    }
}

impl Meta<'_> {
    /// Read the project workspace, returning an empty one if none has been saved yet.
    pub fn workspace(&self) -> anyhow::Result<Workspace> {
        Ok(self.workspace_opt()?.unwrap_or_default())
    }

    /// An explicitly saved empty workspace is distinct from one that was never saved.
    /// Older databases without a saved flag imply a workspace through their stacks.
    pub fn workspace_opt(&self) -> anyhow::Result<Option<Workspace>> {
        let vb = VirtualBranchesHandle { conn: self.conn };
        let tx = vb.read_transaction()?;
        let Some(state) = vb.state()? else {
            return Ok(None);
        };
        // Heads are stored base first, but the workspace lists each stack from its tip.
        let mut stmt = self.conn.prepare(
            "SELECT s.id, s.in_workspace, h.name, h.archived
             FROM vb_stacks s JOIN vb_stack_heads h ON h.stack_id = s.id
             ORDER BY s.sort_order, s.id, h.position DESC",
        )?;
        let mut rows = stmt.query([])?;
        let mut workspace = Workspace::default();
        while let Some(row) = rows.next()? {
            let Ok(ref_name) = FullName::try_from(qualified_name(row.get_ref(2)?.as_str()?)) else {
                continue;
            };
            let id = row.get_ref(0)?.as_str()?.parse()?;
            let branch = WorkspaceStackBranch {
                ref_name,
                archived: row.get(3)?,
            };
            if let Some(stack) = workspace.stacks.last_mut().filter(|stack| stack.id == id) {
                stack.branches.push(branch);
            } else {
                workspace.stacks.push(WorkspaceStack {
                    id,
                    branches: vec![branch],
                    workspacecommit_relation: if row.get(1)? {
                        WorkspaceCommitRelation::Merged
                    } else {
                        WorkspaceCommitRelation::Outside
                    },
                });
            }
        }
        if let Some(tx) = tx {
            tx.commit()?;
        }
        Ok((state.workspace_saved || !workspace.stacks.is_empty()).then_some(workspace))
    }

    /// Read branch metadata, returning a new, unassigned branch if it is absent.
    pub fn branch(&self, ref_name: &FullNameRef) -> anyhow::Result<BranchMetadata> {
        Ok(self
            .branch_opt(ref_name)?
            .unwrap_or_else(|| BranchMetadata {
                ref_name: ref_name.to_owned(),
                branch: Branch::default(),
                stack_id: None,
            }))
    }

    /// Read the first persisted occurrence of this branch in stack order.
    pub fn branch_opt(&self, ref_name: &FullNameRef) -> anyhow::Result<Option<BranchMetadata>> {
        let name = stored_name(ref_name).ok();
        let found = self
            .conn
            .query_row(
                "SELECT heads.pr_number, heads.review_id, stacks.id
             FROM vb_stack_heads AS heads JOIN vb_stacks AS stacks ON heads.stack_id = stacks.id
             WHERE heads.name = ?1
             ORDER BY stacks.sort_order, stacks.id, heads.position LIMIT 1",
                [name],
                |row| {
                    Ok((
                        row.get::<_, Option<i64>>(0)?,
                        row.get::<_, Option<String>>(1)?,
                        row.get::<_, String>(2)?,
                    ))
                },
            )
            .optional()?;
        let Some((pr_number, review_id, stack_id)) = found else {
            return Ok(None);
        };
        Ok(Some(BranchMetadata {
            ref_name: ref_name.to_owned(),
            branch: Branch {
                review: Review {
                    pull_request: pr_number.map(usize::try_from).transpose()?,
                    review_id,
                },
            },
            stack_id: Some(stack_id.parse()?),
        }))
    }

    /// Return the persisted stack order, which may still contain deleted Git refs.
    pub fn branch_stack_order(
        &self,
        ref_name: &FullNameRef,
    ) -> anyhow::Result<Option<Vec<FullName>>> {
        BranchOrderHandle { conn: self.conn }
            .order_for_reference(ref_name.as_bstr().to_str()?)?
            .map(|names| {
                names
                    .into_iter()
                    .map(|name| FullName::try_from(name).map_err(Into::into))
                    .collect()
            })
            .transpose()
    }
}

impl MetaMut<'_> {
    /// Read metadata on the same connection.
    pub fn to_ref(&self) -> Meta<'_> {
        Meta { conn: &self.sp }
    }

    fn branch_order_mut(&mut self) -> rusqlite::Result<BranchOrderHandleMut<'_>> {
        Ok(BranchOrderHandleMut {
            sp: self.sp.savepoint()?,
        })
    }

    fn commit(self) -> anyhow::Result<()> {
        crate::transaction::commit_workspace_metadata(
            self.sp,
            self.refresh_on_commit,
            self.metadata_changed,
        )?;
        Ok(())
    }

    /// Supersede stale TOML imports just like `VirtualBranchesHandleMut::save_workspace`,
    /// without replacing unrelated state such as the last pushed base.
    fn mark_live(&self) -> rusqlite::Result<()> {
        self.sp.execute(
            "INSERT INTO vb_state (id, initialized, toml_last_seen_mtime_ns) VALUES (1, 1, ?1)
             ON CONFLICT(id) DO UPDATE SET initialized = 1, toml_last_seen_mtime_ns = ?1,
             toml_last_seen_sha256 = NULL",
            [i64::MAX],
        )?;
        Ok(())
    }

    /// Reorder existing workspace stacks without changing membership or ad-hoc branch chains.
    /// `ids` must be a permutation of all stored stack IDs, including unapplied stacks.
    pub fn set_workspace_stack_order(
        self,
        ids: impl IntoIterator<Item = StackId>,
    ) -> anyhow::Result<()> {
        self.mark_live()?;
        let mut seen = HashSet::new();
        {
            let mut update = self
                .sp
                .prepare("UPDATE vb_stacks SET sort_order = ?1 WHERE id = ?2")?;
            for (order, id) in ids.into_iter().enumerate() {
                if !seen.insert(id) {
                    bail!("Duplicate stack {id} in workspace order");
                }
                if update.execute(rusqlite::params![i64::try_from(order)?, id.to_string()])? != 1 {
                    bail!("Stack {id} no longer exists");
                }
            }
        }
        let count: i64 = self
            .sp
            .query_row("SELECT COUNT(*) FROM vb_stacks", [], |row| row.get(0))?;
        if i64::try_from(seen.len())? != count {
            bail!("Workspace order must include all {count} stacks");
        }
        self.commit()
    }

    /// Replace workspace membership and order, preserving branch review and legacy data.
    pub fn set_workspace(mut self, workspace: &Workspace) -> anyhow::Result<()> {
        self.mark_live()?;
        self.sp
            .execute("UPDATE vb_state SET workspace_saved = 1", [])?;
        let previous = VirtualBranchesHandle { conn: &self.sp }.heads()?;
        let heads = workspace_heads(workspace, &previous)?;
        {
            let mut upsert = self.sp.prepare(
                "INSERT INTO vb_stacks (id, sort_order, in_workspace) VALUES (?1, ?2, ?3)
                 ON CONFLICT(id) DO UPDATE SET sort_order = excluded.sort_order,
                 in_workspace = excluded.in_workspace",
            )?;
            for (order, stack) in workspace.stacks.iter().enumerate() {
                upsert.execute(params![
                    stack.id.to_string(),
                    i64::try_from(order)?,
                    stack.is_in_workspace()
                ])?;
            }
        }
        self.sp.execute("DELETE FROM vb_stack_heads", [])?;
        insert_heads(&self.sp, &heads)?;
        self.remove_empty_stacks()?;
        for stack in heads.chunk_by(|a, b| a.stack_id == b.stack_id) {
            let branches = stack
                .iter()
                .rev()
                .map(|head| qualified_name(&head.name))
                .collect::<Vec<_>>();
            self.branch_order_mut()?.set_order(&branches)?;
        }
        self.commit()
    }

    fn remove_empty_stacks(&self) -> rusqlite::Result<()> {
        self.sp.execute(
            "DELETE FROM vb_stacks WHERE NOT EXISTS (SELECT 1 FROM vb_stack_heads WHERE stack_id = vb_stacks.id)",
            [],
        )?;
        Ok(())
    }

    /// Store branch review metadata, creating an unapplied stack for a new branch.
    /// On success, record the owning stack in `value` so later writes target the same occurrence.
    pub fn set_branch(self, value: &mut BranchMetadata) -> anyhow::Result<()> {
        self.mark_live()?;
        let name = stored_name(value.ref_name.as_ref())?;
        let review = &value.branch.review;
        let pr_number = review.pull_request.map(i64::try_from).transpose()?;
        let stack_id = match value.stack_id {
            Some(id) => Some(id),
            None => self
                .to_ref()
                .branch_opt(value.ref_name.as_ref())?
                .and_then(|branch| branch.stack_id),
        };
        let id = if let Some(id) = stack_id {
            let updated = self.sp.execute(
                "UPDATE vb_stack_heads SET pr_number = ?3, review_id = ?4
                 WHERE stack_id = ?1 AND position = (
                     SELECT MIN(position) FROM vb_stack_heads WHERE stack_id = ?1 AND name = ?2
                 )",
                params![id.to_string(), name, pr_number, review.review_id],
            )?;
            if updated == 0 {
                bail!(
                    "Branch metadata for '{}' no longer belongs to stack {id}",
                    value.ref_name
                );
            }
            id
        } else {
            let id = StackId::generate();
            self.sp.execute(
                "INSERT INTO vb_stacks (id, sort_order, in_workspace)
                 SELECT ?1, COALESCE(MAX(sort_order) + 1, 0), 0 FROM vb_stacks",
                [id.to_string()],
            )?;
            let mut head = new_head(&id.to_string(), name);
            head.pr_number = pr_number;
            head.review_id.clone_from(&review.review_id);
            insert_heads(&self.sp, &[head])?;
            id
        };
        self.commit()?;
        value.stack_id = Some(id);
        Ok(())
    }

    /// Persist an ad-hoc stack's branch order from tip to base.
    pub fn set_branch_stack_order(mut self, branches: &[FullName]) -> anyhow::Result<()> {
        let names = branches
            .iter()
            .map(|name| name.as_bstr().to_str().map(str::to_owned))
            .collect::<Result<Vec<_>, _>>()?;
        if self.branch_order_mut()?.set_order(&names)? {
            self.commit()?;
        }
        Ok(())
    }

    /// Prune ad-hoc stack entries whose Git refs no longer exist.
    pub fn remove_missing_branch_stack_order_references(
        mut self,
        existing: &[FullName],
    ) -> anyhow::Result<()> {
        let names = existing
            .iter()
            .map(|name| name.as_bstr().to_str().map(str::to_owned))
            .collect::<Result<Vec<_>, _>>()?;
        if self.branch_order_mut()?.remove_missing_references(&names)? {
            self.commit()?;
        }
        Ok(())
    }

    /// Remove metadata associated with a reference, including its branch-order entry.
    pub fn remove(mut self, name: &FullNameRef) -> anyhow::Result<bool> {
        let removed = if is_workspace_ref_name(name) {
            let saved = self.sp.execute(
                "UPDATE vb_state SET workspace_saved = 0 WHERE workspace_saved = 1",
                [],
            )?;
            self.sp.execute("DELETE FROM vb_stacks", [])? + saved
        } else {
            let count = self.sp.execute(
                "DELETE FROM vb_stack_heads WHERE name = ?1",
                [stored_name(name)?],
            )?;
            self.remove_empty_stacks()?;
            count
        };
        let order_changed = self
            .branch_order_mut()?
            .remove_reference(name.as_bstr().to_str()?)?;
        let removed = removed != 0 || order_changed;
        if removed {
            self.mark_live()?;
            self.commit()?;
        }
        Ok(removed)
    }

    /// Rename branch metadata and stack order atomically, rejecting an occupied destination.
    pub fn rename(mut self, old: &FullNameRef, new: &FullNameRef) -> anyhow::Result<()> {
        if old == new {
            return Ok(());
        }
        self.mark_live()?;
        let meta = self.to_ref();
        if meta.branch_opt(new)?.is_some() || meta.branch_stack_order(new)?.is_some() {
            bail!(
                "Cannot rename to '{}': a branch with that name already exists",
                new.shorten()
            );
        }
        self.sp.execute(
            "UPDATE vb_stack_heads SET name = ?2 WHERE name = ?1",
            [stored_name(old)?, stored_name(new)?],
        )?;
        self.branch_order_mut()?
            .rename_reference(old.as_bstr().to_str()?, new.as_bstr().to_str()?)?;
        self.commit()
    }
}

impl VirtualBranchesSnapshot {
    /// Reconcile the oplog's workspace snapshot without writing live metadata.
    pub fn with_workspace(mut self, workspace: &Workspace) -> anyhow::Result<Self> {
        self.heads = workspace_heads(workspace, &self.heads)?;
        let mut stacks = self
            .stacks
            .drain(..)
            .map(|stack| (stack.id.clone(), stack))
            .collect::<HashMap<_, _>>();

        for (order, stack) in workspace.stacks.iter().enumerate() {
            let mut row = stacks
                .remove(&stack.id.to_string())
                .unwrap_or_else(|| new_stack(stack.id));
            row.sort_order = order.try_into()?;
            row.in_workspace = stack.is_in_workspace();
            self.stacks.push(row);
        }
        Ok(self)
    }
}

/// Live writes and oplog previews preserve the same per-occurrence review and historical OID.
fn workspace_heads(
    workspace: &Workspace,
    previous: &[VbStackHead],
) -> anyhow::Result<Vec<VbStackHead>> {
    let mut by_stack = HashMap::new();
    let mut by_name = HashMap::new();
    for head in previous {
        by_stack
            .entry((head.stack_id.as_str(), head.name.as_str()))
            .or_insert(head);
        by_name.entry(head.name.as_str()).or_insert(head);
    }
    let mut heads = Vec::new();
    let mut stack_ids = HashSet::new();
    for stack in &workspace.stacks {
        if !stack_ids.insert(stack.id) {
            bail!("Duplicate workspace stack {}", stack.id);
        }
        if stack.branches.is_empty() {
            bail!("BUG: incoming stack is empty; remove the entire stack instead");
        }
        let id = stack.id.to_string();
        let mut seen = HashSet::new();
        for branch in stack.branches.iter().rev() {
            // Shared segments across stacks are valid, repeats inside one stack are stale data.
            if !seen.insert(&branch.ref_name) {
                continue;
            }
            let name = stored_name(branch.ref_name.as_ref())?;
            // Prefer this stack's own review, falling back to a moved branch's previous owner.
            let mut head = by_stack
                .get(&(id.as_str(), name.as_str()))
                .or_else(|| by_name.get(name.as_str()))
                .copied()
                .cloned()
                .unwrap_or_else(|| new_head(&id, name));
            head.stack_id.clone_from(&id);
            head.position = (seen.len() - 1).try_into()?;
            head.archived = branch.archived;
            heads.push(head);
        }
    }
    Ok(heads)
}

// Legacy names are short local branch names, even when they start with `refs/`.
// A colon is forbidden in Git refs, so it unambiguously marks a non-local ref.
fn stored_name(name: &FullNameRef) -> anyhow::Result<String> {
    if name.category() == Some(gix::refs::Category::LocalBranch) {
        Ok(name.shorten().to_str()?.to_owned())
    } else {
        Ok(format!(":{}", name.as_bstr().to_str()?))
    }
}

fn qualified_name(name: &str) -> String {
    match name.strip_prefix(':') {
        Some(name) => name.to_owned(),
        None => format!("refs/heads/{name}"),
    }
}

impl VbStackHead {
    /// Full Git reference represented by this stored head, if valid.
    pub fn ref_name(&self) -> Option<FullName> {
        FullName::try_from(qualified_name(&self.name)).ok()
    }
}

fn new_head(stack_id: &str, name: String) -> VbStackHead {
    VbStackHead {
        stack_id: stack_id.to_owned(),
        position: 0,
        name,
        head_sha: gix::hash::Kind::Sha1.null().to_string(),
        pr_number: None,
        archived: false,
        review_id: None,
    }
}

fn new_stack(id: StackId) -> VbStack {
    VbStack {
        id: id.to_string(),
        source_refname: None,
        upstream_remote_name: None,
        upstream_branch_name: None,
        sort_order: 0,
        in_workspace: false,
        legacy_name: String::new(),
        legacy_notes: String::new(),
        legacy_ownership: String::new(),
        legacy_allow_rebasing: true,
        legacy_post_commits: false,
        legacy_tree_sha: gix::hash::Kind::Sha1.null().to_string(),
        legacy_head_sha: gix::hash::Kind::Sha1.null().to_string(),
        legacy_created_timestamp_ms: "0".into(),
        legacy_updated_timestamp_ms: "0".into(),
    }
}

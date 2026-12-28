use std::collections::BTreeSet;

use rusqlite::OptionalExtension;

use crate::{DbHandle, M, SchemaVersion, Transaction};

pub(crate) const M: &[M<'static>] = &[M::up(
    20260626120100,
    SchemaVersion::Zero,
    "CREATE TABLE IF NOT EXISTS `branch_order`(
    `branch_ref_name` TEXT NOT NULL PRIMARY KEY,
    `parent_ref_name` TEXT UNIQUE,
    CHECK (`parent_ref_name` IS NULL OR `branch_ref_name` != `parent_ref_name`)
);

CREATE INDEX IF NOT EXISTS `idx_branch_order_parent_ref_name` ON `branch_order`(`parent_ref_name`);",
)];

pub struct BranchOrderHandle<'conn> {
    pub(crate) conn: &'conn rusqlite::Connection,
}

pub struct BranchOrderHandleMut<'conn> {
    pub(crate) sp: rusqlite::Savepoint<'conn>,
}

/// Complete persisted branch-order state, suitable for snapshots and restoration.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct BranchOrderSnapshot {
    /// All branch-order rows, sorted by branch reference name.
    pub entries: Vec<BranchOrderEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct BranchOrderEntry {
    pub branch_ref_name: String,
    /// The branch immediately below this one, or `None` for the base.
    pub parent_ref_name: Option<String>,
}

impl BranchOrderSnapshot {
    /// Validate the constraints enforced by the branch-order table before restoration starts.
    pub fn validate(&self) -> Result<(), String> {
        let mut branches = BTreeSet::new();
        let mut parents = BTreeSet::new();
        for entry in &self.entries {
            if !branches.insert(&entry.branch_ref_name) {
                return Err(format!(
                    "duplicate branch reference '{}'",
                    entry.branch_ref_name
                ));
            }
            if let Some(parent) = &entry.parent_ref_name {
                if parent == &entry.branch_ref_name {
                    return Err(format!(
                        "branch '{}' cannot be its own parent",
                        entry.branch_ref_name
                    ));
                }
                if !parents.insert(parent) {
                    return Err(format!("duplicate parent reference '{parent}'"));
                }
            }
        }
        Ok(())
    }
}

impl DbHandle {
    pub fn branch_order(&self) -> BranchOrderHandle<'_> {
        BranchOrderHandle { conn: &self.conn }
    }

    pub fn branch_order_mut(&mut self) -> rusqlite::Result<BranchOrderHandleMut<'_>> {
        Ok(BranchOrderHandleMut {
            sp: self.conn.savepoint()?,
        })
    }
}

impl<'conn> Transaction<'conn> {
    pub fn branch_order(&self) -> BranchOrderHandle<'_> {
        BranchOrderHandle { conn: self.inner() }
    }

    pub fn branch_order_mut(&mut self) -> rusqlite::Result<BranchOrderHandleMut<'_>> {
        Ok(BranchOrderHandleMut {
            sp: self.inner_mut().savepoint()?,
        })
    }
}

impl BranchOrderHandle<'_> {
    /// Read the complete branch-order table in deterministic order.
    pub fn get_snapshot(&self) -> rusqlite::Result<BranchOrderSnapshot> {
        let entries = self
            .conn
            .prepare(
                "SELECT branch_ref_name, parent_ref_name
                 FROM branch_order
                 ORDER BY branch_ref_name",
            )?
            .query_map([], |row| {
                Ok(BranchOrderEntry {
                    branch_ref_name: row.get(0)?,
                    parent_ref_name: row.get(1)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(BranchOrderSnapshot { entries })
    }

    /// Return the ordered chain containing `ref_name`, from tip to base.
    pub fn order_for_reference(&self, ref_name: &str) -> rusqlite::Result<Option<Vec<String>>> {
        let has_row = match self.has_reference(ref_name) {
            Ok(has_row) => has_row,
            Err(err) if is_missing_branch_order_table(&err) => return Ok(None),
            Err(err) => return Err(err),
        };
        let has_child = self.child_of(ref_name)?.is_some();
        if !has_row && !has_child {
            return Ok(None);
        }

        let mut seen = BTreeSet::from([ref_name.to_owned()]);
        let mut above = Vec::new();
        let mut cursor = ref_name.to_owned();
        while let Some(child) = self.child_of(&cursor)? {
            if !seen.insert(child.clone()) {
                return Ok(None);
            }
            above.push(child.clone());
            cursor = child;
        }

        let mut below = vec![ref_name.to_owned()];
        let mut cursor = ref_name.to_owned();
        while let Some(parent) = self.parent_of(&cursor)? {
            if !seen.insert(parent.clone()) {
                return Ok(None);
            }
            below.push(parent.clone());
            cursor = parent;
        }

        above.reverse();
        above.extend(below);
        Ok(Some(above))
    }

    fn has_reference(&self, ref_name: &str) -> rusqlite::Result<bool> {
        self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM branch_order WHERE branch_ref_name = ?1)",
            [ref_name],
            |row| row.get(0),
        )
    }

    fn parent_of(&self, ref_name: &str) -> rusqlite::Result<Option<String>> {
        self.conn
            .query_row(
                "SELECT parent_ref_name FROM branch_order WHERE branch_ref_name = ?1",
                [ref_name],
                |row| row.get(0),
            )
            .optional()
            .map(Option::flatten)
    }

    fn child_of(&self, ref_name: &str) -> rusqlite::Result<Option<String>> {
        self.conn
            .query_row(
                "SELECT branch_ref_name FROM branch_order WHERE parent_ref_name = ?1",
                [ref_name],
                |row| row.get(0),
            )
            .optional()
    }

    fn all_references(&self) -> rusqlite::Result<Vec<String>> {
        self.conn
            .prepare("SELECT branch_ref_name FROM branch_order")?
            .query_map([], |row| row.get(0))?
            .collect()
    }
}

fn is_missing_branch_order_table(err: &rusqlite::Error) -> bool {
    matches!(
        err,
        rusqlite::Error::SqliteFailure(_, Some(message))
            if message.contains("no such table: branch_order")
    )
}

impl BranchOrderHandleMut<'_> {
    pub fn to_ref(&self) -> BranchOrderHandle<'_> {
        BranchOrderHandle { conn: &self.sp }
    }

    /// Replace the complete branch-order table with `snapshot` atomically.
    pub fn replace_snapshot(self, snapshot: &BranchOrderSnapshot) -> rusqlite::Result<()> {
        let sp = self.sp;
        sp.execute("DELETE FROM branch_order", [])?;
        let mut insert = sp.prepare(
            "INSERT INTO branch_order (branch_ref_name, parent_ref_name) VALUES (?1, ?2)",
        )?;
        for entry in &snapshot.entries {
            insert.execute(rusqlite::params![
                entry.branch_ref_name,
                entry.parent_ref_name
            ])?;
        }
        drop(insert);
        sp.commit()
    }

    /// Replace the persisted chain with `branches` in tip-to-base order, returning whether it changed.
    ///
    /// With concurrent writers, use [`DbHandle::immediate_transaction`] so another commit
    /// can't invalidate the snapshot between reading the chain and writing its replacement.
    pub fn set_order(self, branches: &[String]) -> rusqlite::Result<bool> {
        let sp = self.sp;
        if branches.is_empty() {
            sp.commit()?;
            return Ok(false);
        }

        let mut seen = BTreeSet::new();
        for branch in branches {
            if !seen.insert(branch.as_str()) {
                return Err(rusqlite::Error::InvalidQuery);
            }
        }

        let order = BranchOrderHandle { conn: &sp };
        let mut refs_to_replace = BTreeSet::new();
        for branch in branches {
            refs_to_replace.insert(branch.as_str().to_owned());
            if let Some(order) = order.order_for_reference(branch)? {
                if order == branches {
                    sp.commit()?;
                    return Ok(false);
                }
                refs_to_replace.extend(order);
            }
        }

        for branch in refs_to_replace {
            sp.execute(
                "DELETE FROM branch_order WHERE branch_ref_name = ?1",
                [branch],
            )?;
        }

        let mut insert = sp.prepare(
            "INSERT INTO branch_order (branch_ref_name, parent_ref_name) VALUES (?1, ?2)",
        )?;
        for (idx, branch) in branches.iter().enumerate() {
            let parent = branches.get(idx + 1);
            insert.execute(rusqlite::params![branch, parent])?;
        }
        drop(insert);

        sp.commit()?;
        Ok(true)
    }

    /// Remove `ref_name`, splicing its chain if needed. Return whether the order changed.
    pub fn remove_reference(self, ref_name: &str) -> rusqlite::Result<bool> {
        let changed = remove_reference(&self.sp, ref_name)?;
        self.sp.commit()?;
        Ok(changed)
    }

    pub fn rename_reference(self, old_ref_name: &str, new_ref_name: &str) -> rusqlite::Result<()> {
        let sp = self.sp;
        if old_ref_name == new_ref_name {
            sp.commit()?;
            return Ok(());
        }

        let order = BranchOrderHandle { conn: &sp };
        let has_old = order.has_reference(old_ref_name)? || order.child_of(old_ref_name)?.is_some();
        if !has_old {
            sp.commit()?;
            return Ok(());
        }
        if order.has_reference(new_ref_name)? || order.child_of(new_ref_name)?.is_some() {
            return Err(rusqlite::Error::InvalidQuery);
        }

        sp.execute(
            "UPDATE branch_order SET parent_ref_name = ?1 WHERE parent_ref_name = ?2",
            [new_ref_name, old_ref_name],
        )?;
        sp.execute(
            "UPDATE branch_order SET branch_ref_name = ?1 WHERE branch_ref_name = ?2",
            [new_ref_name, old_ref_name],
        )?;

        sp.commit()
    }

    /// Return whether pruning missing references changed any chain.
    ///
    /// With concurrent writers, use [`DbHandle::immediate_transaction`] to keep the
    /// snapshot valid between listing references and pruning them.
    pub fn remove_missing_references(
        self,
        existing_ref_names: &[String],
    ) -> rusqlite::Result<bool> {
        let order = self.to_ref();
        let existing = existing_ref_names
            .iter()
            .map(String::as_str)
            .collect::<BTreeSet<_>>();
        let mut changed = false;
        for ref_name in order.all_references()? {
            if !existing.contains(ref_name.as_str()) {
                changed |= remove_reference(order.conn, &ref_name)?;
            }
        }
        self.sp.commit()?;
        Ok(changed)
    }
}

fn remove_reference(conn: &rusqlite::Connection, ref_name: &str) -> rusqlite::Result<bool> {
    let deleted = conn
        .query_row(
            "DELETE FROM branch_order WHERE branch_ref_name = ?1 RETURNING parent_ref_name",
            [ref_name],
            |row| row.get::<_, Option<String>>(0),
        )
        .optional()?;
    let parent = deleted.as_ref().and_then(Option::as_deref);
    // A parent may be referenced by a child without having a row of its own.
    let child = conn
        .query_row(
            "UPDATE branch_order SET parent_ref_name = ?1 WHERE parent_ref_name = ?2
             RETURNING branch_ref_name",
            (parent, ref_name),
            |row| row.get::<_, String>(0),
        )
        .optional()?;
    let singleton = match (parent, child.as_deref()) {
        (Some(parent), None) => Some(parent),
        (None, Some(child)) => Some(child),
        _ => None,
    };
    if let Some(singleton) = singleton {
        conn.execute(
            "DELETE FROM branch_order WHERE branch_ref_name = ?1 AND parent_ref_name IS NULL
             AND NOT EXISTS (SELECT 1 FROM branch_order WHERE parent_ref_name = ?1)",
            [singleton],
        )?;
    }
    Ok(deleted.is_some() || child.is_some())
}

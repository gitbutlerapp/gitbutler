use std::path::Path;

use anyhow::Result;
use bstr::BString;
use but_core::sync::RepoShared;
use but_ctx::Context;
use serde::Serialize;

use crate::{
    CliResult,
    args::atoms::CliIdArg,
    command::worktree::resolve,
    theme::Theme,
    utils::{CliOutput, CliOutputHuman, WriteWithUtils},
};

pub fn set_archived(
    ctx: &Context,
    current_dir: &Path,
    worktree: &CliIdArg,
    archived: bool,
) -> CliResult<ArchiveOutcome> {
    let guard = ctx.shared_worktree_access();
    let perm = guard.read_permission();
    let op = ArchivalOperation::resolve(ctx, perm, current_dir, worktree, archived)?;
    Ok(run(ctx, perm, op)?)
}

pub(crate) struct ArchivalOperation {
    pub worktree: BString,
    /// The state of archival that the worktree should take on.
    pub archived: bool,
}

impl ArchivalOperation {
    pub(crate) fn resolve(
        ctx: &Context,
        perm: &RepoShared,
        current_dir: &Path,
        worktree: &CliIdArg,
        archived: bool,
    ) -> CliResult<Self> {
        Ok(Self {
            worktree: resolve(ctx, current_dir, worktree, perm)?,
            archived,
        })
    }
}

pub fn run(ctx: &Context, perm: &RepoShared, op: ArchivalOperation) -> Result<ArchiveOutcome> {
    but_api::worktrees::worktree_set_archived_with_perm(
        ctx,
        op.worktree.as_ref(),
        op.archived,
        perm,
    )?;
    but_project_handle::write_refresh_sentinel(&ctx.project_data_dir);
    Ok(ArchiveOutcome {
        name: op.worktree,
        archived: op.archived,
    })
}

#[must_use]
pub struct ArchiveOutcome {
    name: BString,
    archived: bool,
}

impl CliOutputHuman for ArchiveOutcome {
    fn on_human(
        self,
        out: &mut dyn WriteWithUtils,
        _agent: bool,
        _theme: &'static Theme,
    ) -> anyhow::Result<()> {
        let verb = if self.archived {
            "archived"
        } else {
            "unarchived"
        };
        writeln!(out, "Successfully {verb} {}", self.name)?;
        Ok(())
    }
}

/// The output of `but worktree archive --json` and `but worktree unarchive --json`.
#[derive(Serialize, schemars::JsonSchema)]
pub struct ArchiveJson {
    /// The stable name of the worktree.
    name: String,
    /// Whether the worktree is now archived.
    archived: bool,
}

impl CliOutput for ArchiveOutcome {
    type Json = ArchiveJson;

    fn on_json(self) -> ArchiveJson {
        ArchiveJson {
            name: self.name.to_string(),
            archived: self.archived,
        }
    }
}

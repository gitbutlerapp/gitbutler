use std::io::Write;

mod output_channel;
use but_api::json::{ChangeIdString, HexHash};
use but_ctx::Context;
use gix::refs::FullName;
pub(crate) use output_channel::PromptLine;
pub use output_channel::{
    CliOutput, CliOutputHuman, Confirm, ConfirmDefault, ConfirmOrEmpty, InputOutputChannel,
    IntermediateChannel, OutputChannel, WriteWithUtils,
};

mod object_id;
pub use object_id::{get_change_id_for_commit, shorten_hex_object_id, shorten_object_id};

mod pager;

mod debug_as_type;
pub(crate) use debug_as_type::DebugAsType;

pub mod metrics;
pub use metrics::OneshotMetricsContext;

use crate::{CliError, CliResult, id::CommitId, print_and_exit_non_zero};

pub use but_utils::detect_agent;
pub mod time;

pub(crate) mod binary_path;
pub(crate) mod change_source;
pub(crate) mod diff_specs;
pub(crate) mod merged_upstream;
pub(crate) mod rejection;
pub(crate) mod targeting;
pub(crate) mod worktrees;

pub mod diff_rendering;
pub mod string_interning;

mod status;
pub(crate) use status::{status_letter, status_letter_kind, status_letter_ui};

pub trait ResultErrorExt {
    fn show_root_cause_error_then_exit_without_destructors(self, out: OutputChannel) -> !;
}

pub mod envs;

impl ResultErrorExt for anyhow::Result<()> {
    fn show_root_cause_error_then_exit_without_destructors(self, out: OutputChannel) -> ! {
        let full_error_chain = out.full_error_chain();
        // Trigger the pager to be flushed before exiting early, or destructors aren't called.
        drop(out);
        let code = if let Err(e) = &self {
            if full_error_chain {
                writeln!(std::io::stderr(), "{e:#}").ok();
            } else if e.chain().nth(1).is_some() {
                writeln!(std::io::stderr(), "{} {}", e, e.root_cause()).ok();
            } else {
                writeln!(std::io::stderr(), "{e}").ok();
            }
            1
        } else {
            0
        };
        std::process::exit(code);
    }
}

impl ResultErrorExt for CliResult<()> {
    fn show_root_cause_error_then_exit_without_destructors(self, out: OutputChannel) -> ! {
        match self {
            Ok(_) => {
                // Trigger the pager to be flushed before exiting early, or destructors aren't called.
                drop(out);
                std::process::exit(0)
            }
            Err(err) => match err {
                CliError::BadInput(_)
                | CliError::ExternalCommandNotFound(_)
                | CliError::ExternalCommandFailed(_)
                | CliError::CommandRejection => {
                    // Trigger the pager to be flushed before exiting early, or destructors aren't called.
                    drop(out);
                    print_and_exit_non_zero(err)
                }
                CliError::Initialization(error, _) | CliError::Internal(error, _) => {
                    Err(error).show_root_cause_error_then_exit_without_destructors(out)
                }
            },
        }
    }
}

pub trait ResultMetricsExt<T, E> {
    /// The result must simply be propagated through this method, regardless of if emitting metrics
    /// is successful or not. We do not want a failure to emit metrics to impact the user
    /// experience.
    fn emit_metrics(self, ctx: Option<OneshotMetricsContext>) -> Result<T, E>;
}

fn json_pretty_to_stdout(value: &impl serde::Serialize) -> std::io::Result<()> {
    let stdout = std::io::stdout();
    let mut stdout = stdout.lock();
    json_pretty_to(value, &mut stdout).or_else(output_channel::ignore_broken_pipe)
}

fn json_pretty_to(
    value: &impl serde::Serialize,
    out: &mut dyn std::io::Write,
) -> std::io::Result<()> {
    let value = serde_json::to_string_pretty(value).map_err(std::io::Error::other)?;
    if value != "null" {
        out.write_all(value.as_bytes())?;
        out.write_all(b"\n").ok();
    }
    Ok(())
}

/// A commit, identified by its hash and change ID.
#[derive(serde::Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CommitIdJson {
    /// The full hash of the commit.
    pub commit_id: HexHash,
    /// The change ID of the commit.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub change_id: Option<ChangeIdString>,
}

impl From<CommitId> for CommitIdJson {
    fn from(value: CommitId) -> Self {
        Self {
            commit_id: HexHash(value.commit_id),
            change_id: value.change_id.map(Into::into),
        }
    }
}

pub fn in_single_branch_mode(ctx: &Context) -> anyhow::Result<bool> {
    let guard = ctx.shared_worktree_access();
    in_single_branch_mode_with_perm(ctx, guard.read_permission())
}

/// Whether the main worktree has a branch checked out on its own rather than GitButler's
/// workspace, using `ctx` with shared `perm`ission.
pub fn in_single_branch_mode_with_perm(
    ctx: &Context,
    perm: &but_core::sync::RepoShared,
) -> anyhow::Result<bool> {
    let (_repo, ws, _db) = ctx.workspace_and_db_with_perm(perm)?;

    Ok(match &ws.kind {
        but_graph::workspace::WorkspaceKind::AdHoc => true,
        but_graph::workspace::WorkspaceKind::Managed { .. }
        | but_graph::workspace::WorkspaceKind::ManagedMissingWorkspaceCommit { .. } => false,
    })
}

/// The name of the branch an operation makes: `name`, or a made-up one from `repo` it's filled in
/// with when none was given. It's picked before the operation's transaction, so its snapshot can
/// name it for undo to delete.
pub(crate) fn name_new_branch(
    name: &mut Option<FullName>,
    repo: &gix::Repository,
) -> anyhow::Result<FullName> {
    let named = match name.take() {
        Some(named) => named,
        None => but_core::branch::unique_canned_refname(repo)?,
    };
    *name = Some(named.clone());
    Ok(named)
}

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;

    use super::detect_agent::ENVIRONMENT_VARIABLES;

    #[test]
    fn test_command_isolation_removes_all_agent_environment_variables() {
        let mut cmd = std::process::Command::new("but");
        for var in ENVIRONMENT_VARIABLES {
            cmd.env(var, "ambient-value");
        }

        but_testsupport::isolate_env_std_cmd_with_additional_removals(
            &mut cmd,
            ENVIRONMENT_VARIABLES,
        );

        for var in ENVIRONMENT_VARIABLES {
            let update = cmd.get_envs().find(|(name, _)| *name == OsStr::new(var));
            assert!(
                matches!(update, Some((_, None))),
                "{var} should be explicitly removed",
            );
        }
    }
}

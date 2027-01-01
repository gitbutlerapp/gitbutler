//! The API layer is what can be used to create GitButler applications.
//!
//! ### Coordinating Filesystem Access
//!
//! For them to behave correctly in multi-threaded scenarios, be sure to use an *exclusive or shared* lock
//! on this level.
//! Lower-level crates like `but-workspace` won't use filesystem-based locking beyond what Git offers natively.
#![forbid(unsafe_code)]

#[cfg(feature = "legacy")]
pub mod legacy;

/// Functions for GitHub authentication.
pub mod github;

/// Functions for GitLab authentication.
pub mod gitlab;

/// Functions for Bitbucket authentication.
pub mod bitbucket;

/// Functions for Azure DevOps authentication.
pub mod azure;
/// Gated behind `legacy` because pushing and fetching rely on the legacy `gitbutler-git`, as for
/// `land`.
#[cfg(feature = "legacy")]
pub mod gitbutler_code;

pub mod branch;

pub mod workspace;

/// Listing target-branch history relative to the workspace.
pub mod target_commits;

/// Land a branch directly onto the target ref (the "avoid pull requests" workflow).
///
/// Gated behind `legacy` for now because the real-remote push relies on the legacy `gitbutler-git`
/// push helper; the boundary itself is modern (ref input, [`WorkspaceState`] output).
#[cfg(feature = "legacy")]
pub mod land;

/// Ephemeral comments anchored to lines in diffs, shared between the GUI and the CLI.
pub mod comments;

pub mod commit;

/// Functions that operate on linked git worktrees (experimental).
pub mod worktrees;

/// Resolve the conflicts of a conflicted commit with an LLM.
pub mod resolve;

/// Functions that show what changed in various Git entities, like trees, commits and the worktree.
pub mod diff;

/// Types meant to be serialised to JSON, without degenerating information despite the need to be UTF-8 encodable.
/// EXPERIMENTAL
pub mod json;

pub mod platform;

pub mod open;

pub mod panic_capture;

pub mod fd_limit;

pub mod ai;

pub use but_transaction::{WorkspaceState, workspace_state};

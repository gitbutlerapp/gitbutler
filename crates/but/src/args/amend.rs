//! Arguments for `amend`.

#![deny(missing_docs)]

use crate::args::atoms::{AllowMergedArg, CliIdArg, NoHooksArg};

/// Amend uncommitted changes into a commit or branch.
///
/// Sources must be uncommitted files or hunks. To move changes that are already committed, or to
/// combine commits, use `but squash`.
///
/// If the target is a branch, the changes are amended into that branch's newest commit (its tip).
/// Name the commit explicitly to amend into anything below the tip.
///
/// For more details about CLI IDs, see `but help cli-ids`.
#[derive(Debug, clap::Parser)]
#[cfg_attr(feature = "raw-clap-docs", clap(verbatim_doc_comment))]
pub struct Platform {
    /// The commit to amend into; a branch means its newest commit.
    ///
    /// If omitted, the changes go to the newest commit of the branch checked out where they are.
    /// With `gitbutler/workspace` checked out that takes exactly one applied branch, and
    /// `--target` is required otherwise.
    #[clap(short, long, value_name = "COMMIT_OR_BRANCH")]
    pub target: Option<CliIdArg>,

    /// One or more uncommitted files or hunks to amend.
    ///
    /// If omitted, all uncommitted changes of the checkout `but` runs in are amended: `@`, or a
    /// linked worktree's.
    pub sources: Vec<CliIdArg>,

    #[clap(flatten)]
    #[allow(missing_docs)]
    pub allow_merged: AllowMergedArg,

    #[clap(flatten)]
    #[allow(missing_docs)]
    pub no_hooks: NoHooksArg,

    #[clap(flatten)]
    #[allow(missing_docs)]
    pub json: crate::args::atoms::JsonArg,
}

/// Example invocations appended to a `but amend` parse error.
pub(crate) const ERROR_EXAMPLES: &str = "\
Examples:
  but amend -t <commit> <file-or-hunk>...   # amend selected uncommitted changes
  but amend -t <commit>                     # amend all uncommitted changes
  but amend -t <branch>                     # amend into the tip of a branch
";

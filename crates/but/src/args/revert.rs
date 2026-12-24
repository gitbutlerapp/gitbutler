//! Arguments for `revert`.

#![deny(missing_docs)]

use crate::args::atoms::{AllowMergedArg, CliIdArg};

/// Revert commits, each with a new commit that undoes its changes.
///
/// The original commits stay in the history. Reverting a merge commit undoes everything that the
/// merge brought in. A revert that doesn't apply cleanly becomes a conflicted commit, to resolve
/// with `but resolve`.
///
/// For a commit that hasn't landed, `but discard` removes it from its branch instead.
///
/// Run from a linked worktree, the reverts are placed at the tip of that worktree's branch.
/// Otherwise, if there are no branches applied, a new branch is created for the reverts. If there
/// is only one stack of branches applied, the reverts are placed at the tip of that stack.
/// Otherwise, the targeting flags `--above`, `--below`, and `--branch` control where the reverts
/// are placed.
/// `--above` and `--below` are mutually exclusive; combine either with `--branch` to name a new
/// branch when targeting a branch.
///
/// For more details about CLI IDs, see `but help cli-ids`.
#[derive(Debug, clap::Parser)]
#[cfg_attr(feature = "raw-clap-docs", clap(verbatim_doc_comment))]
pub struct Platform {
    /// Place the reverts on the branch `BRANCH`.
    ///
    /// With `--above` or `--below`, name the new branch created relative to the target branch.
    /// The name must not already exist; omit it for a generated name. Cannot be combined with
    /// commit or worktree targets.
    ///
    /// Otherwise, if `BRANCH` does not exist, it is created as an unstacked branch.
    /// If `BRANCH` is omitted, an unstacked branch named after the reverted commit is created.
    ///
    /// Attempting to revert onto a branch that exists but is not applied is an error.
    #[clap(short, long, value_name = "BRANCH")]
    pub branch: Option<Option<CliIdArg>>,

    /// Place the reverts above `BRANCH_OR_COMMIT`.
    ///
    /// If `BRANCH_OR_COMMIT` is a commit, the reverts are placed on the same branch as the
    /// targeted commit.
    ///
    /// If `BRANCH_OR_COMMIT` is a branch, the reverts are placed on a new branch above the
    /// targeted branch. Use `--branch <NAME>` to name it; otherwise a name is generated.
    #[clap(
        short = 'A',
        long,
        value_name = "BRANCH_OR_COMMIT",
        group = "targeting"
    )]
    pub above: Option<CliIdArg>,

    /// Place the reverts below `BRANCH_OR_COMMIT`.
    ///
    /// If `BRANCH_OR_COMMIT` is a commit, the reverts are placed on the same branch as the
    /// targeted commit.
    ///
    /// If `BRANCH_OR_COMMIT` is a branch, the reverts are placed on a new branch below the
    /// targeted branch. Branches are treated as buckets, meaning that "below a branch" is treated
    /// as below the oldest ancestor on that branch. Use `--branch <NAME>` to name the new branch;
    /// otherwise a name is generated.
    #[clap(
        short = 'B',
        long,
        value_name = "BRANCH_OR_COMMIT",
        group = "targeting"
    )]
    pub below: Option<CliIdArg>,

    /// Switch to the target branch instead of remaining in the GitButler workspace.
    #[clap(long, short, group = "targeting")]
    pub switch: bool,

    /// The commits to revert, as SHAs or as CLI IDs of commits on applied branches. They are
    /// reverted in the order given, so pass the newest first when they build on each other.
    #[clap(required = true)]
    pub sources: Vec<CliIdArg>,

    /// Changes nothing, as no editor opens. It's accepted from those used to `git revert`.
    #[clap(long, hide = true)]
    pub no_edit: bool,

    #[clap(flatten)]
    #[allow(missing_docs)]
    pub allow_merged: AllowMergedArg,

    #[clap(flatten)]
    #[allow(missing_docs)]
    pub json: crate::args::atoms::JsonArg,
}

/// Example invocations appended to a `but revert` parse error.
pub(crate) const ERROR_EXAMPLES: &str = "\
Examples:
  but revert <commit> -b <branch>   # revert on a branch (created if needed)
  but revert <commit> -b            # revert on a new branch with a generated name
  but revert <merge-commit> -b      # take back a whole merge, no mainline flag needed
";

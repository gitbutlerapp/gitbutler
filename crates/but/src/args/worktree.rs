use crate::args::atoms::{BranchArg, CliIdArg};

/// Manage worktrees.
///
/// Without a subcommand, lists the worktrees.
#[derive(Debug, clap::Parser)]
#[cfg_attr(feature = "raw-clap-docs", clap(verbatim_doc_comment))]
pub struct Platform {
    #[clap(subcommand)]
    pub cmd: Option<Subcommands>,

    #[clap(flatten)]
    #[allow(missing_docs)]
    pub json: crate::args::atoms::JsonArg,
}

#[derive(Debug, clap::Subcommand, strum::EnumDiscriminants)]
#[strum_discriminants(
    name(SubcommandDiscriminant),
    derive(strum::EnumString),
    strum(serialize_all = "kebab-case")
)]
pub enum Subcommands {
    /// List worktrees, most recently updated first.
    ///
    /// By default this lists every active worktree and the three most recently updated
    /// archived ones. A worktree is shown by its name, followed by the branch it has checked
    /// out when that differs from the name, and its path.
    #[cfg_attr(feature = "raw-clap-docs", clap(verbatim_doc_comment))]
    List {
        /// List all archived worktrees.
        #[clap(long)]
        archived: bool,
        /// List all active worktrees.
        #[clap(long)]
        active: bool,
    },
    /// Create a worktree on a new branch at the workspace base or above a commit, or on an
    /// existing branch that isn't in the workspace.
    ///
    /// By default, a new branch starts at the child-most commit any applied stack rests on, and is
    /// checked out under `~/.gitbutler-worktrees/<repo-dir-basename>/` in a directory
    /// named by a slug of the branch name (or `wt` if the slug is empty). If that
    /// directory is taken, retries up to five times with a random ASCII suffix.
    ///
    /// Worktree creation supports simple `.worktreeinclude` files with paths to files or
    /// directories. Untracked files are copied if any prefix of their path is in the
    /// `.worktreeinclude` file and they are also gitignored.
    #[cfg_attr(feature = "raw-clap-docs", clap(verbatim_doc_comment))]
    #[clap(alias = "add")]
    New {
        /// Start the new branch at BRANCH_OR_COMMIT instead of the workspace base.
        ///
        /// Accepts a branch by name or CLI ID, a commit by SHA or CLI ID, or any Git revision like
        /// `origin/main`. Conflicted commits and the GitButler workspace commit are refused.
        #[clap(short = 'A', long, value_name = "BRANCH_OR_COMMIT")]
        above: Option<CliIdArg>,
        /// The branch to check out, created if it doesn't exist, or a generated one.
        name: Option<BranchArg>,
        /// Alternative spelling of NAME, for the `-b <branch>` habit from `git worktree add`
        /// and `but commit`.
        #[clap(
            short = 'b',
            long = "branch",
            value_name = "NAME",
            conflicts_with = "name",
            hide = true
        )]
        branch: Option<BranchArg>,
    },
    /// Reuse an archived worktree on a new branch at the local target branch, or create one there.
    ///
    /// Picks the most recently updated archived worktree whose branch is already in the
    /// target, isn't in the workspace, and that has no uncommitted changes and no Git
    /// operation in progress. It is shown in the workspace again on a new branch with a
    /// generated name, so the files Git doesn't track, such as build output and installed
    /// dependencies, are kept. Its old branch stays as it was, with its upstream. Without
    /// such a worktree, creates a new one there, like `but worktree new`. The local target
    /// branch, such as `main`, is used even when its upstream has newer commits.
    #[cfg_attr(feature = "raw-clap-docs", clap(verbatim_doc_comment))]
    Recycle,
    /// Hide a worktree from the workspace until `but` runs inside it again.
    Archive {
        /// The worktree, by CLI ID (see `but wt list`), name, or path.
        worktree: CliIdArg,
    },
    /// Show an archived worktree in the workspace again.
    Unarchive {
        /// The worktree, by CLI ID (see `but wt list`), name, or path.
        worktree: CliIdArg,
    },
    /// Remove a worktree from disk, like `git worktree remove`.
    ///
    /// This works on archived and locked worktrees too, and keeps the branch the worktree had
    /// checked out.
    #[cfg_attr(feature = "raw-clap-docs", clap(verbatim_doc_comment))]
    #[clap(visible_alias = "rm")]
    Remove {
        /// Remove the worktree even if it has uncommitted changes.
        #[clap(short, long)]
        force: bool,
        /// The worktree, by CLI ID (see `but wt list`), name, or path.
        worktree: CliIdArg,
    },
}

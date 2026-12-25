//! Arguments for `log`.
#![deny(missing_docs)]

use std::num::NonZeroUsize;

use crate::args::atoms::CliIdArg;

/// Show the history of a branch, a range of commits, or a path.
///
/// The newest commits come first, though the date shown is when each was first written. Without any
/// arguments, the history starts from what is checked out: every applied branch, or a linked
/// worktree's branch when run from inside one. It goes on past the workspace into the commits that
/// landed before it. For only the commits that have not landed, use `but status`.
///
/// Commits in the workspace are shown with their CLI ID, all others with their SHA. `but show`,
/// `but pick` and `but revert` take either.
#[derive(Debug, clap::Parser)]
#[cfg_attr(feature = "raw-clap-docs", clap(verbatim_doc_comment))]
pub struct Platform {
    /// Where the history starts: a branch, applied or not, a remote branch like `origin/main`, or
    /// a commit by CLI ID or Git revision. `<a>..<b>` is only what `<b>` adds to `<a>`.
    ///
    /// Several targets show the history of all of them, without the commits in the `<a>` of any
    /// range. A file or directory that exists shows the commits that changed it, as if it was given
    /// after `--`.
    #[clap(allow_negative_numbers = true)]
    pub targets: Vec<CliIdArg>,
    /// Show only the commits that changed one of these files, directories or patterns like `*.rs`,
    /// relative to the current directory. Renames are not followed.
    #[clap(last = true)]
    pub paths: Vec<CliIdArg>,
    /// Show at most this many commits. `-<COUNT>` does the same, as in `but log -5`.
    ///
    /// Without it, a range shows all of its commits, and anything else the newest 20.
    #[clap(short = 'n', long, value_name = "COUNT", alias = "max-count")]
    pub limit: Option<NonZeroUsize>,
    /// Show each commit on one line: its ID, the branches that point at it, and its title.
    #[clap(long)]
    pub oneline: bool,
    /// Show whole commit messages, and the changed files with their line counts.
    ///
    /// Merge commits are shown without files. `but diff <commit>` shows what one brought in.
    #[clap(short = 'v', long, visible_alias = "stat")]
    pub verbose: bool,
    /// Show whole commit messages, and the changes as a patch, except for merge commits.
    #[clap(short = 'p', long)]
    pub patch: bool,

    #[clap(flatten)]
    #[allow(missing_docs)]
    pub json: crate::args::atoms::JsonArg,
}

/// Example invocations appended to a `but log` parse error.
pub(crate) const ERROR_EXAMPLES: &str = "\
Examples:
  but log <branch> -n 50                # any local or remote branch
  but log <branch> --oneline -- <path>  # only the commits that changed a path
  but log <a>..<b> -p                   # what branch <b> adds to <a>, with patches
  git log <flag>...                     # any other Git log flag
";

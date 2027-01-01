use crate::args::atoms::CliIdArg;

/// Show the diff of changes in the repo.
///
/// Without any arguments, it shows the diff of all uncommitted changes of the checkout `but` runs
/// in: the main worktree's, or a linked worktree's when run from inside one. Optionally, provide
/// CLI IDs or paths to show only those changes, one after the other.
///
/// A commit or branch can also be a Git revision, like a SHA, a tag or `origin/feature`, in or
/// outside of the workspace:
///
/// * `but diff <commit>` shows the changes that commit makes
/// * `but diff <commit>..HEAD` shows the changes since
/// * `but diff <branch>` shows the changes of all its commits
/// * `but diff <a> <b>` or `but diff <a>..<b>` shows how `<b>` differs from `<a>`
/// * `but diff <a>...<b>` shows what `<b>` changed since it split from `<a>`
#[derive(Debug, clap::Parser)]
#[cfg_attr(feature = "raw-clap-docs", clap(verbatim_doc_comment))]
pub struct Platform {
    /// What to diff, by CLI ID: a commit, branch, committed file or hunk, uncommitted file or
    /// hunk, path of an uncommitted file or directory, or a worktree's uncommitted area. A commit
    /// lists its files and hunks with their IDs. Or one Git revision or range, or two revisions.
    ///
    /// If omitted shows the diff of all uncommitted changes of the checkout `but` runs in, with file
    /// and hunk IDs.
    ///
    /// For more details about CLI IDs, see `but help cli-ids`.
    pub targets: Vec<CliIdArg>,
    /// After `--`, show only what a commit, branch or comparison changes in these files, directories
    /// or patterns like `*.rs`, relative to the current directory.
    #[clap(last = true)]
    pub paths: Vec<CliIdArg>,
    /// Show the changed files and their line counts instead of the patches.
    #[clap(long)]
    pub stat: bool,

    #[clap(flatten)]
    #[allow(missing_docs)]
    pub json: crate::args::atoms::JsonArg,
}

/// Example invocations appended to a `but diff` parse error.
pub(crate) const ERROR_EXAMPLES: &str = "\
Examples:
  but diff                       # all uncommitted changes, staged or not
  but diff --stat                # only the changed files, with line counts
  but diff <a>...<b> -- <path>   # what <b> changed since <a>, at one path
  git diff <flag>...             # any other Git diff flag
";

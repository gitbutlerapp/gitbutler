use std::path::PathBuf;

/// Clone a Git repository and set it up as a GitButler project.
///
/// The remote's default branch becomes the target branch, which your branches start from and merge
/// into. To work on another branch of the remote, run `but apply <branch>` in the clone.
///
/// A private repository needs a Git credential helper or an SSH key, as cloning doesn't ask for a
/// username or password.
///
/// For other options, such as `--depth`, use `git clone`. GitButler works in those clones too.
/// To make another branch the target, run `git clone -b <branch>`, then
/// `but config target origin/<branch>` in the clone.
#[derive(Debug, clap::Parser)]
#[cfg_attr(feature = "raw-clap-docs", clap(verbatim_doc_comment))]
#[deny(missing_docs)]
pub struct Platform {
    /// The URL or local path of the repository to clone.
    pub repository: String,

    /// The directory to clone into, which must be empty or not exist yet. Named after the
    /// repository if omitted.
    pub directory: Option<PathBuf>,

    #[clap(flatten)]
    #[allow(missing_docs)]
    pub json: crate::args::atoms::JsonArg,
}

pub(crate) const ERROR_EXAMPLES: &str = "\
Examples:
  but clone https://github.com/owner/repo              # clone into ./repo
  but clone https://github.com/owner/repo <directory>  # clone into another directory
  but -C <directory> apply <branch>                    # then work on a branch of the remote
  git clone --depth 1 <repository>                     # for Git's flags, `but` works there too
";

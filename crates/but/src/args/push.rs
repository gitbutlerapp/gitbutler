#[derive(Debug, clap::Parser)]
pub struct Command {
    /// Branch name or CLI ID to push; the branches below it in its stack are pushed with it.
    /// If omitted, a terminal prompts for a selection and a non-interactive run pushes every
    /// stack with unpushed commits. While the remote is empty, both include the target branch.
    #[clap(value_name = "BRANCH")]
    pub branch_id: Option<String>,
    /// Force push even if it's not fast-forward. Always on; the flag is kept for
    /// compatibility.
    // Not an alias for `--force-with-lease`, which in Git refuses to overwrite commits that
    // weren't fetched yet. A push here fetches them and only refuses if the branch doesn't have
    // them.
    #[clap(
        long,
        short = 'f',
        alias = "force",
        default_value_t = true,
        hide = true
    )]
    pub with_force: bool,
    /// Replace the remote branch even if it has commits that this one doesn't have
    #[clap(long, short = 's')]
    pub skip_force_push_protection: bool,
    /// Bypass pre-push hooks
    #[clap(long = "no-hooks", visible_alias = "no-verify")]
    pub no_hooks: bool,
    /// Mark change as work-in-progress (Gerrit). Mutually exclusive with --ready.
    #[clap(long, short = 'w', conflicts_with = "ready", hide = true)]
    pub wip: bool,
    /// Mark change as ready for review (Gerrit). This is the default state.
    #[clap(long, short = 'y', conflicts_with = "wip", hide = true)]
    pub ready: bool,
    /// Add hashtag(s) to change (Gerrit). Can be used multiple times.
    #[clap(long, short = 'a', alias = "tag", value_name = "TAG", hide = true)]
    pub hashtag: Vec<String>,
    /// Add custom topic to change (Gerrit). At most one topic can be set.
    #[clap(
        long,
        short = 't',
        value_name = "TOPIC",
        conflicts_with = "topic_from_branch",
        hide = true
    )]
    pub topic: Option<String>,
    /// Use branch name as topic (Gerrit)
    #[clap(
        long = "tb",
        alias = "topic-from-branch",
        conflicts_with = "topic",
        hide = true
    )]
    pub topic_from_branch: bool,
    /// Mark change as private (Gerrit)
    #[clap(long, short = 'p', hide = true)]
    pub private: bool,
    /// Show what would be pushed without pushing, and exit non-zero if the push would be refused
    #[clap(long, short = 'd')]
    pub dry_run: bool,

    #[clap(flatten)]
    pub allow_merged: crate::args::atoms::AllowMergedArg,

    #[clap(flatten)]
    #[allow(missing_docs)]
    pub json: crate::args::atoms::JsonArg,
}

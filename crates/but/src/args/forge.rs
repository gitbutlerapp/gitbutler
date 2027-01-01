pub mod pr {
    #[derive(Debug, clap::Parser)]
    pub struct Platform {
        #[clap(subcommand)]
        pub cmd: Option<Subcommands>,
        /// Create the review as a draft.
        #[clap(long, short = 'd', default_value_t = false)]
        pub draft: bool,
    }
    #[derive(Debug, clap::Subcommand, strum::EnumDiscriminants)]
    #[strum_discriminants(
        name(SubcommandDiscriminant),
        derive(strum::EnumString),
        strum(serialize_all = "kebab-case")
    )]
    pub enum Subcommands {
        /// Create a new review for a branch, force-pushing it first.
        ///
        /// If the branch is part of a stack, or of a linked worktree, GitButler pushes that
        /// branch and its ancestors, including the branches a worktree rests on, and creates
        /// missing reviews from the bottom upward. It also updates stack metadata
        /// using native GitHub stacks when enabled and supported, or review descriptions
        /// otherwise.
        New {
            /// The branch to create a review for. Without it, a terminal prompts for one (or
            /// confirms when only one branch lacks a review); a non-interactive run needs it.
            #[clap(value_name = "BRANCH")]
            branch: Option<String>,
            /// Review title and description: the first line is the title, the rest is the
            /// description. Can be supplied any amount of times, each value being appended to the
            /// preceding ones with a blank line in between. A non-interactive run needs `-m`, `-F`,
            /// or `-t`.
            #[clap(short = 'm', long = "message", conflicts_with = "default")]
            message: Option<Vec<String>>,
            /// Read review title and description from `FILE`, or from stdin when `FILE` is `-`.
            /// The first line is the title, the rest is the description. With `-m`, the content is
            /// appended to that message, so `-m` can be the title and `FILE` the description.
            #[clap(
                short = 'F',
                long = "file",
                value_name = "FILE",
                conflicts_with = "default"
            )]
            file: Option<crate::args::atoms::MessageFileArg>,
            /// Force push even if it's not fast-forward. Always on; the flag is kept for
            /// compatibility.
            #[clap(long, short = 'f', default_value_t = true, hide = true)]
            with_force: bool,
            /// Skip force push protection checks
            #[clap(long, short = 's')]
            skip_force_push_protection: bool,
            /// Bypass pre-push hooks.
            #[clap(long = "no-hooks", visible_alias = "no-verify")]
            no_hooks: bool,
            /// Use the default content for the review title and description, skipping any prompts.
            /// If the branch contains only a single commit, the commit message will be used.
            #[clap(long, short = 't', default_value_t = false)]
            default: bool,
            /// Create the review as a draft.
            #[clap(long, short = 'd', default_value_t = false)]
            draft: bool,
            #[clap(flatten)]
            json: crate::args::atoms::JsonArg,
        },
        /// Enable or disable the automatic merging of reviews.
        AutoMerge {
            /// One or more comma-separated branch names, branch IDs, stack IDs (every review on
            /// the stack), or review numbers (the PR or MR number without the symbol). Without
            /// it, a terminal prompts for reviews from the workspace's branches; a
            /// non-interactive run needs it.
            #[clap(value_name = "SELECTOR")]
            selector: Option<String>,
            /// Disable automatic merging instead of enabling it
            #[clap(long, short = 'd', default_value_t = false)]
            off: bool,
        },
        /// Mark existing reviews as draft.
        SetDraft {
            /// One or more comma-separated branch names, branch IDs, stack IDs (every review on
            /// the stack), or review numbers (the PR or MR number without the symbol). Without
            /// it, a terminal prompts for reviews from the workspace's branches; a
            /// non-interactive run needs it.
            #[clap(value_name = "SELECTOR")]
            selector: Option<String>,
        },
        /// Mark existing reviews as ready for review.
        SetReady {
            /// One or more comma-separated branch names, branch IDs, stack IDs (every review on
            /// the stack), or review numbers (the PR or MR number without the symbol). Without
            /// it, a terminal prompts for reviews from the workspace's branches; a
            /// non-interactive run needs it.
            #[clap(value_name = "SELECTOR")]
            selector: Option<String>,
        },
        /// Configure the template to use for review descriptions.
        Template {
            /// Path to the review template file within the repository. Without it, a terminal
            /// lists the templates found in the repository to pick from; a non-interactive run
            /// needs it.
            template_path: Option<String>,
        },
        /// Open reviews in the default web browser.
        Open {
            /// One or more comma-separated branch names, branch IDs, stack IDs (every review on
            /// the stack), or review numbers (the PR or MR number without the symbol). Without
            /// it, a terminal prompts for reviews from the workspace's branches; a non-interactive
            /// run needs it.
            #[clap(value_name = "SELECTOR")]
            selector: Option<String>,
        },
    }
}

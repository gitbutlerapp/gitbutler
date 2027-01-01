#[derive(Debug, clap::Parser)]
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
    /// List operation history.
    ///
    /// Displays a list of past operations performed in the repository,
    /// including their timestamps and descriptions.
    ///
    /// This allows you to restore to any previous point in the history of the
    /// project. All state is preserved in operations, including uncommitted changes.
    ///
    /// You can use `but oplog restore <oplog-sha>` to restore to a specific state.
    ///
    #[cfg_attr(feature = "raw-clap-docs", clap(verbatim_doc_comment))]
    List {
        /// Start from this oplog SHA instead of the head
        #[clap(long)]
        since: Option<String>,
        /// Show only on-demand snapshot entries
        #[clap(long, short = 's')]
        snapshot: bool,
    },

    /// Create an on-demand snapshot with optional message.
    ///
    /// This allows you to create a named snapshot of the current state, which
    /// can be helpful to always be able to return to a known good state.
    ///
    /// You can provide an optional message to describe the snapshot.
    ///
    Snapshot {
        /// Message to include with the snapshot
        #[clap(short = 'm', long = "message")]
        message: Option<String>,
    },

    /// Restore to a specific oplog snapshot.
    ///
    /// This command allows you to revert the repository to a previous state
    /// captured in an oplog snapshot.
    ///
    /// Uncommitted changes go back to how they were too, so newer ones are overwritten.
    /// `but undo` brings those back.
    ///
    /// You need to provide the SHA of the oplog entry you want to restore to,
    /// which you can find by running `but oplog` or `but oplog list`.
    ///
    #[cfg_attr(feature = "raw-clap-docs", clap(verbatim_doc_comment))]
    Restore {
        /// Oplog SHA to restore to
        oplog_sha: String,
    },
}

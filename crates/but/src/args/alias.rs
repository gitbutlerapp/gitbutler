//! Command-line argument definitions for the `but alias` command.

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
    /// List all configured aliases (default)
    List,

    /// Add a new alias
    ///
    /// Creates a new alias that expands to the given command.
    ///
    /// ## Examples
    ///
    /// ```text
    /// but alias add st status
    /// but alias add stv "status --verbose"
    /// but alias add branches "branch list --all"
    /// ```
    Add {
        /// The name of the alias to create
        name: String,

        /// The command and arguments that the alias should expand to
        ///
        /// If the value contains spaces or special characters, quote it:
        /// "status --verbose"
        value: String,

        /// Store the alias globally (in ~/.gitconfig) instead of locally
        #[clap(long, short = 'g')]
        global: bool,
    },

    /// Remove an existing alias
    ///
    /// ## Examples
    ///
    /// ```text
    /// but alias remove st
    /// but alias remove co --global
    /// ```
    #[clap(alias = "rm")]
    Remove {
        /// The name of the alias to remove
        name: String,

        /// Remove from global config (in ~/.gitconfig) instead of local
        #[clap(long, short = 'g')]
        global: bool,
    },
}

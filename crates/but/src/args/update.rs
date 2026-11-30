#[derive(Debug, clap::Parser)]
pub struct Platform {
    #[clap(subcommand)]
    pub cmd: Subcommands,
}

#[derive(Debug, clap::Subcommand, strum::EnumDiscriminants)]
#[strum_discriminants(
    name(SubcommandDiscriminant),
    derive(strum::EnumString),
    strum(serialize_all = "kebab-case")
)]
pub enum Subcommands {
    /// Check if a new version of the GitButler CLI is available
    Check {
        #[clap(flatten)]
        json: crate::args::atoms::JsonArg,
    },

    /// Suppress update notifications temporarily
    ///
    /// Hide update notifications for the specified number of days (1-30).
    /// Useful when you want to stay on a specific version temporarily.
    Suppress {
        /// Number of days to suppress (1-30, default: 1)
        #[clap(default_value = "1", value_parser = clap::value_parser!(u32).range(1..=30))]
        days: u32,
        #[clap(flatten)]
        json: crate::args::atoms::JsonArg,
    },

    /// Install or update the GitButler desktop application.
    ///
    /// By default, auto-detects your current channel (release/nightly) and installs the latest
    /// version for that channel.
    ///
    /// macOS: Installs the full GitButler desktop application. The CLI (but) is included with the
    /// app and will also be updated.
    ///
    /// Linux: Installs and updates only the CLI itself.
    ///
    /// Note: For other platforms and install forms, see <https://gitbutler.com/downloads>
    ///
    /// ## Examples
    ///
    /// ```text
    /// but update install           # Auto-detect channel and install latest
    /// but update install nightly   # Install latest nightly build
    /// but update install release   # Install latest stable release
    /// but update install 0.18.7    # Install specific version
    /// ```
    #[cfg(all(unix, not(feature = "packaged-but-distribution")))]
    Install {
        /// What to install: "nightly", "release", or a version like "0.18.7"
        target: Option<String>,
    },
}

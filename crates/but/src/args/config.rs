/// Arguments for the `but config` command and subcommands.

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
    /// View and configure user information (name, email, editor).
    ///
    /// Without arguments, displays current user.name, user.email, and core.editor.
    /// Use subcommands to set or unset configuration values.
    ///
    /// ## Examples
    ///
    /// View user configuration:
    ///
    /// ```text
    /// but config user
    /// ```
    ///
    /// Set user name (locally):
    ///
    /// ```text
    /// but config user set name "John Doe"
    /// ```
    ///
    /// Set user email globally:
    ///
    /// ```text
    /// but config user set --global email john@example.com
    /// ```
    ///
    /// Unset a local value:
    ///
    /// ```text
    /// but config user unset name
    /// ```
    User {
        #[clap(subcommand)]
        cmd: Option<UserSubcommand>,
    },

    /// View and manage forge configuration.
    ///
    /// Shows configured forge accounts (GitHub, GitLab, Bitbucket, Azure DevOps) and authentication status.
    /// Use subcommands to manage accounts or native GitHub stacked pull requests.
    ///
    /// ## Examples
    ///
    /// View configured forge accounts:
    ///
    /// ```text
    /// but config forge
    /// ```
    ///
    /// Authenticate with a forge:
    ///
    /// ```text
    /// but config forge auth
    /// ```
    ///
    /// List authenticated accounts:
    ///
    /// ```text
    /// but config forge list-users
    /// ```
    ///
    /// Forget an account:
    ///
    /// ```text
    /// but config forge forget username
    /// ```
    ///
    /// View or configure native GitHub stacked pull requests:
    ///
    /// ```text
    /// but config forge github-stacks
    /// but config forge github-stacks enable
    /// ```
    Forge {
        #[clap(subcommand)]
        cmd: Option<ForgeSubcommand>,
    },

    /// View or set the target branch.
    ///
    /// Without arguments, displays the current target branch.
    ///
    /// With a branch name, sets the target branch. Local branches take precedence;
    /// remote-tracking branches resolve to their local tracking branch, which is created,
    /// as `git switch main` creates main for origin/main, if no branch has its name. A
    /// local branch that tracks nothing is made to track the remote's branch of the same name.
    ///
    /// ## Examples
    ///
    /// View current target:
    ///
    /// ```text
    /// but config target
    /// ```
    ///
    /// Set target branch:
    ///
    /// ```text
    /// but config target main
    /// ```
    ///
    /// Set a target branch and push branches to a fork:
    ///
    /// ```text
    /// but config target main --push-remote origin
    /// ```
    ///
    /// Assumes main tracks upstream/main and origin points to your fork.
    Target {
        /// Local or remote-tracking branch (e.g., "main" or "origin/main").
        /// Use refs/heads/... or refs/remotes/... to disambiguate.
        branch: Option<String>,
        /// Remote to push branches to (e.g., "origin" for a fork).
        #[clap(long, value_name = "REMOTE", requires = "branch")]
        push_remote: Option<String>,
    },

    /// View or set the remote used to push branches.
    ///
    /// Without arguments, displays the effective push remote. With a remote name, updates the push
    /// remote without changing the target branch.
    ///
    /// ## Examples
    ///
    /// View the current push remote:
    ///
    /// ```text
    /// but config push-remote
    /// ```
    ///
    /// Push branches to a fork remote:
    ///
    /// ```text
    /// but config push-remote origin
    /// ```
    PushRemote {
        /// New remote to use when pushing branches (e.g., "origin").
        remote: Option<String>,
    },

    /// View or set metrics collection.
    ///
    /// GitButler uses metrics to help us know what is useful and improve it.
    /// Privacy policy: <https://gitbutler.com/privacy>
    ///
    /// Without arguments, displays the current setting.
    ///
    /// ## Examples
    ///
    /// View metrics configuration:
    ///
    /// ```text
    /// but config metrics
    /// ```
    ///
    /// Enable metrics:
    ///
    /// ```text
    /// but config metrics enable
    /// ```
    ///
    /// Disable metrics:
    ///
    /// ```text
    /// but config metrics disable
    /// ```
    Metrics {
        /// Whether metrics are enabled.
        #[clap(value_enum)]
        status: Option<MetricsStatus>,
    },

    /// View and configure feature flags.
    ///
    /// Without arguments, displays all feature flags that can be changed through the CLI.
    /// Specify a flag to view its current value, or add `enable` or `disable` to update it.
    ///
    /// ## Examples
    ///
    /// View all feature flags:
    ///
    /// ```text
    /// but config feature
    /// ```
    Feature {
        /// Feature flag to view or update.
        #[clap(value_enum)]
        flag: Option<FeatureFlag>,
        /// Whether the feature flag is enabled.
        #[clap(value_enum, requires = "flag")]
        status: Option<FeatureStatus>,
    },

    /// View and configure AI provider settings.
    ///
    /// Without subcommands, this starts an interactive setup flow.
    /// Use provider subcommands for non-interactive configuration.
    ///
    /// ## Examples
    ///
    /// Interactive setup:
    ///
    /// ```text
    /// but config ai
    /// ```
    ///
    /// View current AI configuration:
    ///
    /// ```text
    /// but config ai show
    /// ```
    ///
    /// Configure OpenAI non-interactively:
    ///
    /// ```text
    /// but config ai openai --key-option bring-your-own --api-key-env OPENAI_API_KEY --model gpt-5.4-nano
    /// ```
    ///
    /// Configure Ollama locally:
    ///
    /// ```text
    /// but config ai --local ollama --endpoint localhost:11434 --model llama3.1
    /// ```
    Ai {
        /// Configure local repository git config instead of global user config
        #[clap(long, conflicts_with = "global")]
        local: bool,
        /// Configure global user git config
        #[clap(long)]
        global: bool,
        #[clap(subcommand)]
        cmd: Option<AiSubcommand>,
    },
}

/// Subcommands for `but config ai`
#[derive(Debug, Clone, clap::Subcommand, strum::EnumDiscriminants)]
#[strum_discriminants(
    name(AiSubcommandDiscriminant),
    derive(strum::EnumString),
    strum(serialize_all = "kebab-case")
)]
pub enum AiSubcommand {
    /// Show current AI provider configuration.
    Show,

    /// Configure OpenAI as the active AI provider.
    Openai {
        /// Which credential source to use.
        #[clap(long, value_enum)]
        key_option: Option<AiKeyOption>,
        /// Preferred model name (for example, gpt-5.4-nano).
        #[clap(long)]
        model: Option<String>,
        /// Optional custom OpenAI-compatible endpoint URL.
        #[clap(long)]
        endpoint: Option<String>,
        /// OpenAI API key. Prefer --api-key-env to avoid shell history exposure.
        #[clap(long, hide_env_values = true)]
        api_key: Option<String>,
        /// Name of an environment variable holding the OpenAI API key.
        #[clap(long)]
        api_key_env: Option<String>,
    },

    /// Configure Anthropic as the active AI provider.
    Anthropic {
        /// Which credential source to use.
        #[clap(long, value_enum)]
        key_option: Option<AiKeyOption>,
        /// Preferred model name (for example, claude-3-5-haiku-latest).
        #[clap(long)]
        model: Option<String>,
        /// Anthropic API key. Prefer --api-key-env to avoid shell history exposure.
        #[clap(long, hide_env_values = true)]
        api_key: Option<String>,
        /// Name of an environment variable holding the Anthropic API key.
        #[clap(long)]
        api_key_env: Option<String>,
    },

    /// Configure Ollama as the active AI provider.
    Ollama {
        /// Ollama endpoint in host:port form (for example, localhost:11434).
        #[clap(long)]
        endpoint: Option<String>,
        /// Preferred model name.
        #[clap(long)]
        model: Option<String>,
    },

    /// Configure LM Studio as the active AI provider.
    Lmstudio {
        /// LM Studio API base endpoint (for example, http://localhost:1234/v1).
        #[clap(long)]
        endpoint: Option<String>,
        /// Preferred model name.
        #[clap(long)]
        model: Option<String>,
    },

    /// Configure OpenRouter as the active AI provider.
    Openrouter {
        /// Preferred model name (for example, openai/gpt-4.1-mini).
        #[clap(long)]
        model: Option<String>,
        /// OpenRouter API key. Prefer --api-key-env to avoid shell history exposure.
        #[clap(long, hide_env_values = true)]
        api_key: Option<String>,
        /// Name of an environment variable holding the OpenRouter API key.
        #[clap(long)]
        api_key_env: Option<String>,
    },
}

/// Credential source options for OpenAI/Anthropic.
#[derive(Debug, Clone, Copy, clap::ValueEnum)]
pub enum AiKeyOption {
    BringYourOwn,
    ButlerApi,
}

impl From<AiKeyOption> for but_llm::CredentialsKeyOption {
    fn from(value: AiKeyOption) -> Self {
        match value {
            AiKeyOption::BringYourOwn => Self::BringYourOwn,
            AiKeyOption::ButlerApi => Self::ButlerApi,
        }
    }
}

/// Subcommands for `but config user`
#[derive(Debug, Clone, clap::Subcommand, strum::EnumDiscriminants)]
#[strum_discriminants(
    name(UserSubcommandDiscriminant),
    derive(strum::EnumString),
    strum(serialize_all = "kebab-case")
)]
pub enum UserSubcommand {
    /// Set a user configuration value.
    ///
    /// ## Examples
    ///
    /// ```text
    /// but config user set name "John Doe"
    /// but config user set --global email john@example.com
    /// ```
    Set {
        /// The configuration key to set
        key: UserConfigKey,
        /// The value to set
        value: String,
        /// Set the configuration globally instead of locally
        #[clap(long, short = 'g')]
        global: bool,
    },

    /// Unset (remove) a user configuration value.
    ///
    /// ## Examples
    ///
    /// ```text
    /// but config user unset name
    /// but config user unset --global email
    /// ```
    Unset {
        /// The configuration key to unset
        key: UserConfigKey,
        /// Unset the global configuration instead of local
        #[clap(long, short = 'g')]
        global: bool,
    },
}

/// User configuration keys that can be set or unset
#[derive(Debug, Clone, clap::ValueEnum)]
pub enum UserConfigKey {
    /// Git user name (user.name)
    Name,
    /// Git user email (user.email)
    Email,
    /// Git editor (core.editor)
    Editor,
}

/// Values for `but config metrics`
#[derive(Debug, Clone, Copy, clap::ValueEnum)]
pub enum MetricsStatus {
    Enable,
    Disable,
}

/// Feature flags that can be managed through `but config feature`.
#[derive(Debug, Clone, Copy, clap::ValueEnum)]
pub enum FeatureFlag {}

impl FeatureFlag {
    pub fn as_str(self) -> &'static str {
        match self {}
    }

    pub fn as_json_key(self) -> &'static str {
        match self {}
    }
}

/// Values for a feature flag.
#[derive(Debug, Clone, Copy, clap::ValueEnum)]
pub enum FeatureStatus {
    Enable,
    Disable,
}

impl FeatureStatus {
    pub fn enabled(self) -> bool {
        matches!(self, FeatureStatus::Enable)
    }
}

impl MetricsStatus {
    pub fn enabled(self) -> bool {
        matches!(self, MetricsStatus::Enable)
    }
}

impl UserConfigKey {
    /// Convert to the corresponding git config key
    pub fn to_git_key(&self) -> &'static str {
        match self {
            UserConfigKey::Name => "user.name",
            UserConfigKey::Email => "user.email",
            UserConfigKey::Editor => "core.editor",
        }
    }
}

/// Subcommands for `but config forge`
#[derive(Debug, Clone, clap::Subcommand, strum::EnumDiscriminants)]
#[strum_discriminants(
    name(ForgeSubcommandDiscriminant),
    derive(strum::EnumString),
    strum(serialize_all = "kebab-case")
)]
pub enum ForgeSubcommand {
    /// Authenticate with the forge (GitHub, GitLab, Bitbucket, or Azure DevOps).
    ///
    /// This will guide you through the authentication process using either:
    /// GitHub
    ///  - Device flow (OAuth)
    ///  - Personal Access Token (PAT)
    ///  - GitHub Enterprise
    ///
    /// GitLab
    ///  - Personal Access Token (PAT)
    ///  - Self-Hosted
    ///
    /// Bitbucket
    ///  - Atlassian API token with scopes (read:user:bitbucket,
    ///    read:repository:bitbucket, read:pullrequest:bitbucket,
    ///    write:pullrequest:bitbucket)
    ///
    /// Azure DevOps
    ///  - Personal Access Token for an organization (Code: Read & write,
    ///    Build: Read)
    ///
    /// Without a terminal, pass `--with-token` to store a GitHub token read from stdin:
    ///
    /// ```text
    /// echo "$GH_TOKEN" | but config forge auth --with-token
    /// ```
    Auth {
        /// Read a GitHub token from stdin and store it as a Personal Access Token, without prompts.
        #[clap(long)]
        with_token: bool,
    },

    /// List authenticated forge accounts known to GitButler.
    ///
    /// Shows all configured accounts and their authentication status.
    ListUsers,

    /// Forget a previously authenticated forge account.
    ///
    /// ## Examples
    ///
    /// Forget a specific account:
    ///
    /// If there are multiple accounts with the same username, you'll be interactively prompted to select which one(s) to forget.
    ///
    /// ```text
    /// but config forge forget username
    /// ```
    ///
    /// Interactively select which account(s) to forget:
    ///
    /// ```text
    /// but config forge forget
    /// ```
    Forget {
        /// The username of the forge account to forget.
        /// If not provided, you'll be prompted to select which account(s) to forget.
        username: Option<String>,
    },

    /// View or configure native GitHub stacked pull requests for this repository.
    ///
    /// This is an opt-in GitHub private-preview feature. The setting is stored in the
    /// repository-local Git config and shared with the GitButler desktop application.
    GithubStacks {
        /// Enable, disable, or auto-detect native GitHub stacked pull requests.
        #[clap(value_enum)]
        status: Option<GitHubStacksStatus>,
    },

    /// Move this repository from GitHub to GitButler Code.
    ///
    /// Makes the organization project `<DOMAIN>/<NAME>` on GitButler Code the repository's home.
    /// When it doesn't exist yet, the target branch is pushed as its `main`, which creates it,
    /// visible to the organization's members. You get your own copy of it at `<you>/<NAME>`, made
    /// on the server. Then `origin` is renamed to `github`, `origin` points at the organization's
    /// project, a remote named after you points at your copy, and the target becomes `origin/main`
    /// with your copy as the push remote, so `but push` publishes branches there.
    ///
    /// Without a GitButler Code account, a terminal signs in first, as `but config forge auth`
    /// does; a non-interactive run fails. Running it again finishes a move that stopped partway
    /// and changes nothing after a complete one. The move isn't recorded in the oplog, so
    /// `but undo` doesn't revert it; `but config target github/<branch>` points back at GitHub.
    ///
    /// ## Examples
    ///
    /// Move a personal repository to your own organization, `<you>.gitbutler.dev`:
    ///
    /// ```text
    /// but config forge _move
    /// ```
    ///
    /// Move a team repository to the `gitbutler.com` organization:
    ///
    /// ```text
    /// but config forge _move gitbutler.com
    /// ```
    #[cfg(feature = "nightly")]
    #[strum_discriminants(strum(serialize = "_move"))]
    #[clap(hide = true, name = "_move")]
    _Move {
        /// Where to move the repository: `<DOMAIN>` or `<DOMAIN>/<NAME>`. Defaults to your
        /// personal organization, `<you>.gitbutler.dev`, and the GitHub repository's name.
        #[clap(value_name = "DOMAIN[/NAME]")]
        destination: Option<String>,
    },
}

/// Values for the native GitHub stacks project setting.
#[derive(Debug, Clone, Copy, clap::ValueEnum)]
pub enum GitHubStacksStatus {
    /// Use native stacks when the repository supports them (the default).
    Auto,
    Enable,
    Disable,
}

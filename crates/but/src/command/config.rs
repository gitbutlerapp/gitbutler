use std::fmt::{Display, Write};

use anyhow::{Context as _, Result};
use but_core::{GitConfigSettings, GitHubStackingMode};
use but_core::{
    RepositoryExt,
    git_config::{remove_config_value, set_config_value},
    ref_metadata::{LocalRefName, UnresolvedLegacyTargetReason, UnresolvedLegacyTargetRefError},
};
use but_ctx::Context;
use but_llm::{
    AI_ANTHROPIC_SECRET_HANDLE, AI_OPENAI_SECRET_HANDLE, AI_OPENROUTER_SECRET_HANDLE,
    AiConfigurationSnapshot, LLMProviderKind, apply_anthropic_configuration,
    apply_lmstudio_configuration, apply_ollama_configuration, apply_openai_configuration,
    apply_openrouter_configuration,
};
use but_secret::{Sensitive, secret};
use but_settings::{
    AppSettingsWithDiskSync,
    api::{FeatureFlagsUpdate, TelemetryUpdate},
};
use serde::Serialize;

use super::git_config::edit_git_config;
use crate::args::config::GitHubStacksStatus;
use crate::{
    CliResult,
    args::config::{
        AiKeyOption, AiSubcommand, FeatureFlag, FeatureStatus, ForgeSubcommand, MetricsStatus,
        Subcommands, UserSubcommand,
    },
    bad_input,
    error::track_remote_target_hint,
    theme::{self, Paint, Theme},
    tui,
    utils::{
        CliOutput, CliOutputHuman, ConfirmOrEmpty, InputOutputChannel, OutputChannel,
        WriteWithUtils,
    },
};

impl From<AiKeyOption> for String {
    fn from(value: AiKeyOption) -> Self {
        match value {
            AiKeyOption::BringYourOwn => "Bring your own key".to_string(),
            AiKeyOption::ButlerApi => "Use GitButler API".to_string(),
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum AiScope {
    Global,
    Local,
}

impl AiScope {
    fn from_flags(local: bool, global: bool) -> Result<Self> {
        if local && global {
            anyhow::bail!("Cannot pass both --local and --global")
        }
        if local {
            Ok(AiScope::Local)
        } else {
            Ok(AiScope::Global)
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            AiScope::Global => "global",
            AiScope::Local => "local",
        }
    }
}

type AiConfigInfo = AiConfigurationSnapshot;

pub async fn exec(
    ctx: &mut Context,
    out: &mut OutputChannel,
    cmd: Option<Subcommands>,
) -> CliResult<()> {
    match cmd {
        Some(Subcommands::User { cmd }) => out.print_cli_output(user_config(Some(ctx), cmd).await?),
        Some(Subcommands::Target {
            branch,
            push_remote,
        }) => target_config(ctx, out, branch, push_remote).await,
        Some(Subcommands::PushRemote { remote }) => {
            out.print_cli_output(push_remote_config(ctx, remote)?)
        }
        Some(Subcommands::Forge {
            cmd: Some(ForgeSubcommand::GithubStacks { status }),
        }) => out.print_cli_output(github_stacks_config(ctx, status)?),
        #[cfg(feature = "nightly")]
        Some(Subcommands::Forge {
            cmd: Some(ForgeSubcommand::_Move { destination }),
        }) => crate::command::legacy::forge::move_repo::move_repo(ctx, out, destination).await,
        Some(Subcommands::Forge { cmd }) => forge_config(out, cmd).await,
        Some(Subcommands::Metrics { status }) => {
            out.print_cli_output(metrics_config(status).await?)
        }
        Some(Subcommands::Feature { flag, status }) => {
            out.print_cli_output(feature_config(flag, status)?)
        }
        Some(Subcommands::Ai { local, global, cmd }) => {
            ai_config_with_repo(ctx, out, cmd, local, global)
        }
        None => out.print_cli_output(show_overview(ctx).await?),
    }
}

/// Handle AI config subcommand without repository context.
pub(crate) fn ai_config(
    out: &mut OutputChannel,
    cmd: Option<AiSubcommand>,
    local: bool,
    global: bool,
) -> CliResult<()> {
    if local {
        return Err(anyhow::anyhow!(
            "Local AI configuration requires running inside a git repository"
        )
        .into());
    }
    ai_config_inner(None, out, cmd, local, global)
}

async fn show_overview(ctx: &mut Context) -> Result<OverviewOutcome> {
    let user_info = {
        let repo = ctx.repo.get()?;
        let config = repo.config_snapshot();
        get_user_config_info(&config)
    };

    let mut guard = ctx.exclusive_worktree_access();
    let target_branch =
        but_api::legacy::virtual_branches::get_base_branch_data(ctx, guard.write_permission())?
            .map(|b| b.branch_name);

    let known_accounts = but_api::github::list_known_github_accounts()?;
    let forge_accounts: Vec<ForgeAccountInfo> = known_accounts
        .iter()
        .map(|account| ForgeAccountInfo {
            provider: "GitHub".to_string(),
            username: account.username().to_string(),
        })
        .collect();

    Ok(OverviewOutcome {
        user_info,
        target_branch,
        forge_accounts,
    })
}

/// A forge account the CLI is authenticated with.
#[derive(Serialize, schemars::JsonSchema)]
struct ForgeAccountInfo {
    /// The forge, as `GitHub`.
    provider: String,
    username: String,
}

#[must_use]
pub(crate) struct OverviewOutcome {
    user_info: UserConfigInfo,
    target_branch: Option<String>,
    forge_accounts: Vec<ForgeAccountInfo>,
}

impl CliOutputHuman for OverviewOutcome {
    fn on_human(self, out: &mut dyn WriteWithUtils, _agent: bool, t: &'static Theme) -> Result<()> {
        let Self {
            user_info,
            target_branch,
            forge_accounts,
        } = self;
        writeln!(out, "\n{}", t.important.paint("GitButler Configuration"))?;
        writeln!(out)?;

        writeln!(out, "{}:", t.important.paint("User"))?;
        write_user_config_human(out, &user_info)?;

        writeln!(out, "{}:", t.important.paint("Target Branch"))?;
        if let Some(branch) = &target_branch {
            writeln!(out, "    {}", t.config_value.paint(branch))?;
        } else {
            writeln!(out, "    {}", t.hint.paint("(not set)"))?;
        }
        writeln!(out)?;

        writeln!(out, "{}:", t.important.paint("Forge"))?;
        if forge_accounts.is_empty() {
            writeln!(
                out,
                "  {}    Run {} to authenticate to a forge",
                t.sym().error.to_string() + " Not configured\n",
                t.command_suggestion.paint("but config forge auth")
            )?;
        } else {
            for account in &forge_accounts {
                writeln!(
                    out,
                    "  • {} {}",
                    t.config_value.paint(&account.provider),
                    account.username
                )?;
            }
        }
        writeln!(out)?;

        writeln!(out, "{}", t.hint.paint("Available subcommands:"))?;
        writeln!(
            out,
            "  {}    - User settings (name, email, editor)",
            t.command_suggestion.paint("but config user")
        )?;
        writeln!(
            out,
            "  {}   - Forge settings (GitHub, etc)",
            t.command_suggestion.paint("but config forge")
        )?;
        writeln!(
            out,
            "  {}  - Target branch settings",
            t.command_suggestion.paint("but config target")
        )?;
        writeln!(
            out,
            "  {} - Metrics settings",
            t.command_suggestion.paint("but config metrics")
        )?;
        writeln!(
            out,
            "  {} - Feature flags",
            t.command_suggestion.paint("but config feature")
        )?;
        writeln!(
            out,
            "  {}      - AI provider settings",
            t.command_suggestion.paint("but config ai")
        )?;
        Ok(())
    }
}

/// The output of `but config --json`.
#[derive(Serialize, schemars::JsonSchema)]
pub(crate) struct ConfigOverviewJson {
    /// The Git `user.name`.
    name: Option<String>,
    /// The Git `user.email`.
    email: Option<String>,
    /// The command that opens an editor, null when the built-in editor is used.
    editor: Option<String>,
    /// The name of the target branch, null when none is set.
    target_branch: Option<String>,
    /// The GitHub accounts the CLI is authenticated with.
    forge_accounts: Vec<ForgeAccountInfo>,
}

impl CliOutput for OverviewOutcome {
    type Json = ConfigOverviewJson;

    fn on_json(self) -> ConfigOverviewJson {
        ConfigOverviewJson {
            name: self.user_info.name,
            email: self.user_info.email,
            editor: self.user_info.editor,
            target_branch: self.target_branch,
            forge_accounts: self.forge_accounts,
        }
    }
}

/// Handle metrics config subcommand (doesn't require repo context)
pub(crate) async fn metrics_config(status: Option<MetricsStatus>) -> Result<MetricsOutcome> {
    let app_settings_sync = load_app_settings_sync()?;

    match status {
        None => {
            let enabled = app_settings_sync.get()?.telemetry.app_metrics_enabled;
            Ok(MetricsOutcome {
                enabled,
                changed: false,
            })
        }
        Some(status) => {
            let enabled = status.enabled();
            let update = TelemetryUpdate {
                app_metrics_enabled: Some(enabled),
                app_error_reporting_enabled: None,
            };

            app_settings_sync.update_telemetry(update)?;
            Ok(MetricsOutcome {
                enabled,
                changed: true,
            })
        }
    }
}

#[must_use]
pub(crate) struct MetricsOutcome {
    enabled: bool,
    /// Whether the command set the status rather than showing it.
    changed: bool,
}

impl CliOutputHuman for MetricsOutcome {
    fn on_human(self, out: &mut dyn WriteWithUtils, _agent: bool, t: &'static Theme) -> Result<()> {
        let Self { enabled, changed } = self;
        if changed {
            writeln!(
                out,
                "{} Metrics are now {}",
                t.sym().success,
                if enabled {
                    t.success.paint("enabled")
                } else {
                    t.error.paint("disabled")
                }
            )?;
            return Ok(());
        }
        writeln!(out, "\n{}:", t.important.paint("Metrics Configuration"))?;
        writeln!(out)?;
        writeln!(
            out,
            "  {}",
            t.hint
                .paint("GitButler uses metrics to help us know what is useful and improve it.")
        )?;
        writeln!(
            out,
            "  {} {}",
            t.hint.paint("Privacy policy:"),
            t.hint.paint("https://gitbutler.com/privacy")
        )?;
        writeln!(out)?;
        writeln!(
            out,
            "  {}: {}",
            t.hint.paint("Metrics"),
            if enabled {
                t.success.paint("enabled")
            } else {
                t.error.paint("disabled")
            }
        )?;
        writeln!(out)?;
        writeln!(out, "{}:", t.hint.paint("To change metrics"))?;
        writeln!(
            out,
            "  {}",
            t.command_suggestion.paint("but config metrics enable")
        )?;
        writeln!(
            out,
            "  {}",
            t.command_suggestion.paint("but config metrics disable")
        )?;
        Ok(())
    }
}

/// The output of `but config metrics --json`.
#[derive(Serialize, schemars::JsonSchema)]
pub(crate) struct MetricsJson {
    /// Whether GitButler sends usage metrics.
    app_metrics_enabled: bool,
}

impl CliOutput for MetricsOutcome {
    type Json = MetricsJson;

    fn on_json(self) -> MetricsJson {
        MetricsJson {
            app_metrics_enabled: self.enabled,
        }
    }
}

/// Handle feature flag configuration without requiring a repository context.
pub(crate) fn feature_config(
    flag: Option<FeatureFlag>,
    status: Option<FeatureStatus>,
) -> Result<FeatureOutcome> {
    let app_settings_sync = load_app_settings_sync()?;

    if let Some(status) = status {
        let flag = flag.context("A feature flag is required when setting its status")?;
        let enabled = status.enabled();
        app_settings_sync.update_feature_flags(feature_flag_update(flag, enabled))?;
        return Ok(FeatureOutcome::Set { flag, enabled });
    }

    let settings = app_settings_sync.get()?;
    if let Some(flag) = flag {
        let enabled = feature_flag_value(&settings.feature_flags, flag);
        return Ok(FeatureOutcome::Get { flag, enabled });
    }

    let flags: Vec<(FeatureFlag, bool)> = vec![
        // NOTE: write feature flags here
        // (
        //     FeatureFlag::SingleBranch,
        //     settings.feature_flags.single_branch,
        // )
    ];
    Ok(FeatureOutcome::List(flags))
}

#[must_use]
pub(crate) enum FeatureOutcome {
    Set { flag: FeatureFlag, enabled: bool },
    Get { flag: FeatureFlag, enabled: bool },
    List(Vec<(FeatureFlag, bool)>),
}

impl CliOutputHuman for FeatureOutcome {
    fn on_human(self, out: &mut dyn WriteWithUtils, _agent: bool, t: &'static Theme) -> Result<()> {
        match self {
            FeatureOutcome::Set { flag, enabled } => {
                writeln!(
                    out,
                    "{} Feature flag {} is now {}",
                    t.sym().success,
                    t.config_value.paint(flag.as_str()),
                    if enabled {
                        t.success.paint("enabled")
                    } else {
                        t.error.paint("disabled")
                    }
                )?;
            }
            FeatureOutcome::Get { flag, enabled } => {
                writeln!(
                    out,
                    "{}: {}",
                    t.config_value.paint(flag.as_str()),
                    if enabled {
                        t.success.paint("enabled")
                    } else {
                        t.hint.paint("disabled")
                    }
                )?;
            }
            FeatureOutcome::List(flags) => {
                writeln!(out, "\n{}:", t.important.paint("Feature Flags"))?;
                writeln!(out)?;
                for (flag, enabled) in flags {
                    writeln!(
                        out,
                        "  {}: {}",
                        t.config_value.paint(flag.as_str()),
                        if enabled {
                            t.success.paint("enabled")
                        } else {
                            t.hint.paint("disabled")
                        }
                    )?;
                }
            }
        }
        Ok(())
    }
}

/// The output of `but config feature --json`: each feature flag shown or set, by its key, mapped
/// to whether it is enabled.
#[derive(Serialize, schemars::JsonSchema)]
pub(crate) struct FeatureFlagsJson(
    #[schemars(with = "std::collections::BTreeMap<String, bool>")]
    indexmap::IndexMap<&'static str, bool>,
);

impl CliOutput for FeatureOutcome {
    type Json = FeatureFlagsJson;

    fn on_json(self) -> FeatureFlagsJson {
        let flags = match self {
            FeatureOutcome::Set { flag, enabled } | FeatureOutcome::Get { flag, enabled } => {
                indexmap::IndexMap::from([(flag.as_json_key(), enabled)])
            }
            FeatureOutcome::List(flags) => flags
                .into_iter()
                .map(|(flag, enabled)| (flag.as_json_key(), enabled))
                .collect(),
        };
        FeatureFlagsJson(flags)
    }
}

#[expect(unused_variables)]
fn feature_flag_value(flags: &but_settings::app_settings::FeatureFlags, flag: FeatureFlag) -> bool {
    match flag {}
}

#[expect(unreachable_code, unused_variables, unused_mut)]
fn feature_flag_update(flag: FeatureFlag, enabled: bool) -> FeatureFlagsUpdate {
    let mut update = FeatureFlagsUpdate::default();
    match flag {}
    update
}

pub(crate) fn load_app_settings_sync() -> Result<AppSettingsWithDiskSync> {
    let config_dir = but_path::app_config_dir()?;
    std::fs::create_dir_all(&config_dir)?;
    AppSettingsWithDiskSync::new_with_customization(config_dir, None)
}

/// The user settings `but config user --json` shows.
#[derive(serde::Serialize, schemars::JsonSchema)]
pub(crate) struct UserConfigInfo {
    /// The Git `user.name`.
    name: Option<String>,
    /// The Git `user.email`.
    email: Option<String>,
    /// The command that opens an editor, null when the built-in editor is used.
    editor: Option<String>,
    /// The config file `user.name` comes from, as `local` or `global`.
    #[serde(serialize_with = "serialize_config_source")]
    #[schemars(with = "Option<String>")]
    name_scope: Option<gix::config::Source>,
    /// The config file `user.email` comes from, as `local` or `global`.
    #[serde(serialize_with = "serialize_config_source")]
    #[schemars(with = "Option<String>")]
    email_scope: Option<gix::config::Source>,
    /// The config file `core.editor` comes from, as `local` or `global`.
    #[serde(serialize_with = "serialize_config_source")]
    #[schemars(with = "Option<String>")]
    editor_scope: Option<gix::config::Source>,
}

fn get_user_config_info(config: &gix::config::File) -> UserConfigInfo {
    let (name, name_scope) = get_config_string_and_scope(config, "user.name");
    let (email, email_scope) = get_config_string_and_scope(config, "user.email");
    let (_editor, editor_scope) = get_config_string_and_scope(config, "core.editor");
    let editor = tui::get_text::get_editor_command();

    UserConfigInfo {
        name,
        email,
        editor,
        name_scope,
        email_scope,
        editor_scope,
    }
}

fn write_user_config_human(out: &mut dyn std::fmt::Write, info: &UserConfigInfo) -> Result<()> {
    let t = theme::get();
    writeln!(
        out,
        "    {}: {} {}",
        t.hint.paint("Name"),
        info.name
            .as_deref()
            .map(|n| t.config_value.paint(n))
            .unwrap_or_else(|| t.error.paint("(not set)")),
        format_scope(info.name_scope)
    )?;
    writeln!(
        out,
        "   {}: {} {}",
        t.hint.paint("Email"),
        info.email
            .as_deref()
            .map(|e| t.config_value.paint(e))
            .unwrap_or_else(|| t.error.paint("(not set)")),
        format_scope(info.email_scope)
    )?;
    writeln!(
        out,
        "  {}: {} {}",
        t.hint.paint("Editor"),
        t.config_value
            .paint(info.editor.as_deref().unwrap_or("(built-in)")),
        format_scope(info.editor_scope)
    )?;
    writeln!(out)?;
    Ok(())
}

pub(crate) async fn user_config(
    ctx: Option<&Context>,
    cmd: Option<UserSubcommand>,
) -> Result<UserConfigOutcome> {
    let repo = ctx.map(|ctx| ctx.repo.get()).transpose()?;

    let outcome = match cmd {
        None => {
            let user_info = match repo.as_deref() {
                Some(repo) => get_user_config_info(&repo.config_snapshot()),
                None => get_user_config_info(&gix::config(None, &gix::open::Options::default())?),
            };
            UserConfigOutcome::Show(user_info)
        }
        Some(UserSubcommand::Set { key, value, global }) => {
            let git_key = key.to_git_key();
            edit_git_config(repo.as_deref(), global.into(), |config| {
                set_config_value(config, git_key, &value)?;
                Ok(())
            })?;
            UserConfigOutcome::Set {
                git_key,
                value,
                global,
            }
        }
        Some(UserSubcommand::Unset { key, global }) => {
            let git_key = key.to_git_key();
            edit_git_config(repo.as_deref(), global.into(), |config| {
                remove_config_value(config, git_key)?;
                Ok(())
            })?;
            UserConfigOutcome::Unset { git_key, global }
        }
    };
    Ok(outcome)
}

#[must_use]
pub(crate) enum UserConfigOutcome {
    Show(UserConfigInfo),
    Set {
        git_key: &'static str,
        value: String,
        global: bool,
    },
    Unset {
        git_key: &'static str,
        global: bool,
    },
}

impl CliOutputHuman for UserConfigOutcome {
    fn on_human(self, out: &mut dyn WriteWithUtils, _agent: bool, t: &'static Theme) -> Result<()> {
        match self {
            UserConfigOutcome::Show(user_info) => {
                writeln!(out, "{}:", t.important.paint("\nUser Configuration"))?;
                writeln!(out)?;
                write_user_config_human(out, &user_info)?;
                writeln!(out, "{}:", t.hint.paint("To set values"))?;
                writeln!(
                    out,
                    "  {}",
                    t.command_suggestion
                        .paint("but config user set name \"Your Name\"")
                )?;
                writeln!(
                    out,
                    "  {}",
                    t.command_suggestion
                        .paint("but config user set --global email your@email.com")
                )?;
            }
            UserConfigOutcome::Set {
                git_key,
                value,
                global,
            } => {
                writeln!(
                    out,
                    "{} Set {} {} {}",
                    t.sym().success,
                    t.config_key.paint(git_key),
                    t.hint.paint("→"),
                    t.config_value.paint(&value)
                )?;
                if global {
                    writeln!(out, "  (configured globally)")?;
                }
            }
            UserConfigOutcome::Unset { git_key, global } => {
                writeln!(
                    out,
                    "{} Removed {}",
                    t.sym().success,
                    t.config_key.paint(git_key),
                )?;
                if global {
                    writeln!(out, "  (removed from global config)")?;
                }
            }
        }
        Ok(())
    }
}

/// The Git config file a setting was written to.
#[derive(Serialize, schemars::JsonSchema)]
#[serde(rename_all = "lowercase")]
pub(crate) enum ConfigScopeJson {
    /// The user's global config.
    Global,
    /// The repository's config.
    Local,
}

impl ConfigScopeJson {
    fn from_global(global: bool) -> ConfigScopeJson {
        if global {
            ConfigScopeJson::Global
        } else {
            ConfigScopeJson::Local
        }
    }
}

impl From<AiScope> for ConfigScopeJson {
    fn from(scope: AiScope) -> ConfigScopeJson {
        match scope {
            AiScope::Global => ConfigScopeJson::Global,
            AiScope::Local => ConfigScopeJson::Local,
        }
    }
}

/// What `but config user unset --json` did.
#[derive(Serialize, schemars::JsonSchema)]
#[serde(rename_all = "lowercase")]
pub(crate) enum UnsetActionJson {
    /// The setting was removed.
    Unset,
}

/// The output of `but config user --json`.
#[derive(Serialize, schemars::JsonSchema)]
#[serde(untagged)]
pub(crate) enum UserConfigJson {
    /// The user settings, when showing them.
    Show(UserConfigInfo),
    /// The setting `but config user set` wrote.
    Set {
        /// The Git config key, as `user.name`.
        key: &'static str,
        value: String,
        scope: ConfigScopeJson,
    },
    /// The setting `but config user unset` removed.
    Unset {
        /// The Git config key, as `user.name`.
        key: &'static str,
        action: UnsetActionJson,
        scope: ConfigScopeJson,
    },
}

impl CliOutput for UserConfigOutcome {
    type Json = UserConfigJson;

    fn on_json(self) -> UserConfigJson {
        match self {
            UserConfigOutcome::Show(user_info) => UserConfigJson::Show(user_info),
            UserConfigOutcome::Set {
                git_key,
                value,
                global,
            } => UserConfigJson::Set {
                key: git_key,
                value,
                scope: ConfigScopeJson::from_global(global),
            },
            UserConfigOutcome::Unset { git_key, global } => UserConfigJson::Unset {
                key: git_key,
                action: UnsetActionJson::Unset,
                scope: ConfigScopeJson::from_global(global),
            },
        }
    }
}

/// Handle forge config subcommand (doesn't require repo context)
pub(crate) async fn forge_config(
    out: &mut OutputChannel,
    cmd: Option<ForgeSubcommand>,
) -> CliResult<()> {
    match cmd {
        Some(ForgeSubcommand::Auth { with_token: true }) => github_token_from_stdin(out).await?,
        Some(ForgeSubcommand::Auth { with_token: false }) => forge_auth(out).await?,
        Some(ForgeSubcommand::ListUsers) => forge_show_overview(out).await?,
        Some(ForgeSubcommand::Forget { username }) => forge_forget(username, out).await?,
        Some(ForgeSubcommand::GithubStacks { .. }) => {
            return Err(
                anyhow::anyhow!("GitHub stacks configuration requires a repository").into(),
            );
        }
        #[cfg(feature = "nightly")]
        Some(ForgeSubcommand::_Move { .. }) => {
            return Err(anyhow::anyhow!("Moving a repository requires a repository").into());
        }
        None => forge_show_overview(out).await?,
    }
    Ok(())
}

pub(crate) fn github_stacks_config(
    ctx: &mut Context,
    status: Option<GitHubStacksStatus>,
) -> Result<GithubStacksOutcome> {
    let configured = {
        let repo = ctx.repo.get()?;
        match status {
            Some(status) => {
                let mode = match status {
                    GitHubStacksStatus::Auto => GitHubStackingMode::Auto,
                    GitHubStacksStatus::Enable => GitHubStackingMode::Native,
                    GitHubStacksStatus::Disable => GitHubStackingMode::Disabled,
                };
                repo.set_git_settings(&GitConfigSettings {
                    gitbutler_github_stacking_mode: Some(mode),
                    ..Default::default()
                })?;
                mode
            }
            None => repo
                .git_settings()?
                .gitbutler_github_stacking_mode
                .unwrap_or(GitHubStackingMode::Auto),
        }
    };
    Ok(GithubStacksOutcome {
        configured,
        changed: status.is_some(),
    })
}

#[must_use]
pub(crate) struct GithubStacksOutcome {
    configured: GitHubStackingMode,
    /// Whether the command set the mode rather than showing it.
    changed: bool,
}

impl CliOutputHuman for GithubStacksOutcome {
    fn on_human(self, out: &mut dyn WriteWithUtils, _agent: bool, t: &'static Theme) -> Result<()> {
        let Self {
            configured,
            changed,
        } = self;
        let symbol = if changed {
            &t.sym().success
        } else {
            &t.sym().dot
        };
        writeln!(
            out,
            "{} Native GitHub stacks are {} for this repository",
            symbol,
            match configured {
                GitHubStackingMode::Auto => t.success.paint("automatic"),
                GitHubStackingMode::Native => t.success.paint("enabled"),
                GitHubStackingMode::Disabled => t.hint.paint("disabled"),
            }
        )?;
        match configured {
            GitHubStackingMode::Auto => writeln!(
                out,
                "{}",
                t.hint.paint(
                    "They are used when the repository is enrolled in GitHub's stacked pull requests preview."
                )
            )?,
            GitHubStackingMode::Native => writeln!(
                out,
                "{}",
                t.hint.paint(
                    "The repository must be enrolled in GitHub's stacked pull requests preview."
                )
            )?,
            GitHubStackingMode::Disabled => {}
        }
        Ok(())
    }
}

/// The output of `but config forge github-stacks --json`.
#[derive(Serialize, schemars::JsonSchema)]
pub(crate) struct GithubStacksJson {
    /// Whether the repository uses GitHub's native stacked pull requests.
    mode: GitHubStackingMode,
}

impl CliOutput for GithubStacksOutcome {
    type Json = GithubStacksJson;

    fn on_json(self) -> GithubStacksJson {
        GithubStacksJson {
            mode: self.configured,
        }
    }
}

/// Show overview of forge configuration (same as list-users)
async fn forge_show_overview(out: &mut OutputChannel) -> CliResult<()> {
    let known_gh_accounts = but_api::github::list_known_github_accounts()?;
    let known_gl_accounts = but_api::gitlab::list_known_gitlab_accounts()?;
    let known_bb_accounts = but_api::bitbucket::list_known_bitbucket_accounts()?;
    let known_az_accounts = but_api::azure::list_known_azure_accounts()?;
    let known_code_accounts = but_api::gitbutler_code::list_known_accounts()?;

    let no_accounts = known_gh_accounts.is_empty()
        && known_gl_accounts.is_empty()
        && known_bb_accounts.is_empty()
        && known_az_accounts.is_empty()
        && known_code_accounts.is_empty();

    // Checking credentials talks to each forge, and only the human output shows the result,
    // one forge at a time as its checks finish.
    let mut some_accounts_invalid = false;
    if !no_accounts && let Some(writer) = out.for_human() {
        let t = theme::get();
        let section = check_github_accounts(&known_gh_accounts).await;
        some_accounts_invalid |= write_forge_accounts_section(writer, t, &section)?;
        if !known_gl_accounts.is_empty() {
            let section = check_gitlab_accounts(&known_gl_accounts).await;
            some_accounts_invalid |= write_forge_accounts_section(writer, t, &section)?;
        }
        if !known_bb_accounts.is_empty() {
            let section = check_bitbucket_accounts(&known_bb_accounts).await;
            some_accounts_invalid |= write_forge_accounts_section(writer, t, &section)?;
        }
        if !known_az_accounts.is_empty() {
            let section = check_azure_accounts(&known_az_accounts).await;
            some_accounts_invalid |= write_forge_accounts_section(writer, t, &section)?;
        }
        if !known_code_accounts.is_empty() {
            let section = check_gitbutler_code_accounts(&known_code_accounts).await;
            some_accounts_invalid |= write_forge_accounts_section(writer, t, &section)?;
        }
    }

    out.print_cli_output(ForgeAccountsOutcome {
        no_accounts,
        accounts: extract_account_details(
            known_gh_accounts,
            known_gl_accounts,
            known_bb_accounts,
            known_az_accounts,
            known_code_accounts,
        ),
        some_accounts_invalid,
    })
}

/// Write the authenticated accounts of one forge, returning whether any has invalid or missing
/// credentials.
fn write_forge_accounts_section(
    out: &mut dyn WriteWithUtils,
    t: &Theme,
    section: &ForgeAccountsSection,
) -> Result<bool> {
    writeln!(
        out,
        "\n{}:",
        t.important
            .paint(format!("Authenticated {} accounts", section.forge))
    )?;
    writeln!(out)?;
    let mut some_accounts_invalid = false;
    for (account, status) in &section.accounts {
        let message = match status {
            CredentialStatus::Valid => t.success.paint("(valid credentials)"),
            CredentialStatus::Invalid => {
                some_accounts_invalid = true;
                t.attention.paint("(invalid credentials)")
            }
            CredentialStatus::NoCredentials => {
                some_accounts_invalid = true;
                t.attention.paint("(no credentials)")
            }
            CredentialStatus::Unknown(err) => t.error.paint(format!("(unknown status: {err})")),
        };
        writeln!(out, "  • {account} {message}")?;
    }
    writeln!(out)?;
    Ok(some_accounts_invalid)
}

#[must_use]
pub(crate) struct ForgeAccountsOutcome {
    no_accounts: bool,
    accounts: Vec<ForgeAccount>,
    /// Whether the credential checks the human output printed found a problem.
    some_accounts_invalid: bool,
}

struct ForgeAccountsSection {
    forge: &'static str,
    accounts: Vec<(String, CredentialStatus)>,
}

enum CredentialStatus {
    Valid,
    Invalid,
    NoCredentials,
    /// Checking the credentials failed with this error.
    Unknown(String),
}

impl CliOutputHuman for ForgeAccountsOutcome {
    fn on_human(self, out: &mut dyn WriteWithUtils, _agent: bool, t: &'static Theme) -> Result<()> {
        if self.no_accounts {
            writeln!(out, "\n{}", t.hint.paint("No forge accounts configured"))?;
            writeln!(out)?;
            writeln!(
                out,
                "Run {} to authenticate with GitHub, GitLab, Bitbucket or Azure DevOps.",
                t.command_suggestion.paint("but config forge auth")
            )?;
            return Ok(());
        }

        if self.some_accounts_invalid {
            writeln!(
                out,
                "{}",
                t.attention
                    .paint("Some accounts have invalid or missing credentials.")
            )?;
            writeln!(
                out,
                "Re-authenticate using: {}",
                t.command_suggestion.paint("but config forge auth")
            )?;
            writeln!(out)?;
        }

        writeln!(out, "{}:", t.hint.paint("Available commands"))?;
        writeln!(
            out,
            "  {} - Authenticate with a forge",
            t.command_suggestion.paint("but config forge auth")
        )?;
        writeln!(
            out,
            "  {} - Forget an authenticated account",
            t.command_suggestion
                .paint("but config forge forget [username]")
        )?;
        Ok(())
    }
}

/// The output of `but config forge --json` and `but config forge list-users --json`.
#[derive(Serialize, schemars::JsonSchema)]
pub(crate) struct ForgeAccountsJson {
    /// The forge accounts the CLI is authenticated with.
    accounts: Vec<ForgeAccount>,
}

impl CliOutput for ForgeAccountsOutcome {
    type Json = ForgeAccountsJson;

    fn on_json(self) -> ForgeAccountsJson {
        ForgeAccountsJson {
            accounts: self.accounts,
        }
    }
}

/// A forge account the CLI is authenticated with.
#[derive(Serialize, schemars::JsonSchema)]
struct ForgeAccount {
    /// The forge, as `GitHub` or `GitLab`.
    provider: String,
    /// The account's username, with `@host` for a self-hosted forge, the email for Bitbucket,
    /// or `username (organization)` for Azure DevOps.
    username: String,
    /// How the account authenticates, as `OAuth` or `Personal Access Token`.
    account_type: String,
}

/// Extract account details for JSON output, combining GitHub, GitLab, Bitbucket and Azure DevOps accounts into a unified format
fn extract_account_details(
    known_gh_accounts: Vec<but_github::GithubAccountIdentifier>,
    known_gl_accounts: Vec<but_gitlab::GitlabAccountIdentifier>,
    known_bb_accounts: Vec<but_bitbucket::BitbucketAccountIdentifier>,
    known_az_accounts: Vec<but_azure::AzureAccountIdentifier>,
    known_code_accounts: Vec<but_gitbutler_code::GitbutlerCodeAccountIdentifier>,
) -> Vec<ForgeAccount> {
    known_gh_accounts
        .iter()
        .map(ForgeAccount::github)
        .chain(known_gl_accounts.iter().map(ForgeAccount::gitlab))
        .chain(known_bb_accounts.iter().map(ForgeAccount::bitbucket))
        .chain(known_az_accounts.iter().map(ForgeAccount::azure))
        .chain(known_code_accounts.iter().map(ForgeAccount::gitbutler_code))
        .collect()
}

impl ForgeAccount {
    fn github(account: &but_github::GithubAccountIdentifier) -> Self {
        let (username, account_type) = match account {
            but_github::GithubAccountIdentifier::OAuthUsername { username } => {
                (username.clone(), "OAuth")
            }
            but_github::GithubAccountIdentifier::PatUsername { username } => {
                (username.clone(), "Personal Access Token")
            }
            but_github::GithubAccountIdentifier::Enterprise { username, host } => {
                (format!("{username}@{host}"), "GitHub Enterprise")
            }
        };
        ForgeAccount {
            provider: "GitHub".to_string(),
            username,
            account_type: account_type.to_string(),
        }
    }

    fn gitlab(account: &but_gitlab::GitlabAccountIdentifier) -> Self {
        let (username, account_type) = match account {
            but_gitlab::GitlabAccountIdentifier::PatUsername { username } => {
                (username.clone(), "Personal Access Token")
            }
            but_gitlab::GitlabAccountIdentifier::SelfHosted { username, host } => {
                (format!("{username}@{host}"), "GitLab Self-Hosted")
            }
        };
        ForgeAccount {
            provider: "GitLab".to_string(),
            username,
            account_type: account_type.to_string(),
        }
    }

    fn bitbucket(account: &but_bitbucket::BitbucketAccountIdentifier) -> Self {
        let (username, account_type) = match account {
            but_bitbucket::BitbucketAccountIdentifier::ApiToken { email } => {
                (email.clone(), "API Token")
            }
        };
        ForgeAccount {
            provider: "Bitbucket".to_string(),
            username,
            account_type: account_type.to_string(),
        }
    }

    fn azure(account: &but_azure::AzureAccountIdentifier) -> Self {
        let account_type = match account {
            but_azure::AzureAccountIdentifier::Pat { .. } => "Personal Access Token",
            but_azure::AzureAccountIdentifier::GitCredentialManager { .. } => {
                "Git Credential Manager"
            }
            but_azure::AzureAccountIdentifier::AzureCli { .. } => "Azure CLI",
        };
        ForgeAccount {
            provider: "Azure DevOps".to_string(),
            username: format!("{} ({})", account.username(), account.organization()),
            account_type: account_type.to_string(),
        }
    }

    fn gitbutler_code(account: &but_gitbutler_code::GitbutlerCodeAccountIdentifier) -> Self {
        ForgeAccount {
            provider: "GitButler Code".to_string(),
            username: account.username().to_owned(),
            account_type: "Device login".to_string(),
        }
    }
}

impl From<&AccountToForget> for ForgeAccount {
    fn from(account: &AccountToForget) -> Self {
        match account {
            AccountToForget::GitHub(account) => ForgeAccount::github(account),
            AccountToForget::GitLab(account) => ForgeAccount::gitlab(account),
            AccountToForget::Bitbucket(account) => ForgeAccount::bitbucket(account),
            AccountToForget::Azure(account) => ForgeAccount::azure(account),
            AccountToForget::GitbutlerCode(account) => ForgeAccount::gitbutler_code(account),
        }
    }
}

async fn forge_auth(out: &mut OutputChannel) -> CliResult<()> {
    #[derive(Debug, Clone)]
    enum ForgeProvider {
        GitHub,
        GitLab,
        Bitbucket,
        Azure,
        #[cfg(feature = "nightly")]
        GitbutlerCode,
    }

    impl From<ForgeProvider> for String {
        fn from(provider: ForgeProvider) -> String {
            match provider {
                ForgeProvider::GitHub => "GitHub".to_string(),
                ForgeProvider::GitLab => "GitLab".to_string(),
                ForgeProvider::Bitbucket => "Bitbucket".to_string(),
                ForgeProvider::Azure => "Azure DevOps".to_string(),
                #[cfg(feature = "nightly")]
                ForgeProvider::GitbutlerCode => "GitButler Code".to_string(),
            }
        }
    }

    #[cfg_attr(
        not(feature = "nightly"),
        expect(unused_mut, reason = "only nightly adds options")
    )]
    let mut auth_options = nonempty::nonempty![
        ("GitHub", ForgeProvider::GitHub),
        ("GitLab", ForgeProvider::GitLab),
        ("Bitbucket", ForgeProvider::Bitbucket),
        ("Azure DevOps", ForgeProvider::Azure)
    ];
    #[cfg(feature = "nightly")]
    auth_options.push(("GitButler Code", ForgeProvider::GitbutlerCode));
    let selected_option = {
        let mut input = out.prepare_for_terminal_input().ok_or_else(|| {
            bad_input("Human input required - run this in a terminal").hint(
                "Ask the user to run `but config forge auth` in a terminal. If they allow it, log in with a GitHub token instead: `echo \"$GH_TOKEN\" | but config forge auth --with-token`",
            )
        })?;
        input
            .prompt_select(
                "Select a forge provider to authenticate with",
                &auth_options,
            )?
            .cloned()
            .ok_or_else(|| {
                anyhow::anyhow!("Could not determine which forge provider to authenticate with")
            })?
    };

    match selected_option {
        ForgeProvider::GitHub => github_auth(out).await?,
        ForgeProvider::GitLab => gitlab_auth(out).await?,
        ForgeProvider::Bitbucket => bitbucket_auth(out).await?,
        ForgeProvider::Azure => azure_auth(out).await?,
        #[cfg(feature = "nightly")]
        ForgeProvider::GitbutlerCode => {
            let mut inout = out
                .prepare_for_terminal_input()
                .context("Human input required - run this in a terminal")?;
            gitbutler_code_login(&mut inout).await?;
        }
    }
    Ok(())
}

/// Sign in to GitButler Code with its device login: show the page that approves the code, then
/// wait until the user has. Returns the username, with the account stored and its token in
/// Git's credential store.
#[cfg(feature = "nightly")]
pub(crate) async fn gitbutler_code_login(inout: &mut InputOutputChannel<'_>) -> Result<String> {
    use but_gitbutler_code::LoginStatus;

    let login = but_api::gitbutler_code::start_login().await?;
    writeln!(
        inout,
        "To sign in to GitButler Code, open this page and approve the code {}:\n\n    {}\n\nWaiting for you to approve it… (press Ctrl-C to cancel)",
        login.user_code, login.verification_url
    )?;
    let interval = std::time::Duration::from_secs(login.interval.max(1));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(login.expires_in);
    loop {
        tokio::time::sleep(interval).await;
        match but_api::gitbutler_code::check_login(login.device_code.clone()).await? {
            LoginStatus::Pending if std::time::Instant::now() < deadline => continue,
            LoginStatus::Pending | LoginStatus::Expired => {
                anyhow::bail!("The sign-in code expired. Run `but config forge auth` to try again.")
            }
            LoginStatus::Denied => anyhow::bail!("The sign-in was declined."),
            LoginStatus::Authorized(user) => {
                writeln!(
                    inout,
                    "Signed in to GitButler Code as {}. Pushes to it no longer ask for a password.",
                    user.username
                )?;
                return Ok(user.username);
            }
        }
    }
}

/// Store a GitHub token read from stdin as a PAT, for runs without a terminal.
async fn github_token_from_stdin(out: &mut OutputChannel) -> CliResult<()> {
    let token = std::io::read_to_string(std::io::stdin())
        .context("Could not read the GitHub token from stdin")?
        .trim()
        .to_owned();
    if token.is_empty() {
        return Err(bad_input("No token on stdin")
            .arg_name("--with-token")
            .hint(
                "Pipe a GitHub token in: `echo \"$GH_TOKEN\" | but config forge auth --with-token`",
            )
            .into());
    }

    let but_github::AuthStatusResponse { login, .. } =
        but_api::github::store_github_pat(Sensitive(token))
            .await
            .map_err(|err| err.context("Authentication failed"))?;

    if let Some(out) = out.for_human() {
        writeln!(out, "Authentication successful! Welcome, {login}.")?;
    }
    Ok(())
}

/// Authenticate with Bitbucket Cloud using an Atlassian API token.
async fn bitbucket_auth(out: &mut OutputChannel) -> Result<()> {
    use but_bitbucket::AuthStatusResponse;

    let t = theme::get();
    let mut inout = out
        .prepare_for_terminal_input()
        .context("Human input required - run this in a terminal")?;

    writeln!(
        inout,
        "Create an API token with scopes at {} (choose \"Create API token with scopes\", select Bitbucket), granting:",
        t.command_suggestion
            .paint("https://id.atlassian.com/manage-profile/security/api-tokens")
    )?;
    writeln!(
        inout,
        "  • read:user:bitbucket       sign in & identify your account"
    )?;
    writeln!(inout, "  • read:repository:bitbucket  repository metadata")?;
    writeln!(inout, "  • read:pullrequest:bitbucket   list pull requests")?;
    writeln!(
        inout,
        "  • write:pullrequest:bitbucket  create, update & merge"
    )?;
    writeln!(inout)?;

    let email = inout
        .prompt("Please enter your Atlassian account email and hit enter:")?
        .context("No email provided. Aborting authentication.")?;

    let token = inout
        .prompt_secret("Now, please enter your Bitbucket API token and hit enter:")?
        .context("No API token provided. Aborting authentication.")?;

    let AuthStatusResponse { username, .. } =
        but_api::bitbucket::store_bitbucket_api_token(email, token)
            .await
            .map_err(|err| {
                err.context(
                    "Authentication failed. If you got a 403, your token is missing the read:user:bitbucket scope.",
                )
            })?;

    writeln!(inout, "Authentication successful! Welcome, {username}.")?;
    Ok(())
}

/// Authenticate with Azure DevOps Services through Git Credential Manager, the Azure CLI,
/// or a personal access token.
async fn azure_auth(out: &mut OutputChannel) -> Result<()> {
    #[derive(Debug, Clone)]
    enum AuthMethod {
        GitCredentialManager,
        AzureCli,
        Pat,
    }

    impl From<AuthMethod> for String {
        fn from(method: AuthMethod) -> String {
            match method {
                AuthMethod::GitCredentialManager => "Git Credential Manager".to_string(),
                AuthMethod::AzureCli => "Azure CLI".to_string(),
                AuthMethod::Pat => "Personal Access Token (PAT)".to_string(),
            }
        }
    }

    let available = but_api::azure::azure_auth_methods()?;
    let mut inout = out
        .prepare_for_terminal_input()
        .context("Human input required - run this in a terminal")?;

    let mut auth_methods = Vec::new();
    if available.git_credential_manager {
        auth_methods.push((
            "Git Credential Manager (recommended)",
            AuthMethod::GitCredentialManager,
        ));
    }
    if available.azure_cli {
        auth_methods.push(("Azure CLI (reuse `az login`)", AuthMethod::AzureCli));
    }
    auth_methods.push(("Personal Access Token (PAT)", AuthMethod::Pat));
    let auth_methods =
        nonempty::NonEmpty::from_vec(auth_methods).expect("the PAT option is always there");
    let method = if auth_methods.len() == 1 {
        AuthMethod::Pat
    } else {
        inout
            .prompt_select("Select an authentication method", &auth_methods)?
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("Could not determine authentication method"))?
    };

    if matches!(method, AuthMethod::Pat) {
        let t = theme::get();
        writeln!(
            inout,
            "Create a personal access token at {} (User settings → Personal access tokens), granting:",
            t.command_suggestion
                .paint("https://dev.azure.com/<organization>/_usersSettings/tokens")
        )?;
        writeln!(
            inout,
            "  • Code (Read & write)   repositories and pull requests"
        )?;
        writeln!(inout, "  • Build (Read)          pipeline checks")?;
        writeln!(inout)?;
    }

    let organization = inout
        .prompt("Please enter your Azure DevOps organization (name or URL) and hit enter:")?
        .context("No organization provided. Aborting authentication.")?;

    let response = match method {
        AuthMethod::GitCredentialManager => {
            writeln!(
                inout,
                "Asking Git Credential Manager to sign in. It may open a sign-in window…"
            )?;
            but_api::azure::sign_in_azure_with_git_credential_manager(organization).await
        }
        AuthMethod::AzureCli => but_api::azure::sign_in_azure_with_cli(organization).await,
        AuthMethod::Pat => {
            let token = inout
                .prompt_secret("Now, please enter your personal access token and hit enter:")?
                .context("No personal access token provided. Aborting authentication.")?;
            but_api::azure::store_azure_pat(organization, token)
                .await
                .map_err(|err| {
                    err.context(
                        "Authentication failed. Check that the token belongs to this organization and has not expired.",
                    )
                })
        }
    };
    let but_azure::AuthStatusResponse {
        username,
        organization,
        ..
    } = response?;

    writeln!(
        inout,
        "Authentication successful! Welcome, {username} ({organization})."
    )?;
    Ok(())
}
async fn gitlab_auth(out: &mut OutputChannel) -> Result<()> {
    #[derive(Debug, Clone)]
    enum AuthMethod {
        Pat,
        SelfHosted,
    }

    impl From<AuthMethod> for String {
        fn from(method: AuthMethod) -> String {
            match method {
                AuthMethod::Pat => "Personal Access Token (PAT)".to_string(),
                AuthMethod::SelfHosted => "Self-Hosted GitLab".to_string(),
            }
        }
    }

    let mut input = out
        .prepare_for_terminal_input()
        .context("Human input required - run this in a terminal")?;
    let auth_methods = nonempty::nonempty![
        ("Personal Access Token (PAT)", AuthMethod::Pat),
        ("Self-Hosted GitLab", AuthMethod::SelfHosted)
    ];

    let selected_method = input
        .prompt_select("Select an authentication method", &auth_methods)?
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("Could not determine authentication method"))?;

    match selected_method {
        AuthMethod::Pat => gitlab_pat(input).await,
        AuthMethod::SelfHosted => gitlab_self_hosted(input).await,
    }
}

async fn gitlab_pat(mut inout: InputOutputChannel<'_>) -> Result<()> {
    use but_gitlab::AuthStatusResponse;

    let input = inout
        .prompt_secret("Please enter your GitLab Personal Access Token (PAT) and hit enter:")?
        .context("No PAT provided. Aborting authentication.")?;

    let AuthStatusResponse { username, .. } = but_api::gitlab::store_gitlab_pat(input)
        .await
        .map_err(|err| err.context("Authentication failed"))?;

    writeln!(inout, "Authentication successful! Welcome, {username}.")?;
    Ok(())
}

async fn gitlab_self_hosted(mut inout: InputOutputChannel<'_>) -> Result<()> {
    use but_gitlab::AuthStatusResponse;

    let base_url = inout
        .prompt("Please enter your GitLab instance URL (e.g., https://gitlab.mycompany.com) and hit enter:")?
        .context("No host provided. Aborting authentication.")?;

    let input = inout
        .prompt_secret("Now, please enter your GitLab Personal Access Token (PAT) and hit enter:")?
        .context("No PAT provided. Aborting authentication.")?;
    let AuthStatusResponse { username, .. } =
        but_api::gitlab::store_gitlab_selfhosted_pat(input, base_url)
            .await
            .map_err(|err| err.context("Authentication failed"))?;

    writeln!(inout, "Authentication successful! Welcome, {username}.")?;
    Ok(())
}

async fn github_auth(out: &mut OutputChannel) -> Result<()> {
    #[derive(Debug, Clone)]
    enum AuthMethod {
        DeviceFlow,
        Pat,
        Enterprise,
    }

    impl From<AuthMethod> for String {
        fn from(method: AuthMethod) -> String {
            match method {
                AuthMethod::DeviceFlow => "Device flow (OAuth)".to_string(),
                AuthMethod::Pat => "Personal Access Token (PAT)".to_string(),
                AuthMethod::Enterprise => "GitHub Enterprise".to_string(),
            }
        }
    }

    let mut input = out
        .prepare_for_terminal_input()
        .context("Human input required - run this in a terminal")?;
    let auth_methods = nonempty::nonempty![
        ("Device flow (OAuth)", AuthMethod::DeviceFlow),
        ("Personal Access Token (PAT)", AuthMethod::Pat),
        ("GitHub Enterprise", AuthMethod::Enterprise)
    ];

    let selected_method = input
        .prompt_select("Select an authentication method", &auth_methods)?
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("Could not determine authentication method"))?;

    match selected_method {
        AuthMethod::Pat => github_pat(input).await,
        AuthMethod::Enterprise => github_enterprise(input).await,
        AuthMethod::DeviceFlow => github_oauth(input).await,
    }
}

async fn github_pat(mut inout: InputOutputChannel<'_>) -> Result<()> {
    use but_github::AuthStatusResponse;

    let input = inout
        .prompt_secret("Please enter your GitHub Personal Access Token (PAT) and hit enter:")?
        .context("No PAT provided. Aborting authentication.")?;

    let AuthStatusResponse { login, .. } = but_api::github::store_github_pat(input)
        .await
        .map_err(|err| err.context("Authentication failed"))?;

    writeln!(inout, "Authentication successful! Welcome, {login}.")?;
    Ok(())
}

async fn github_enterprise(mut inout: InputOutputChannel<'_>) -> Result<()> {
    use but_github::AuthStatusResponse;

    let base_url = inout.prompt("Please enter your GitHub Enterprise API base URL (e.g., https://github.mycompany.com/api/v3) and hit enter:")?.context("No host provided. Aborting authentication.")?;

    let input = inout
        .prompt_secret(
            "Now, please enter your GitHub Enterprise Personal Access Token (PAT) and hit enter:",
        )?
        .context("No PAT provided. Aborting authentication.")?;
    let AuthStatusResponse { login, .. } =
        but_api::github::store_github_enterprise_pat(input, base_url)
            .await
            .map_err(|err| err.context("Authentication failed"))?;

    writeln!(inout, "Authentication successful! Welcome, {login}.")?;
    Ok(())
}

/// Authenticate with GitHub using the device OAuth flow
async fn github_oauth(mut inout: InputOutputChannel<'_>) -> Result<()> {
    let code = but_api::github::init_github_device_oauth().await?;
    writeln!(
        inout,
        "Device authorization initiated. Please visit the following URL and enter the code:\n\nhttps://github.com/login/device\n\nCode: {}\n\n",
        code.user_code
    )?;

    if inout.confirm_no_default(
        "After completing authorization in your browser, press 'y' to continue.",
    )? != ConfirmOrEmpty::Yes
    {
        anyhow::bail!("Authorization process aborted by user.")
    }

    let status = but_api::github::check_github_auth_status(code.device_code)
        .await
        .map_err(|err| err.context("Authentication failed"))?;

    writeln!(
        inout,
        "Authentication successful! Welcome, {}.",
        status.login
    )?;

    Ok(())
}

async fn check_github_accounts(
    known_gh_accounts: &[but_github::GithubAccountIdentifier],
) -> ForgeAccountsSection {
    let mut accounts = Vec::new();
    for account in known_gh_accounts {
        let status = match but_api::github::check_github_credentials(account.clone()).await {
            Ok(but_github::CredentialCheckResult::Valid) => CredentialStatus::Valid,
            Ok(but_github::CredentialCheckResult::Invalid) => CredentialStatus::Invalid,
            Ok(but_github::CredentialCheckResult::NoCredentials) => CredentialStatus::NoCredentials,
            Err(err) => CredentialStatus::Unknown(format!("{err:#}")),
        };
        accounts.push((account.to_string(), status));
    }
    ForgeAccountsSection {
        forge: "GitHub",
        accounts,
    }
}

async fn check_gitlab_accounts(
    known_gl_accounts: &[but_gitlab::GitlabAccountIdentifier],
) -> ForgeAccountsSection {
    let mut accounts = Vec::new();
    for account in known_gl_accounts {
        let status = match but_api::gitlab::check_gitlab_credentials(account.clone()).await {
            Ok(but_gitlab::CredentialCheckResult::Valid) => CredentialStatus::Valid,
            Ok(but_gitlab::CredentialCheckResult::Invalid) => CredentialStatus::Invalid,
            Ok(but_gitlab::CredentialCheckResult::NoCredentials) => CredentialStatus::NoCredentials,
            Err(err) => CredentialStatus::Unknown(format!("{err:#}")),
        };
        accounts.push((account.to_string(), status));
    }
    ForgeAccountsSection {
        forge: "GitLab",
        accounts,
    }
}

async fn check_bitbucket_accounts(
    known_bb_accounts: &[but_bitbucket::BitbucketAccountIdentifier],
) -> ForgeAccountsSection {
    let mut accounts = Vec::new();
    for account in known_bb_accounts {
        let status = match but_api::bitbucket::check_bitbucket_credentials(account.clone()).await {
            Ok(but_bitbucket::CredentialCheckResult::Valid) => CredentialStatus::Valid,
            Ok(but_bitbucket::CredentialCheckResult::Invalid) => CredentialStatus::Invalid,
            Ok(but_bitbucket::CredentialCheckResult::NoCredentials) => {
                CredentialStatus::NoCredentials
            }
            Err(err) => CredentialStatus::Unknown(format!("{err:#}")),
        };
        accounts.push((account.to_string(), status));
    }
    ForgeAccountsSection {
        forge: "Bitbucket",
        accounts,
    }
}

async fn check_azure_accounts(
    known_az_accounts: &[but_azure::AzureAccountIdentifier],
) -> ForgeAccountsSection {
    let mut accounts = Vec::new();
    for account in known_az_accounts {
        let status = match but_api::azure::check_azure_credentials(account.clone()).await {
            Ok(but_azure::CredentialCheckResult::Valid) => CredentialStatus::Valid,
            Ok(but_azure::CredentialCheckResult::Invalid) => CredentialStatus::Invalid,
            Ok(but_azure::CredentialCheckResult::NoCredentials) => CredentialStatus::NoCredentials,
            Err(err) => CredentialStatus::Unknown(format!("{err:#}")),
        };
        accounts.push((account.to_string(), status));
    }
    ForgeAccountsSection {
        forge: "Azure DevOps",
        accounts,
    }
}

async fn check_gitbutler_code_accounts(
    known_accounts: &[but_gitbutler_code::GitbutlerCodeAccountIdentifier],
) -> ForgeAccountsSection {
    let mut accounts = Vec::new();
    for account in known_accounts {
        let status = match but_api::gitbutler_code::check_credentials(account.clone()).await {
            Ok(but_gitbutler_code::CredentialCheckResult::Valid) => CredentialStatus::Valid,
            Ok(but_gitbutler_code::CredentialCheckResult::Invalid) => CredentialStatus::Invalid,
            Ok(but_gitbutler_code::CredentialCheckResult::NoCredentials) => {
                CredentialStatus::NoCredentials
            }
            Err(err) => CredentialStatus::Unknown(format!("{err:#}")),
        };
        accounts.push((account.to_string(), status));
    }
    ForgeAccountsSection {
        forge: "GitButler Code",
        accounts,
    }
}

#[derive(Debug, Clone)]
pub(crate) enum AccountToForget {
    GitHub(but_github::GithubAccountIdentifier),
    GitLab(but_gitlab::GitlabAccountIdentifier),
    Bitbucket(but_bitbucket::BitbucketAccountIdentifier),
    Azure(but_azure::AzureAccountIdentifier),
    GitbutlerCode(but_gitbutler_code::GitbutlerCodeAccountIdentifier),
}

impl Display for AccountToForget {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AccountToForget::GitHub(account) => write!(f, "GitHub account '{account}'"),
            AccountToForget::GitLab(account) => write!(f, "GitLab account '{account}'"),
            AccountToForget::Bitbucket(account) => write!(f, "Bitbucket account '{account}'"),
            AccountToForget::Azure(account) => write!(f, "Azure DevOps account '{account}'"),
            AccountToForget::GitbutlerCode(account) => {
                write!(f, "GitButler Code account '{account}'")
            }
        }
    }
}

fn forget_account(account: &AccountToForget) -> Result<()> {
    match account {
        AccountToForget::GitHub(gh_account) => {
            but_api::github::forget_github_account(gh_account.clone())
        }
        AccountToForget::GitLab(gl_account) => {
            but_api::gitlab::forget_gitlab_account(gl_account.clone())
        }
        AccountToForget::Bitbucket(bb_account) => {
            but_api::bitbucket::forget_bitbucket_account(bb_account.clone())
        }
        AccountToForget::Azure(az_account) => {
            but_api::azure::forget_azure_account(az_account.clone())
        }
        AccountToForget::GitbutlerCode(account) => {
            but_api::gitbutler_code::forget_account(account.clone())
        }
    }
}

async fn forge_forget(username: Option<String>, out: &mut OutputChannel) -> CliResult<()> {
    let known_gh_accounts = but_api::github::list_known_github_accounts()?;
    let known_gl_accounts = but_api::gitlab::list_known_gitlab_accounts()?;
    let known_bb_accounts = but_api::bitbucket::list_known_bitbucket_accounts()?;

    // Gather all potential accounts to delete based on the provided username (or all if no username provided)
    let mut accounts_to_delete: Vec<AccountToForget> = Vec::new();

    for account in known_gh_accounts {
        if username.as_ref().is_none_or(|u| account.username() == u) {
            accounts_to_delete.push(AccountToForget::GitHub(account.clone()));
        }
    }

    for account in known_gl_accounts {
        if username.as_ref().is_none_or(|u| account.username() == u) {
            accounts_to_delete.push(AccountToForget::GitLab(account.clone()));
        }
    }

    for account in known_bb_accounts {
        if username.as_ref().is_none_or(|u| account.email() == u) {
            accounts_to_delete.push(AccountToForget::Bitbucket(account.clone()));
        }
    }

    for account in but_api::azure::list_known_azure_accounts()? {
        if username.as_ref().is_none_or(|u| account.username() == u) {
            accounts_to_delete.push(AccountToForget::Azure(account));
        }
    }

    for account in but_api::gitbutler_code::list_known_accounts()? {
        if username.as_ref().is_none_or(|u| account.username() == u) {
            accounts_to_delete.push(AccountToForget::GitbutlerCode(account));
        }
    }

    let outcome = match accounts_to_delete.as_slice() {
        [] => ForgetOutcome::NoMatch { username },
        [single_account] => {
            forget_account(single_account)?;
            ForgetOutcome::Forgot(accounts_to_delete)
        }
        _ => {
            let Some(mut input) = out.prepare_for_terminal_input() else {
                return Err(
                    anyhow::anyhow!("Username ambiguous, got {accounts_to_delete:?}").into(),
                );
            };
            let account_options = accounts_to_delete
                .into_iter()
                .map(|account| (account.to_string(), account))
                .collect::<Vec<_>>();
            let account_options = nonempty::NonEmpty::from_vec(account_options)
                .context("No accounts available to forget")?;

            let selected_accounts = input
                .prompt_multi_select(
                    "Which of the following accounts do you want to forget?",
                    &account_options,
                )?
                .ok_or_else(|| anyhow::anyhow!("Could not determine which accounts to delete"))?;

            if selected_accounts.is_empty() {
                ForgetOutcome::NoneSelected
            } else {
                for account in &selected_accounts {
                    forget_account(account)?;
                }
                ForgetOutcome::Forgot(selected_accounts.into_iter().cloned().collect())
            }
        }
    };
    out.print_cli_output(outcome)
}

#[must_use]
pub(crate) enum ForgetOutcome {
    /// No known account matched `username`, or there are no accounts if it's `None`.
    NoMatch {
        username: Option<String>,
    },
    /// Several accounts matched, and the user picked none of them.
    NoneSelected,
    Forgot(Vec<AccountToForget>),
}

impl CliOutputHuman for ForgetOutcome {
    fn on_human(
        self,
        out: &mut dyn WriteWithUtils,
        _agent: bool,
        _t: &'static Theme,
    ) -> Result<()> {
        match self {
            ForgetOutcome::NoMatch { username: None } => {}
            ForgetOutcome::NoMatch {
                username: Some(username),
            } => writeln!(out, "No known forge account matching '{username}'")?,
            ForgetOutcome::NoneSelected => writeln!(out, "No accounts were selected to forget.")?,
            ForgetOutcome::Forgot(accounts) => {
                for account in accounts {
                    writeln!(out, "Forgot forge account '{account}'")?;
                }
            }
        }
        Ok(())
    }
}

/// The output of `but config forge forget --json`.
#[derive(Serialize, schemars::JsonSchema)]
pub(crate) struct ForgetJson {
    /// The accounts that were forgotten, empty when none matched or none were picked.
    forgotten: Vec<ForgeAccount>,
}

impl CliOutput for ForgetOutcome {
    type Json = ForgetJson;

    fn on_json(self) -> ForgetJson {
        let forgotten: Vec<ForgeAccount> = match self {
            ForgetOutcome::NoMatch { .. } | ForgetOutcome::NoneSelected => Vec::new(),
            ForgetOutcome::Forgot(accounts) => accounts.iter().map(ForgeAccount::from).collect(),
        };
        ForgetJson { forgotten }
    }
}

fn ai_config_with_repo(
    ctx: &mut Context,
    out: &mut OutputChannel,
    cmd: Option<AiSubcommand>,
    local: bool,
    global: bool,
) -> CliResult<()> {
    let repo = ctx.repo.get()?;
    ai_config_inner(Some(&*repo), out, cmd, local, global)
}

fn ai_config_inner(
    repo: Option<&gix::Repository>,
    out: &mut OutputChannel,
    cmd: Option<AiSubcommand>,
    local: bool,
    global: bool,
) -> CliResult<()> {
    let scope = AiScope::from_flags(local, global)?;

    match cmd {
        None => {
            if out.can_prompt() {
                return Ok(ai_config_interactive(repo, out, scope)?);
            }
            out.print_cli_output(show_ai_config(repo, scope)?)
        }
        Some(cmd) => out.print_cli_output(ai_config_non_interactive(repo, scope, cmd)?),
    }
}

fn show_ai_config(repo: Option<&gix::Repository>, scope: AiScope) -> Result<AiConfigOutcome> {
    let info = get_ai_config_info(repo, scope)?;
    Ok(AiConfigOutcome::Show {
        info: Box::new(info),
        scope,
    })
}

#[must_use]
pub(crate) enum AiConfigOutcome {
    Show {
        info: Box<AiConfigInfo>,
        scope: AiScope,
    },
    Set {
        provider: LLMProviderKind,
        scope: AiScope,
    },
}

impl CliOutputHuman for AiConfigOutcome {
    fn on_human(self, out: &mut dyn WriteWithUtils, _agent: bool, t: &'static Theme) -> Result<()> {
        match self {
            AiConfigOutcome::Show { info, scope } => {
                writeln!(
                    out,
                    "{} ({})",
                    t.important.paint("AI Configuration"),
                    t.hint.paint(scope.as_str())
                )?;
                writeln!(out)?;
                writeln!(
                    out,
                    "  {}: {}",
                    t.hint.paint("Provider"),
                    info.provider
                        .as_deref()
                        .map(|provider| t.config_value.paint(provider))
                        .unwrap_or_else(|| t.error.paint("(not set)"))
                )?;
                writeln!(
                    out,
                    "  {}: {}",
                    t.hint.paint("OpenAI key option"),
                    t.config_value
                        .paint(info.openai_key_option.as_deref().unwrap_or("(not set)"))
                )?;
                writeln!(
                    out,
                    "  {}: {}",
                    t.hint.paint("OpenAI model"),
                    t.config_value
                        .paint(info.openai_model.as_deref().unwrap_or("(not set)"))
                )?;
                writeln!(
                    out,
                    "  {}: {}",
                    t.hint.paint("OpenAI endpoint"),
                    t.config_value
                        .paint(info.openai_endpoint.as_deref().unwrap_or("(not set)"))
                )?;
                writeln!(
                    out,
                    "  {}: {}",
                    t.hint.paint("Anthropic key option"),
                    t.config_value
                        .paint(info.anthropic_key_option.as_deref().unwrap_or("(not set)"))
                )?;
                writeln!(
                    out,
                    "  {}: {}",
                    t.hint.paint("Anthropic model"),
                    t.config_value
                        .paint(info.anthropic_model.as_deref().unwrap_or("(not set)"))
                )?;
                writeln!(
                    out,
                    "  {}: {}",
                    t.hint.paint("Ollama endpoint"),
                    t.config_value
                        .paint(info.ollama_endpoint.as_deref().unwrap_or("(not set)"))
                )?;
                writeln!(
                    out,
                    "  {}: {}",
                    t.hint.paint("Ollama model"),
                    t.config_value
                        .paint(info.ollama_model.as_deref().unwrap_or("(not set)"))
                )?;
                writeln!(
                    out,
                    "  {}: {}",
                    t.hint.paint("LM Studio endpoint"),
                    t.config_value
                        .paint(info.lmstudio_endpoint.as_deref().unwrap_or("(not set)"))
                )?;
                writeln!(
                    out,
                    "  {}: {}",
                    t.hint.paint("LM Studio model"),
                    t.config_value
                        .paint(info.lmstudio_model.as_deref().unwrap_or("(not set)"))
                )?;
            }
            AiConfigOutcome::Set { provider, scope } => {
                writeln!(
                    out,
                    "{} AI provider set to {} ({})",
                    t.sym().success,
                    t.config_value.paint(provider.display_name()),
                    t.hint.paint(scope.as_str())
                )?;
            }
        }
        Ok(())
    }
}

/// The output of `but config ai --json`.
#[derive(Serialize, schemars::JsonSchema)]
#[serde(untagged)]
pub(crate) enum AiConfigJson {
    /// The AI settings, when showing them.
    Show(Box<AiConfigInfo>),
    /// The provider a `but config ai <provider>` command configured.
    Set {
        /// The provider as Git config stores it, as `openai` or `ollama`.
        provider: &'static str,
        scope: ConfigScopeJson,
    },
}

impl CliOutput for AiConfigOutcome {
    type Json = AiConfigJson;

    fn on_json(self) -> AiConfigJson {
        match self {
            AiConfigOutcome::Show { info, scope: _ } => AiConfigJson::Show(info),
            AiConfigOutcome::Set { provider, scope } => AiConfigJson::Set {
                provider: provider.as_git_config_value(),
                scope: scope.into(),
            },
        }
    }
}

fn ai_config_non_interactive(
    repo: Option<&gix::Repository>,
    scope: AiScope,
    cmd: AiSubcommand,
) -> Result<AiConfigOutcome> {
    let provider = match cmd {
        AiSubcommand::Show => return show_ai_config(repo, scope),
        AiSubcommand::Openai {
            key_option,
            model,
            endpoint,
            api_key,
            api_key_env,
        } => {
            let selected_key_option = key_option.unwrap_or(AiKeyOption::ButlerApi);
            let secret = resolve_secret_input(api_key, api_key_env)?;
            require_non_interactive_secret_if_byok(selected_key_option, secret.as_ref(), "OpenAI")?;
            apply_openai_config(repo, scope, selected_key_option, model, endpoint, secret)?;
            LLMProviderKind::OpenAi
        }
        AiSubcommand::Anthropic {
            key_option,
            model,
            api_key,
            api_key_env,
        } => {
            let selected_key_option = key_option.unwrap_or(AiKeyOption::ButlerApi);
            let secret = resolve_secret_input(api_key, api_key_env)?;
            require_non_interactive_secret_if_byok(
                selected_key_option,
                secret.as_ref(),
                "Anthropic",
            )?;
            apply_anthropic_config(repo, scope, selected_key_option, model, secret)?;
            LLMProviderKind::Anthropic
        }
        AiSubcommand::Ollama { endpoint, model } => {
            apply_ollama_config(repo, scope, endpoint, model)?;
            LLMProviderKind::Ollama
        }
        AiSubcommand::Lmstudio { endpoint, model } => {
            apply_lmstudio_config(repo, scope, endpoint, model)?;
            LLMProviderKind::LMStudio
        }
        AiSubcommand::Openrouter {
            model,
            api_key,
            api_key_env,
        } => {
            let secret = resolve_secret_input(api_key, api_key_env)?;
            apply_openrouter_config(repo, scope, model, secret)?;
            LLMProviderKind::OpenRouter
        }
    };

    Ok(AiConfigOutcome::Set { provider, scope })
}

fn ai_config_interactive(
    repo: Option<&gix::Repository>,
    out: &mut OutputChannel,
    scope: AiScope,
) -> Result<()> {
    let t = theme::get();

    let mut inout = out
        .prepare_for_terminal_input()
        .context("Human input required - run this in a terminal")?;

    let providers = nonempty::nonempty![
        ("OpenAI", LLMProviderKind::OpenAi),
        ("Anthropic", LLMProviderKind::Anthropic),
        ("Ollama", LLMProviderKind::Ollama),
        ("LM Studio", LLMProviderKind::LMStudio),
        ("OpenRouter", LLMProviderKind::OpenRouter)
    ];
    let provider = inout
        .prompt_select("Select an AI provider", &providers)?
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("Could not determine selected AI provider"))?;

    match provider {
        LLMProviderKind::OpenAi => {
            let key_options = nonempty::nonempty![
                ("Use GitButler API", AiKeyOption::ButlerApi),
                ("Bring your own key", AiKeyOption::BringYourOwn)
            ];
            let key_option = inout
                .prompt_select("Select OpenAI credential source", &key_options)?
                .copied()
                .ok_or_else(|| anyhow::anyhow!("Could not determine OpenAI credential source"))?;

            let model = inout.prompt("Preferred OpenAI model (leave empty for default):")?;
            let endpoint = inout.prompt("Custom endpoint URL (optional):")?;

            let secret = if matches!(key_option, AiKeyOption::BringYourOwn) {
                Some(
                    inout
                        .prompt_secret("Enter OpenAI API key:")?
                        .context("No API key provided. Aborting configuration.")?,
                )
            } else {
                None
            };

            apply_openai_config(repo, scope, key_option, model, endpoint, secret)?;
        }
        LLMProviderKind::Anthropic => {
            let key_options = nonempty::nonempty![
                ("Use GitButler API", AiKeyOption::ButlerApi),
                ("Bring your own key", AiKeyOption::BringYourOwn)
            ];
            let key_option = inout
                .prompt_select("Select Anthropic credential source", &key_options)?
                .copied()
                .ok_or_else(|| {
                    anyhow::anyhow!("Could not determine Anthropic credential source")
                })?;

            let model = inout.prompt("Preferred Anthropic model (leave empty for default):")?;
            let secret = if matches!(key_option, AiKeyOption::BringYourOwn) {
                Some(
                    inout
                        .prompt_secret("Enter Anthropic API key:")?
                        .context("No API key provided. Aborting configuration.")?,
                )
            } else {
                None
            };

            apply_anthropic_config(repo, scope, key_option, model, secret)?;
        }
        LLMProviderKind::Ollama => {
            let endpoint = inout.prompt("Ollama endpoint host:port (optional):")?;
            let model = inout.prompt("Preferred Ollama model (optional):")?;
            apply_ollama_config(repo, scope, endpoint, model)?;
        }
        LLMProviderKind::LMStudio => {
            let endpoint = inout.prompt("LM Studio endpoint URL (optional):")?;
            let model = inout.prompt("Preferred LM Studio model (optional):")?;
            apply_lmstudio_config(repo, scope, endpoint, model)?;
        }
        LLMProviderKind::OpenRouter => {
            let model = inout.prompt("Preferred OpenRouter model (e.g. openai/gpt-4.1-mini):")?;
            let secret = Some(
                inout
                    .prompt_secret("Enter OpenRouter API key:")?
                    .context("No API key provided. Aborting configuration.")?,
            );
            apply_openrouter_config(repo, scope, model, secret)?;
        }
    }

    writeln!(
        inout,
        "{} AI provider set to {} ({})",
        t.sym().success,
        t.config_value.paint(provider.display_name()),
        t.hint.paint(scope.as_str())
    )?;
    Ok(())
}

fn resolve_secret_input(
    api_key: Option<String>,
    api_key_env: Option<String>,
) -> Result<Option<Sensitive<String>>> {
    if api_key.is_some() && api_key_env.is_some() {
        anyhow::bail!("Pass either --api-key or --api-key-env, not both")
    }

    if let Some(value) = api_key {
        return Ok(Some(Sensitive(value)));
    }

    if let Some(env_name) = api_key_env {
        let value = std::env::var(&env_name)
            .with_context(|| format!("Environment variable '{env_name}' is not set"))?;
        return Ok(Some(Sensitive(value)));
    }

    Ok(None)
}

fn require_non_interactive_secret_if_byok(
    key_option: AiKeyOption,
    secret: Option<&Sensitive<String>>,
    provider: &str,
) -> Result<()> {
    if matches!(key_option, AiKeyOption::BringYourOwn) && secret.is_none() {
        anyhow::bail!(
            "{provider} with --key-option bring-your-own requires --api-key or --api-key-env"
        );
    }
    Ok(())
}

fn maybe_set_secret(handle: &str, secret_value: Option<Sensitive<String>>) -> Result<()> {
    if let Some(secret_value) = secret_value {
        secret::persist(handle, &secret_value, secret::Namespace::Global)?;
    }
    Ok(())
}

fn edit_ai_git_config(
    repo: Option<&gix::Repository>,
    scope: AiScope,
    edit: impl FnOnce(&mut gix::config::File) -> Result<()>,
) -> Result<()> {
    match scope {
        AiScope::Global => {
            but_core::git_config::edit_config(None, gix::config::Source::User, edit)?;
            Ok(())
        }
        AiScope::Local => {
            let repo = repo.context("Local AI configuration requires a git repository")?;
            edit_git_config(Some(repo), false.into(), edit)?;
            Ok(())
        }
    }
}

fn apply_openai_config(
    repo: Option<&gix::Repository>,
    scope: AiScope,
    key_option: AiKeyOption,
    model: Option<String>,
    endpoint: Option<String>,
    api_key: Option<Sensitive<String>>,
) -> Result<()> {
    edit_ai_git_config(repo, scope, |config| {
        apply_openai_configuration(
            config,
            key_option.into(),
            model.as_deref(),
            endpoint.as_deref(),
        )
    })?;

    if matches!(key_option, AiKeyOption::BringYourOwn) {
        maybe_set_secret(AI_OPENAI_SECRET_HANDLE, api_key)?;
    }
    Ok(())
}

fn apply_anthropic_config(
    repo: Option<&gix::Repository>,
    scope: AiScope,
    key_option: AiKeyOption,
    model: Option<String>,
    api_key: Option<Sensitive<String>>,
) -> Result<()> {
    edit_ai_git_config(repo, scope, |config| {
        apply_anthropic_configuration(config, key_option.into(), model.as_deref())
    })?;

    if matches!(key_option, AiKeyOption::BringYourOwn) {
        maybe_set_secret(AI_ANTHROPIC_SECRET_HANDLE, api_key)?;
    }
    Ok(())
}

fn apply_ollama_config(
    repo: Option<&gix::Repository>,
    scope: AiScope,
    endpoint: Option<String>,
    model: Option<String>,
) -> Result<()> {
    edit_ai_git_config(repo, scope, |config| {
        apply_ollama_configuration(config, endpoint.as_deref(), model.as_deref())
    })
}

fn apply_lmstudio_config(
    repo: Option<&gix::Repository>,
    scope: AiScope,
    endpoint: Option<String>,
    model: Option<String>,
) -> Result<()> {
    edit_ai_git_config(repo, scope, |config| {
        apply_lmstudio_configuration(config, endpoint.as_deref(), model.as_deref())
    })
}

fn apply_openrouter_config(
    repo: Option<&gix::Repository>,
    scope: AiScope,
    model: Option<String>,
    secret: Option<Sensitive<String>>,
) -> Result<()> {
    edit_ai_git_config(repo, scope, |config| {
        apply_openrouter_configuration(config, model.as_deref())
    })?;
    if let Some(key) = secret {
        secret::persist(AI_OPENROUTER_SECRET_HANDLE, &key, secret::Namespace::Global)?;
    }
    Ok(())
}

fn get_ai_config_info(repo: Option<&gix::Repository>, scope: AiScope) -> Result<AiConfigInfo> {
    match scope {
        AiScope::Global => {
            let file = gix::config(None, &gix::open::Options::default())?;
            Ok(AiConfigInfo::from_git_config(&file))
        }
        AiScope::Local => {
            let repo = repo.context("Local AI configuration requires a git repository")?;
            let config = repo.config_snapshot();
            Ok(AiConfigInfo::from_git_config(&config))
        }
    }
}

async fn target_config(
    ctx: &mut Context,
    out: &mut OutputChannel,
    branch: Option<String>,
    push_remote: Option<String>,
) -> CliResult<()> {
    let outcome = match branch {
        None => match read_target(ctx)? {
            Some(target) => TargetOutcome::Shown(target),
            None => TargetOutcome::Unset,
        },
        Some(new_branch) => {
            set_target(ctx, &new_branch, push_remote)?;
            let target = read_target(ctx)
                .and_then(|target| target.context("The project has no target branch"))
                .with_context(|| {
                    format!("Set the target branch to '{new_branch}', but couldn't read it back")
                })?;
            TargetOutcome::Changed(target)
        }
    };
    out.print_cli_output(outcome)
}

/// The project's target branch, or `None` if it has none.
fn read_target(ctx: &Context) -> Result<Option<Target>> {
    let Some(target_ref) = ctx.project_meta()?.target_ref else {
        return Ok(None);
    };
    let guard = ctx.shared_worktree_access();
    let base_branch =
        gitbutler_branch_actions::base::get_base_branch_data(ctx, guard.read_permission())
            .with_context(|| {
                format!(
                    "Failed to read the target branch '{}'",
                    target_ref.shorten()
                )
            })?;
    Ok(Some(Target {
        branch_name: base_branch.branch_name,
        remote_url: base_branch.remote_url,
        base_sha: base_branch.base_sha.to_string(),
    }))
}

/// Make `branch` the target, as `but config target <branch>` does: a local branch, or a
/// remote-tracking one, whose local tracking branch is created when no branch has its name.
/// `push_remote` names the remote branches are pushed to when it's set.
pub(crate) fn set_target(
    ctx: &mut Context,
    branch: &str,
    push_remote: Option<String>,
) -> CliResult<()> {
    if let Some(push_remote) = push_remote.as_deref() {
        ctx.repo
            .get()?
            .find_remote(push_remote)
            .with_context(|| format!("Failed to find push remote '{push_remote}'"))?;
    }

    let mut guard = ctx.exclusive_worktree_access();
    let (target_ref, created) = {
        let repo = ctx.repo.get()?;
        let ref_name: gix::refs::FullName = if branch.starts_with("refs/") {
            branch.try_into().context("Invalid target branch name")?
        } else {
            let local_ref: gix::refs::FullName = format!("refs/heads/{branch}")
                .try_into()
                .context("Invalid target branch name")?;
            if repo.try_find_reference(local_ref.as_ref())?.is_some() {
                local_ref
            } else {
                format!("refs/remotes/{branch}")
                    .try_into()
                    .context("Invalid target branch name")?
            }
        };
        if ref_name.category() == Some(gix::refs::Category::RemoteBranch) {
            repo.try_find_reference(ref_name.as_ref())?
                .with_context(|| format!("Target branch '{branch}' not found"))?;
        }
        match but_core::ref_metadata::resolve_local_target(ref_name.as_ref(), &repo) {
            Ok(target_ref) => (target_ref, false),
            // The remote name is shorthand for the local branch tracking it, not a stored
            // legacy target, so the error describes the input rather than a migration.
            Err(err) => {
                if let Some(unresolved) = err.downcast_ref::<UnresolvedLegacyTargetRefError>()
                    && unresolved.reason == UnresolvedLegacyTargetReason::NoTrackingBranch
                {
                    // The branch is left out of the undo timeline, as setting the target is:
                    // a snapshot needs a target to read, and there is often none yet.
                    match create_branch_to_track(&repo, ref_name.as_ref())? {
                        Some(target_ref) => (target_ref, true),
                        None => {
                            let target_ref = ref_name.shorten();
                            return Err(bad_input(format!("No local branch tracks {target_ref}"))
                                .hint(track_remote_target_hint(unresolved))
                                .into());
                        }
                    }
                } else {
                    return Err(err.into());
                }
            }
        }
    };
    if created {
        // Setting the target makes a branch without an upstream track the default remote,
        // so it must see the upstream the new branch got, which the cached repository
        // reads only once reloaded.
        ctx.reload_repo_and_invalidate_workspace(guard.write_permission())?;
    }
    // Setting the target takes the lock itself.
    drop(guard);
    but_api::workspace::set_target_ref_and_init_project(
        ctx,
        target_ref.as_local_full_name_ref(),
        push_remote,
    )?;
    Ok(())
}

/// A project's target branch, as `but config target` shows it.
pub(crate) struct Target {
    branch_name: String,
    remote_url: Option<String>,
    base_sha: String,
}

/// What `but config target` shows or changed.
#[must_use]
pub(crate) enum TargetOutcome {
    /// The project has no target branch.
    Unset,
    /// The current target branch.
    Shown(Target),
    /// The target branch was changed to this one.
    Changed(Target),
}

impl CliOutputHuman for TargetOutcome {
    fn on_human(self, out: &mut dyn WriteWithUtils, _agent: bool, t: &'static Theme) -> Result<()> {
        let Target {
            branch_name,
            remote_url,
            base_sha,
        } = match self {
            TargetOutcome::Unset => {
                writeln!(
                    out,
                    "No target branch is set. Set one with {}",
                    t.command_suggestion
                        .paint("but config target <branch_name>")
                )?;
                return Ok(());
            }
            TargetOutcome::Changed(Target { branch_name, .. }) => {
                writeln!(
                    out,
                    "{} Changed target branch to '{}'",
                    t.sym().success,
                    t.config_value.paint(&branch_name)
                )?;
                return Ok(());
            }
            TargetOutcome::Shown(target) => target,
        };
        writeln!(out, "{}", t.hint.paint("Used to determine common base to calculate commits unique to each branch (not yet integrated)\n"))?;
        writeln!(out, "{}:", t.important.paint("Target Branch"))?;
        writeln!(out, "\n  {}", t.config_value.paint(&branch_name))?;
        writeln!(out)?;
        if let Some(remote_url) = &remote_url {
            writeln!(out, "  {}: {}", t.hint.paint("Remote"), remote_url)?;
        }
        writeln!(out, "  {}:    {}", t.hint.paint("SHA"), base_sha)?;
        writeln!(
            out,
            "\n{}",
            t.hint.paint(
                "New commits on the remote arrive via `but pull` — the target setting is not what makes the workspace current."
            )
        )?;
        writeln!(
            out,
            "{}:",
            t.hint
                .paint("To point the workspace at a different branch entirely")
        )?;
        writeln!(
            out,
            "  {}",
            t.command_suggestion
                .paint("but config target <branch_name>")
        )?;
        Ok(())
    }
}

/// The output of `but config target --json`.
#[derive(Serialize, schemars::JsonSchema)]
#[serde(untagged)]
pub(crate) enum TargetJson {
    /// The project has no target branch.
    Unset {
        /// Always null.
        branch: (),
    },
    /// The target branch, shown or just set.
    Target {
        /// The target branch's name, as `origin/main`.
        branch: String,
        /// The URL of the target branch's remote.
        remote_url: Option<String>,
        /// The full hash of the commit the workspace is based on.
        sha: String,
    },
}

impl CliOutput for TargetOutcome {
    type Json = TargetJson;

    fn on_json(self) -> TargetJson {
        match self {
            TargetOutcome::Unset => TargetJson::Unset { branch: () },
            TargetOutcome::Shown(Target {
                branch_name,
                remote_url,
                base_sha,
            })
            | TargetOutcome::Changed(Target {
                branch_name,
                remote_url,
                base_sha,
            }) => TargetJson::Target {
                branch: branch_name,
                remote_url,
                sha: base_sha,
            },
        }
    }
}

/// Create the local branch named as the remote-tracking `target`, like main for origin/main, to
/// track it as `git switch main` does. `None` if a branch has that name already, `target` is
/// symbolic like origin/HEAD, or no single remote fetches into `target` to name one.
fn create_branch_to_track(
    repo: &gix::Repository,
    target: &gix::refs::FullNameRef,
) -> Result<Option<LocalRefName>> {
    if matches!(
        repo.find_reference(target)?.target(),
        gix::refs::TargetRef::Symbolic(_)
    ) {
        return Ok(None);
    }
    let Ok(Some((local, _remote))) = repo.upstream_branch_and_remote_for_tracking_branch(target)
    else {
        return Ok(None);
    };
    if repo.try_find_reference(local.as_ref())?.is_some() {
        return Ok(None);
    }
    let local = but_workspace::branch::local_tracking_branch(repo, target)?;
    Ok(Some(LocalRefName::new(local)?))
}

fn push_remote_config(ctx: &mut Context, remote: Option<String>) -> Result<PushRemoteOutcome> {
    let outcome = match remote {
        None => {
            let repo = ctx.repo.get()?;
            let project_meta = ctx.project_meta()?;
            PushRemoteOutcome::Show {
                explicitly_configured: project_meta.push_remote.is_some(),
                push_remote: project_meta.push_remote_name(&repo)?,
            }
        }
        Some(remote) => {
            but_api::workspace::set_push_remote(ctx, remote.clone())?;
            PushRemoteOutcome::Set(remote)
        }
    };
    Ok(outcome)
}

#[must_use]
pub(crate) enum PushRemoteOutcome {
    Show {
        push_remote: String,
        /// Whether the push remote is set rather than inherited from the target.
        explicitly_configured: bool,
    },
    Set(String),
}

impl CliOutputHuman for PushRemoteOutcome {
    fn on_human(self, out: &mut dyn WriteWithUtils, _agent: bool, t: &'static Theme) -> Result<()> {
        match self {
            PushRemoteOutcome::Show {
                push_remote,
                explicitly_configured,
            } => {
                writeln!(out, "\n{}:", t.important.paint("Push Remote"))?;
                writeln!(out)?;
                write!(out, "  {}", t.config_value.paint(&push_remote))?;
                if !explicitly_configured {
                    write!(out, " {}", t.hint.paint("(inherited from target)"))?;
                }
                writeln!(out)?;
            }
            PushRemoteOutcome::Set(remote) => {
                writeln!(
                    out,
                    "{} Push remote set to '{}'",
                    t.sym().success,
                    t.config_value.paint(&remote)
                )?;
            }
        }
        Ok(())
    }
}

/// The output of `but config push-remote --json`.
#[derive(Serialize, schemars::JsonSchema)]
#[serde(untagged)]
pub(crate) enum PushRemoteJson {
    /// The push remote, when showing it.
    Show {
        /// The name of the remote branches are pushed to.
        push_remote: String,
        /// Whether the push remote is set rather than inherited from the target.
        explicit: bool,
    },
    /// The push remote that was set.
    Set {
        /// The name of the remote branches are pushed to.
        push_remote: String,
    },
}

impl CliOutput for PushRemoteOutcome {
    type Json = PushRemoteJson;

    fn on_json(self) -> PushRemoteJson {
        match self {
            PushRemoteOutcome::Show {
                push_remote,
                explicitly_configured,
            } => PushRemoteJson::Show {
                push_remote,
                explicit: explicitly_configured,
            },
            PushRemoteOutcome::Set(remote) => PushRemoteJson::Set {
                push_remote: remote,
            },
        }
    }
}

fn get_config_string_and_scope(
    config: &gix::config::File,
    key: &str,
) -> (Option<String>, Option<gix::config::Source>) {
    let mut scope = None;
    let value_opt = config.string_filter(key, |meta| {
        scope = Some(meta.source);
        true
    });
    (value_opt.map(|s| s.to_string()), scope)
}

fn config_source_scope(source: gix::config::Source) -> &'static str {
    use gix::config::Source;
    match source {
        Source::Local | Source::Worktree => "local",
        Source::User | Source::Git => "global",
        Source::System => "system",
        Source::GitInstallation => "git-installation",
        Source::Env => "env",
        Source::Cli => "cli",
        Source::Api => "api",
        Source::EnvOverride => "env-override",
    }
}

fn format_scope(scope: Option<gix::config::Source>) -> String {
    match scope {
        Some(source) => theme::get()
            .hint
            .paint(format!("({})", config_source_scope(source)))
            .to_string(),
        None => String::new(),
    }
}

/// Serialize an optional config source using the user-facing scope labels.
fn serialize_config_source<S>(
    scope: &Option<gix::config::Source>,
    serializer: S,
) -> Result<S::Ok, S::Error>
where
    S: serde::Serializer,
{
    match scope {
        Some(source) => serializer.serialize_some(config_source_scope(*source)),
        None => serializer.serialize_none(),
    }
}

#[cfg(test)]
mod tests;

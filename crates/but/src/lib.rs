//! ### Organisation
//!
//! * `args`
//!     - `clap` argument structure where the CLI parser is defined.
//! * `command`
//!     - implementations of everything that is ultimately called.
//! * `tui`
//!     - interactive and static components for terminals
//! * `*legacy/`
//!     - code that depends on `gitbutler-*` crates or `but-*` crates with `legacy` feature enabled.
#![deny(unsafe_code)]

use std::{
    ffi::{OsStr, OsString},
    io::IsTerminal as _,
};

use anyhow::{Context as _, Result};
use but_api::WorkspaceState;
use clap::{CommandFactory, FromArgMatches as _, Parser as _};

pub mod args;
use args::{
    Args, OutputFormat, Subcommands, agent, alias as alias_args, branch, forge,
    update as update_args, worktree,
};
use but_settings::AppSettings;
use gix::date::time::CustomFormat;
use theme::Paint;

use crate::command::legacy::ShowDiffInEditor;
#[cfg(target_os = "linux")]
use crate::utils::envs::BUT_CREDENTIALS_DIRECTORY;
use crate::{
    setup::{BackgroundSync, InitCtxOptions, TargetRequirement},
    utils::{OutputChannel, ResultErrorExt, ResultMetricsExt, change_source::InvokedFrom, envs},
};

mod error;
pub(crate) use error::{CliError, CliResult, CliResultExt, bad_input};

mod id;
pub use id::{CliId, IdMap};
pub use utils::change_source::ChangeSourceId;

pub use utils::binary_path::is_executed_as_but;

mod alias;
pub(crate) mod command;
pub use command::legacy::status::{FilesStatusFlag, StatusFlags, json as status, workspace_status};
mod json_schema;
mod retired_syntax;
pub mod theme;
mod tui;
mod unknown_commands;

const CLI_DATE: CustomFormat = gix::date::time::format::ISO8601;

/// The format for help output printed before clap parses arguments.
fn early_help_format(_args: &[OsString], agent_detected: bool) -> OutputFormat {
    if let Some(output_format_from_env) = OutputFormat::try_from_env(agent_detected)
        && output_format_from_env.is_human_text()
    {
        return output_format_from_env;
    }

    OutputFormat::Human {
        agent: agent_detected,
    }
}

/// What the command line asks `but` to do.
enum Invocation {
    /// Run the command and print its output in this format.
    Run {
        args: Args,
        output_format: OutputFormat,
        /// What the command can print with `--json`, if it takes `--json`.
        json_outputs: Option<Vec<json_schema::JsonOutput>>,
    },
    /// Print the JSON schema of a command's `--json` output without running it.
    PrintJsonSchema(schemars::Schema),
}

fn parse_invocation(args: Vec<OsString>, agent_detected: bool) -> Invocation {
    match json_schema::parse_request(&args) {
        Some(Ok(schema)) => return Invocation::PrintJsonSchema(schema),
        Some(Err(err)) => {
            utils::metrics::emit_parse_error(&args, &err, false);
            err.exit()
        }
        None => {}
    }
    let command = Args::command();
    let matches = match command.try_get_matches_from(&args) {
        Ok(matches) => matches,
        Err(mut err) => {
            // Fall back to translating retired syntax (the pre-revamp
            // `but commit <branch> -c --changes <id>,<id>` form) before giving
            // up. Help and version requests also arrive as `Err`; translation
            // rejects them, so they exit through `err.exit()` below.
            use retired_syntax::Translation;
            let retry = match retired_syntax::translate_commit(&args) {
                Translation::Translated(translated) => {
                    Args::command().try_get_matches_from(translated).ok()
                }
                Translation::Refused => None,
                Translation::NotRetired => {
                    // Help and version requests also arrive as `Err`; they
                    // print to stdout and must pass through untouched.
                    if !err.use_stderr() {
                        err.exit()
                    }
                    // Other retired forms are never translated, but a rejected
                    // line that looks like one gets a teaching hint before the
                    // error.
                    let retired_hint = retired_syntax::parse_failure_hint(&args, agent_detected);
                    if let Some(hint) = &retired_hint {
                        print_err_infallible(hint);
                    }
                    if let Some(note) = unknown_commands::parse_failure_note(&args, agent_detected)
                    {
                        print_err_infallible(note);
                    }
                    utils::metrics::emit_parse_error(&args, &err, retired_hint.is_some());
                    // The examples say what to run instead of a Git flag. Clap's tips don't: they
                    // read `--staged` as a typo of `--stat` and `--no-commit` as one of `--no-edit`,
                    // or pass `--name-only` after `--`.
                    if let Some((_, name)) = args::find_subcommand(&args)
                        .filter(|(_, name)| *name == "diff" || *name == "log" || *name == "revert")
                    {
                        err.remove(clap::error::ContextKind::SuggestedArg);
                        err.remove(clap::error::ContextKind::Suggested);
                        // The usage line is about the flag in the tip, unless it is a root-level one.
                        let mut root = Args::command();
                        root.build();
                        if let Some(command) = root.find_subcommand_mut(name)
                            && err
                                .to_string()
                                .contains(&format!("but {}", command.get_name()))
                        {
                            err.insert(
                                clap::error::ContextKind::Usage,
                                clap::error::ContextValue::StyledStr(command.render_usage()),
                            );
                        }
                    }
                    let _ = err.print();
                    // For the commands with the trickiest grammar, follow the
                    // error with example invocations — unless the hint above
                    // already named a concrete rewrite. The usage-line check
                    // keeps root-level errors (e.g. a bad root flag before the
                    // subcommand) from getting examples for a grammar that
                    // never rejected anything.
                    let concrete_rewrite = retired_hint
                        .as_ref()
                        .is_some_and(|hint| retired_syntax::hint_is_concrete(hint));
                    if !concrete_rewrite
                        && let Some(examples) = args::find_subcommand(&args)
                            .and_then(|(_, name)| name.to_str())
                            .filter(|name| err.to_string().contains(&format!("but {name}")))
                            .and_then(args::error_examples)
                    {
                        print_err_infallible(format!("\n{examples}"));
                    }
                    std::process::exit(err.exit_code())
                }
            };
            match retry {
                Some(matches) => {
                    retired_syntax::mark_used();
                    matches
                }
                // Retired syntax we cannot safely translate (e.g.
                // `--no-hooks`): teach the new form, then report the
                // original error.
                None => {
                    print_err_infallible(retired_syntax::hint(agent_detected));
                    utils::metrics::emit_parse_error(&args, &err, true);
                    err.exit()
                }
            }
        }
    };
    let parsed = Args::from_arg_matches(&matches).unwrap_or_else(|err| err.exit());
    let output_format = output_format(&parsed, &matches, agent_detected).unwrap_or_else(|err| {
        utils::metrics::emit_parse_error(&args, &err, false);
        err.exit()
    });

    Invocation::Run {
        args: parsed,
        output_format,
        json_outputs: json_schema::outputs(&json_schema::command_path(&matches)),
    }
}

/// The output format the parsed command line asks for, or the error for `--json` before a
/// command that doesn't print JSON.
///
/// `--json` on a command that prints JSON selects JSON. So does `--json` before the subcommand,
/// with a note teaching the new position. Otherwise `BUT_OUTPUT_FORMAT` decides, though it can't
/// select JSON for a command that doesn't print it.
fn output_format(
    args: &Args,
    matches: &clap::ArgMatches,
    agent_detected: bool,
) -> Result<OutputFormat, clap::Error> {
    let human = OutputFormat::Human {
        agent: agent_detected,
    };
    let from_env = OutputFormat::try_from_env(agent_detected).unwrap_or(human);
    match args.cmd.as_ref() {
        // Without a subcommand, `but` runs the default alias, so `--json` has no later position.
        None if args.json_before_subcommand => return Ok(OutputFormat::Json),
        None => return Ok(from_env),
        // An external command is only known to exist at dispatch, which reports an unknown or
        // removed one. `--json` never reached external commands.
        Some(Subcommands::External(_)) => return Ok(human),
        Some(_) => {}
    }
    if json_schema::outputs(&json_schema::command_path(matches)).is_none() {
        if args.json_before_subcommand {
            let mut err = Args::command().error(
                clap::error::ErrorKind::UnknownArgument,
                format!(
                    "`but {}` doesn't print JSON, so it doesn't take `--json`",
                    subcommand_path(matches)
                ),
            );
            // Names the flag in the parse-error event.
            err.insert(
                clap::error::ContextKind::InvalidArg,
                clap::error::ContextValue::String("--json".to_owned()),
            );
            return Err(err);
        }
        return Ok(human);
    }
    if args.json_before_subcommand {
        print_err_infallible(retired_syntax::leading_json_hint(
            &subcommand_path(matches),
            agent_detected,
        ));
    }
    // `--json` is global, so the innermost subcommand has it wherever it was given.
    let json = matches!(
        json_schema::leaf(matches).try_get_one::<bool>("json"),
        Ok(Some(true))
    );
    Ok(if json || args.json_before_subcommand {
        OutputFormat::Json
    } else {
        from_env
    })
}

/// The names of the subcommands on the command line, such as `worktree list`.
fn subcommand_path(matches: &clap::ArgMatches) -> String {
    json_schema::command_path(matches).join(" ")
}

fn should_detect_terminal_theme(
    args: &[OsString],
    agent_detected: bool,
    stdout_is_terminal: bool,
) -> bool {
    stdout_is_terminal
        && !agent_detected
        && !args
            .iter()
            .any(|arg| arg == "--json" || arg == "--json-schema")
        && !matches!(
            OutputFormat::try_from_env(agent_detected),
            Some(OutputFormat::Json)
        )
}

fn resolve_theme_preset(
    theme_name_from_env: Option<&OsStr>,
    detected_preset: Option<theme::ThemePreset>,
) -> anyhow::Result<theme::ThemePreset> {
    match theme_name_from_env {
        Some(theme_name) => theme_name.to_string_lossy().parse(),
        None => Ok(detected_preset.unwrap_or(theme::ThemePreset::Dark)),
    }
}

static APP_SETTINGS: std::sync::OnceLock<AppSettings> = std::sync::OnceLock::new();

/// The application settings, loaded from the default path once per process.
///
/// Concurrent first calls may load twice with one winner - harmless, and avoids
/// the still-unstable `OnceLock::get_or_try_init`.
pub(crate) fn app_settings() -> Result<&'static AppSettings> {
    if let Some(settings) = APP_SETTINGS.get() {
        return Ok(settings);
    }
    match AppSettings::load_from_default_path_creating_without_customization() {
        Ok(settings) => Ok(APP_SETTINGS.get_or_init(|| settings)),
        // A concurrent caller may have initialized while our load failed.
        Err(err) => APP_SETTINGS.get().ok_or(err),
    }
}

/// Handle `args` which must be what's passed by `std::env::args_os()`.
pub async fn handle_args(args: impl Iterator<Item = OsString>) -> Result<()> {
    let mut args: Vec<_> = args.collect();

    if args.iter().any(|arg| arg == "--version" || arg == "-V") {
        let version = option_env!("VERSION").unwrap_or("dev");
        println!("but {version}");
        return Ok(());
    }

    let watwat = expand_watwat(&mut args);
    if watwat && args::find_subcommand(&args).is_none() {
        println!(
            "Something went watwat?\n\n  but watwat <command> [arguments...]\n\nReruns the command with maximum tracing and the full error chain.\nFor an archive: but-debug dump diagnostics"
        );
        return Ok(());
    }

    let agent_detected = utils::detect_agent::detect().is_some();
    let (args, alias_expansion_warning) = expand_aliases(args);
    let theme_name_from_env = std::env::var_os(envs::BUT_THEME);
    let detected_preset = if theme_name_from_env.is_none()
        && should_detect_terminal_theme(&args, agent_detected, std::io::stdout().is_terminal())
    {
        theme::detect_terminal_preset()
    } else {
        None
    };
    let theme_preset_result = resolve_theme_preset(theme_name_from_env.as_deref(), detected_preset);

    {
        let theme_preset = match &theme_preset_result {
            Ok(theme_preset) => theme_preset.clone(),
            Err(_) => {
                // ignore for now, we print a warning once the output channel has been initialized
                theme::ThemePreset::Dark
            }
        };

        // Note: Overrides in but-theme.json are hardwired to apply to the Dark theme at present.
        // This is only for internal testing at the moment so it's not worthwhile to go through the
        // motions of merging overrides with a configurable theme.
        let theme = dirs::config_dir()
            .map(|dir| dir.join("gitbutler").join("but-theme.json"))
            .filter(|p| p.exists())
            .and_then(|p| theme::load(&p).ok())
            .unwrap_or_else(|| theme::Theme::default_for(theme_preset));
        theme::init(theme);
    }

    if let Some(warning) = alias_expansion_warning {
        print_err_infallible(theme::get().attention.paint(warning));
    }

    // Check if help is requested and show grouped help instead of clap's default
    // Only intercept top-level help (but -h or but --help), not subcommand help
    let has_help_flag = args.iter().any(|arg| arg == "--help" || arg == "-h");
    let has_subcommand = args.len() > 2 && args[1] != "--help" && args[1] != "-h";
    if has_help_flag && !has_subcommand {
        let mut out = OutputChannel::new(early_help_format(&args, agent_detected));
        command::help::print_grouped(&mut out)?;
        return Ok(());
    }

    // The `but push --help` output is different if gerrit mode is enabled, hence the special handling
    let args_vec: Vec<String> = std::env::args().collect();
    // TODO: handle this as part of clap, it can be told to not generate all help.
    if args_vec.iter().any(|arg| arg == "push")
        && args_vec.iter().any(|arg| arg == "--help" || arg == "-h")
    {
        let mut out = OutputChannel::new(early_help_format(&args, agent_detected));
        command::push::help::print(&mut out)?;
        return Ok(());
    }

    // Handle bare `but help -h` and `but help --help` to show the grouped help output.
    // Topic help flags, like `but help cli-ids --help`, are left to clap.
    if args_vec.len() == 3
        && args_vec[1] == "help"
        && matches!(args_vec[2].as_str(), "--help" | "-h")
    {
        let mut out = OutputChannel::new(early_help_format(&args, agent_detected));
        command::help::print_grouped(&mut out)?;
        return Ok(());
    }

    let (mut args, output_format, json_outputs) = match parse_invocation(args, agent_detected) {
        Invocation::Run {
            args,
            output_format,
            json_outputs,
        } => (args, output_format, json_outputs),
        Invocation::PrintJsonSchema(schema) => {
            OutputChannel::new(OutputFormat::Json).write_value(schema)?;
            return Ok(());
        }
    };
    let _tracing_appender_worker_guard = if args.trace > 0 {
        trace::init(args.trace, args.log_file.as_deref())?
    } else {
        None
    };
    let _span = tracing::info_span!(
        "CLI",
        cmd = ?args.cmd.as_ref().map(|cmd| cmd.to_metrics_command())
    )
    .entered();

    let namespace = option_env!("IDENTIFIER").unwrap_or("com.gitbutler.app");
    but_secret::secret::set_application_namespace(namespace);

    #[cfg(target_os = "linux")]
    if let Some(credentials_dir) = std::env::var_os(BUT_CREDENTIALS_DIRECTORY) {
        but_secret::secret::file_credentials::setup(credentials_dir)?;
    }

    let mut out = OutputChannel::new(output_format);
    out.set_full_error_chain(watwat);
    out.set_json_outputs(json_outputs.map(|outputs| {
        outputs
            .iter()
            .map(json_schema::JsonOutput::type_id)
            .collect()
    }));
    if matches!(
        &args.cmd,
        Some(Subcommands::Status { .. } | Subcommands::Diff(..) | Subcommands::Log(..))
    ) {
        out.request_pager();
    }

    if let (Err(theme_preset_err), Some(out)) = (theme_preset_result, out.for_human_ui()) {
        writeln!(
            out,
            "{}: {theme_preset_err}",
            theme::get().attention.paint("Failed to set theme")
        )?;
    }

    let result = match args.cmd.take() {
        // Runs before the app settings are loaded, which agent hooks don't need.
        Some(Subcommands::AgentLog { cmd, json: _ }) => {
            run_agentlog_command(&args.current_dir, cmd, &mut out)
        }
        None => {
            let app_settings = app_settings()?.clone();
            // No arguments means run the default alias
            // The default alias expands to "status" which provides a helpful entry point
            let mut default_args: Vec<OsString> = vec!["but".into()];
            let expanded_alias = alias::expand_alias("default")?;
            default_args.extend_from_slice(&expanded_alias);
            let mut default_alias_args: Args = clap::Parser::parse_from(default_args);

            // Preserve globals from the default alias, while letting explicit user globals
            // take precedence (e.g. `but -C <dir>` without a subcommand).
            if args.trace > 0 {
                default_alias_args.trace = args.trace;
            }
            if args.current_dir != std::path::Path::new(".") {
                default_alias_args.current_dir = args.current_dir.clone();
            }
            default_alias_args.status_after = args.status_after;

            match default_alias_args.cmd.take() {
                Some(cmd) => match_subcommand(cmd, default_alias_args, app_settings, out).await,
                None => {
                    // Fallback to help if default alias somehow doesn't resolve
                    command::help::print_grouped(&mut out)?;
                    Ok(())
                }
            }
        }
        Some(cmd) => match_subcommand(cmd, args, app_settings()?.clone(), out).await,
    };

    if retired_syntax::was_used() {
        print_err_infallible(retired_syntax::hint(agent_detected));
    }

    match result {
        Err(CliError::Internal(err, _) | CliError::Initialization(err, _)) => Err(err),
        Err(CliError::CommandRejection) => std::process::exit(1),
        Err(CliError::BadInput(bad_input)) => print_and_exit_non_zero(bad_input),
        Err(CliError::ExternalCommandFailed(code)) => std::process::exit(code),
        Err(CliError::ExternalCommandNotFound(command_name)) => {
            // Commands removed by the revamp (`rub`) and common words that aren't commands land
            // here as unknown external subcommands; say what to run before the error.
            let note = retired_syntax::removed_command_hint(&command_name, agent_detected)
                .or_else(|| unknown_commands::external_command_note(&command_name, agent_detected));
            if let Some(note) = &note {
                print_err_infallible(note);
            }
            // We reparse without external subcommands allowed, which _should_ result in a proper
            // clap error, including suggestions for "near matches". This gives richer error
            // information than the plain ExternalCommandNotFound error.
            let cmd = Args::command();
            let argv = [OsString::from(cmd.get_name()), command_name.clone()];

            // This should fail to parse, which gives us the nicely formatted Clap error.
            if let Err(mut err) = cmd
                .external_subcommand_value_parser(None)
                .allow_external_subcommands(false)
                .try_get_matches_from(argv)
            {
                // Clap's tip is only the nearest spelling, and the note named the real command.
                if note.is_some() {
                    err.remove(clap::error::ContextKind::SuggestedSubcommand);
                    err.remove(clap::error::ContextKind::Suggested);
                }
                err.exit();
            }

            // If for some reason we succeeded to parse now, we'll print the original error.
            // This shouldn't happen in practice but logically it could.
            print_and_exit_non_zero(CliError::ExternalCommandNotFound(command_name))
        }
        Ok(()) => Ok(()),
    }
}

/// Turn `but watwat <command>` into `<command>` with maximum tracing.
fn expand_watwat(args: &mut [OsString]) -> bool {
    let Some((index, command)) = args::find_subcommand(args) else {
        return false;
    };
    if command != "watwat" {
        return false;
    }
    args[index] = "-tttt".into();
    true
}

/// The parser treats aliases in the same way as external subcommands, so they end up inside of
/// [`Subcommands::External`]. Anytime we find an external subcommand, we attempt to expand the
/// first word in the command string as an alias.
///
/// This also has the intended effect of allowing aliases to shadow external commands. For example,
/// if there is an external command `but-b` on the PATH and an alias `b=branch`, then `but b` will
/// expand to `but branch` rather than be executed as `but-b`.
///
/// Cargo considers this shadowing behavior to be a security concern due to the fact that Cargo
/// aliases can be defined in the worktree of a repository (see
/// https://github.com/rust-lang/cargo/issues/10049). We don't have that problem as `but` aliases
/// can only ever be defined in Git config, which is trusted and does not follow with clones.
///
/// Root options are consumed by the parser separately from [`Subcommands::External`], so e.g. `but
/// -C some-alias a -b c` resolves into `External(["some-alias", "a", "-b", "c"])`, and the root
/// options are correctly parsed into the [`Args`] struct.
///
/// Note that at present, aliases are resolved from the real working directory ("."). If you pass
/// `-C /repo`, aliases from `/repo` are _not_ resolved.
///
/// # Examples
///
/// ```bash
/// # Set up aliases
/// but alias add b branch
/// but alias add bl 'branch list --local'
///
/// # Use them
/// but b                       # Expands to: but branch
/// but bl                      # Expands to: but branch list --local
/// but bl --review             # Expands to: but branch list --local --review
/// but -C /repo bl --review    # Expands to: but -C /repo branch list --local --review
/// ```
///
/// This function never fails - any unexpected situation leads to the original args being returned.
/// An alias expansion failure also returns a warning to print after the theme is initialized.
fn expand_aliases(args: Vec<OsString>) -> (Vec<OsString>, Option<String>) {
    expand_aliases_with(args, alias::expand_alias)
}

fn expand_aliases_with(
    args: Vec<OsString>,
    alias_expander: impl FnOnce(&str) -> anyhow::Result<Vec<OsString>>,
) -> (Vec<OsString>, Option<String>) {
    let parsed_args = match Args::try_parse_from(&args) {
        Ok(parsed) => parsed,
        Err(_) => {
            // We let the core parsing logic handle hard parse errors as there is special handling
            // of e.g. help output. If we get rid of that bespoke parsing we can also get rid of
            // this early return and let Clap handle parse errors with [`Args::parse_from`].
            return (args, None);
        }
    };

    match &parsed_args.cmd {
        Some(Subcommands::External(subcommand_args))
            if let Some(command_name) = subcommand_args.first() =>
        {
            if let Some(command_name) = command_name.to_str() {
                let subcommand_start = args.len() - subcommand_args.len();

                let expanded = match alias_expander(command_name) {
                    Ok(expanded) => expanded,
                    Err(err) => {
                        let warning = format!(
                            "Failed to expand alias '{command_name}': {err}\nSkipping alias expansion\n",
                        );
                        return (args, Some(warning));
                    }
                };

                let expanded_args = Vec::<OsString>::new()
                    .iter()
                    .chain(args[..subcommand_start].iter())
                    .chain(expanded.iter())
                    .chain(args[subcommand_start + 1..].iter())
                    .cloned()
                    .collect();
                (expanded_args, None)
            } else {
                (args, None)
            }
        }
        _ => (args, None),
    }
}

/// Print to stderr, ignoring any errors in printing. Use this when printing to stderr is the only
/// reasonable thing to do and there are no other options left.
fn print_err_infallible<T: std::fmt::Display>(err: T) {
    use std::io::Write;
    // We swallow this error, there is nothing more to do at this point
    let _ = write!(std::io::stderr(), "{err}");
}

#[expect(dead_code, reason = "Retained for future CLI deprecations")]
fn print_deprecation_warning(message: impl AsRef<str>) {
    use std::io::Write;
    let t = theme::get();
    let _ = writeln!(
        std::io::stderr(),
        "{} {}",
        t.sym().warning,
        t.hint.paint(message.as_ref())
    );
}

fn print_and_exit_non_zero<T: std::fmt::Display>(err: T) -> ! {
    print_err_infallible(format!("{}{err}", theme::get().error.paint("Error: ")));
    std::process::exit(1)
}

enum DispatchOutcome {
    Return,
    ReturnWithOutcome(command::CommandOutcome),
    ExitWithoutDestructors(CliResult<()>),
}

async fn match_subcommand(
    cmd: Subcommands,
    args: Args,
    app_settings: AppSettings,
    mut output: OutputChannel,
) -> CliResult<()> {
    let out = &mut output;

    let cmd = match cmd {
        Subcommands::AgentLog { cmd, json: _ } => {
            return run_agentlog_command(&args.current_dir, cmd, out);
        }
        cmd => cmd,
    };

    #[cfg(feature = "nightly")]
    let is_expand = matches!(&cmd, Subcommands::_Expand { .. });
    #[cfg(not(feature = "nightly"))]
    let is_expand = false;
    #[cfg(feature = "nightly")]
    let is_app_client = matches!(&cmd, Subcommands::_Ui(_));
    #[cfg(not(feature = "nightly"))]
    let is_app_client = false;
    // A non-interactive invocation of a regular command: the situation where an
    // agent-facing maintenance notice is worth printing.
    let notice_worthy_command = !out.can_prompt()
        && !is_expand
        && !is_app_client
        && !matches!(
            &cmd,
            Subcommands::Skill(_)
                | Subcommands::Agent(_)
                | Subcommands::Mcp(_)
                | Subcommands::Help { .. }
                | Subcommands::Setup { .. }
                | Subcommands::Completions { .. }
                | Subcommands::Metrics { .. }
                | Subcommands::External(_)
        );
    let show_agent_skill_notice =
        app_settings.agent_skill_notices && out.format().is_human_text() && notice_worthy_command;
    let agent_skill_notice = show_agent_skill_notice
        .then(|| command::skill::agent_skill_notice(&args.current_dir))
        .flatten();
    if let Some(notice) = agent_skill_notice.as_ref()
        && let Some(human) = out.for_human()
    {
        writeln!(human, "{}", notice.text()).ok();
        writeln!(human).ok();
    }
    let mut metrics_ctx = cmd.to_metrics_context(&app_settings, &args.current_dir);
    if agent_skill_notice.is_some_and(|notice| notice.is_hint())
        && let Some(metrics_ctx) = metrics_ctx.as_mut()
    {
        metrics_ctx.push_extra_prop("agentSkillHintShown", true);
    }
    if retired_syntax::was_used()
        && let Some(metrics_ctx) = metrics_ctx.as_mut()
    {
        metrics_ctx.push_extra_prop("retiredCommitSyntax", true);
    }
    if args.json_before_subcommand
        && let Some(metrics_ctx) = metrics_ctx.as_mut()
    {
        metrics_ctx.push_extra_prop("leadingJson", true);
    }

    match dispatch_subcommand(cmd, args, app_settings, &mut output).await {
        Ok(DispatchOutcome::Return) => Ok(()).emit_metrics(metrics_ctx),
        Ok(DispatchOutcome::ReturnWithOutcome(outcome)) => {
            if let Some(metrics_ctx) = metrics_ctx.as_mut() {
                metrics_ctx.record_outcome(&outcome);
            }
            Ok(()).emit_metrics(metrics_ctx)
        }
        Ok(DispatchOutcome::ExitWithoutDestructors(result)) => result
            .emit_metrics(metrics_ctx)
            .show_root_cause_error_then_exit_without_destructors(output),
        Err(err) => Err(err).emit_metrics(metrics_ctx),
    }
}

async fn dispatch_subcommand(
    cmd: Subcommands,
    mut args: Args,
    app_settings: AppSettings,
    output: &mut OutputChannel,
) -> CliResult<DispatchOutcome> {
    let out = &mut *output;

    let ctx = match cmd {
        Subcommands::External(extra) => {
            return command::external::dispatch(&args.current_dir, &extra)
                .map(|()| DispatchOutcome::Return);
        }
        Subcommands::Metrics {
            command_name,
            props,
        } => {
            let props = utils::metrics::prepare_transport_props(&props)?;
            let mut event = utils::metrics::Event::new(command_name.into());
            props.update_event(&mut event);
            utils::metrics::add_checkout_context(&mut event, &args.current_dir);
            if matches!(command_name, args::metrics::CommandName::Commit) {
                utils::metrics::add_workspace_shape(&mut event, &args.current_dir);
            }
            utils::metrics::capture_event_blocking(&app_settings, event).await;
            return Ok(DispatchOutcome::Return);
        }
        Subcommands::Gui { new_window, path } => {
            let path = path
                .as_ref()
                .map(|path| args.current_dir.join(path))
                .unwrap_or_else(|| args.current_dir.clone());
            command::gui::open(&path, new_window)?;
            return Ok(DispatchOutcome::Return);
        }
        Subcommands::Completions { shell } => {
            command::completions::generate_completions(shell)?;
            return Ok(DispatchOutcome::Return);
        }
        Subcommands::Update(update_args::Platform { cmd }) => {
            command::update::handle(cmd, out, &app_settings)?;
            return Ok(DispatchOutcome::Return);
        }
        Subcommands::Help { topic } => {
            command::help::print(out, topic)?;
            return Ok(DispatchOutcome::Return);
        }
        Subcommands::Setup { init } => {
            let message = "You no longer need to run `but setup`, you can just start using `but` with any Git repository.";
            if init {
                // As the user explicitly requested to initialize, we're making this an error as the
                // expected task has not been performed.
                return Err(bad_input(message)
                    .hint("Run `but init` instead to initialize a repository.")
                    .into());
            }
            if let Some(out) = out.for_human() {
                writeln!(out, "{message}")?;
            }
            return Ok(DispatchOutcome::Return);
        }
        Subcommands::Onboarding => {
            command::onboarding::handle(out)?;
            return Ok(DispatchOutcome::Return);
        }
        Subcommands::Config(args::config::Platform { cmd, json: _ }) => {
            // Handle subcommands that don't require a repo context
            return (match &cmd {
                Some(args::config::Subcommands::Metrics { status }) => {
                    out.print_cli_output(command::config::metrics_config(*status).await?)
                }
                Some(args::config::Subcommands::Feature { flag, status }) => {
                    out.print_cli_output(command::config::feature_config(*flag, *status)?)
                }
                Some(args::config::Subcommands::User { cmd }) => {
                    let ctx = match cmd {
                        Some(
                            args::config::UserSubcommand::Set { global: true, .. }
                            | args::config::UserSubcommand::Unset { global: true, .. },
                        ) => None,
                        _ => discover_optional_context(&args.current_dir)?,
                    };
                    out.print_cli_output(
                        command::config::user_config(ctx.as_ref(), cmd.clone()).await?,
                    )
                }
                #[cfg(feature = "nightly")]
                Some(args::config::Subcommands::Forge {
                    cmd: Some(args::config::ForgeSubcommand::_Move { .. }),
                }) => {
                    // Moving starts from the target, so a fresh clone gets one inferred, as
                    // `but status` would.
                    let mut ctx = setup::init_ctx(
                        &args,
                        InitCtxOptions {
                            background_sync: BackgroundSync::Disabled,
                            target_requirement: TargetRequirement::Required,
                            ..Default::default()
                        },
                        out,
                    )?;
                    command::config::exec(&mut ctx, out, cmd).await
                }
                Some(args::config::Subcommands::Forge {
                    cmd: Some(args::config::ForgeSubcommand::GithubStacks { .. }),
                }) => {
                    // Repository-local setting; handled below after project setup.
                    let mut ctx = setup::init_ctx(
                        &args,
                        InitCtxOptions {
                            background_sync: BackgroundSync::Disabled,
                            target_requirement: TargetRequirement::Optional,
                            ..Default::default()
                        },
                        out,
                    )?;
                    command::config::exec(&mut ctx, out, cmd).await
                }
                Some(args::config::Subcommands::Forge { cmd: forge_cmd }) => {
                    command::config::forge_config(out, forge_cmd.clone()).await
                }
                Some(args::config::Subcommands::Ai {
                    cmd: ai_cmd,
                    local,
                    global,
                }) if !local => command::config::ai_config(out, ai_cmd.clone(), *local, *global),
                _ => {
                    // Other subcommands need a repo context
                    let mut ctx = setup::init_ctx(
                        &args,
                        InitCtxOptions {
                            background_sync: BackgroundSync::Disabled,
                            target_requirement: TargetRequirement::Optional,
                            ..Default::default()
                        },
                        out,
                    )?;
                    command::config::exec(&mut ctx, out, cmd).await
                }
            })
            .map(|()| DispatchOutcome::Return);
        }
        Subcommands::Alias(alias_args::Platform { cmd, json: _ }) => {
            let ctx = match &cmd {
                Some(
                    alias_args::Subcommands::Add { global: true, .. }
                    | alias_args::Subcommands::Remove { global: true, .. },
                ) => None,
                _ => discover_optional_context(&args.current_dir)?,
            };
            let outcome = match cmd {
                Some(alias_args::Subcommands::List) | None => command::alias::list(ctx.as_ref()),
                Some(alias_args::Subcommands::Add {
                    name,
                    value,
                    global,
                }) => command::alias::add(ctx.as_ref(), &name, &value, global.into()),
                Some(alias_args::Subcommands::Remove { name, global }) => {
                    command::alias::remove(ctx.as_ref(), &name, global.into())
                }
            }?;
            out.print_cli_output(outcome)?;
            return Ok(DispatchOutcome::Return);
        }
        Subcommands::Skill(platform) => {
            // The handler discovers a repository only for the modes that need
            // one, so reads and global installs work inside an unreadable repo.
            command::skill::handle(&args.current_dir, out, platform)?;
            return Ok(DispatchOutcome::Return);
        }
        Subcommands::Agent(agent::Platform { cmd }) => {
            let outcome = command::agent::handle(&args.current_dir, out, cmd)?;
            return Ok(outcome.map_or(DispatchOutcome::Return, DispatchOutcome::ReturnWithOutcome));
        }
        Subcommands::Mcp(args::mcp::Platform { cmd }) => {
            match cmd {
                args::mcp::Subcommands::Serve => command::mcp::serve().await?,
            }
            return Ok(DispatchOutcome::Return);
        }
        #[cfg(feature = "nightly")]
        Subcommands::_Ui(platform) => {
            command::ui::handle(out, platform)?;
            return Ok(DispatchOutcome::Return);
        }
        Subcommands::Init(init_args) => {
            let outcome = command::legacy::init::run(init_args, &args.current_dir, out)?;
            out.print_cli_output(outcome)?;
            return Ok(DispatchOutcome::Return);
        }
        Subcommands::Clone(clone_args) => {
            args.current_dir = command::clone::clone(
                clone_args,
                &args.current_dir,
                utils::IntermediateChannel::new(out),
            )
            .await?;
            let mut ctx = setup::init_ctx(
                &args,
                InitCtxOptions {
                    target_requirement: TargetRequirement::Optional,
                    workspace_check: setup::WorkspaceCheck::Disabled,
                    ..Default::default()
                },
                out,
            )?;
            out.print_cli_output(command::clone::set_up(&mut ctx)?)?;
            return Ok(DispatchOutcome::Return);
        }
        Subcommands::Edit { file } => {
            let path = args.current_dir.join(&file);
            return Ok(DispatchOutcome::ExitWithoutDestructors(
                tui::editor::edit_file(&path).map_err(|err| err.into()),
            ));
        }
        #[cfg(feature = "nightly")]
        Subcommands::_Open { .. } => setup::init_ctx(
            &args,
            InitCtxOptions {
                background_sync: BackgroundSync::Disabled,
                ..Default::default()
            },
            out,
        ),
        #[cfg(feature = "nightly")]
        Subcommands::_Expand { .. } => Ok(but_ctx::Context::discover(&args.current_dir)?),
        Subcommands::Branch(branch::Platform { ref cmd, json: _ }) => setup::init_ctx(
            &args,
            match cmd {
                Some(branch::Subcommands::Update { .. }) => InitCtxOptions {
                    workspace_check: setup::WorkspaceCheck::Disabled,
                    ..Default::default()
                },
                _ => InitCtxOptions {
                    background_sync: BackgroundSync::Enabled { silent: false },
                    ..Default::default()
                },
            },
            out,
        ),
        Subcommands::Switch(..) => setup::init_ctx(
            &args,
            InitCtxOptions {
                workspace_check: setup::WorkspaceCheck::Disabled,
                ..Default::default()
            },
            out,
        ),
        Subcommands::_Comment(..) | Subcommands::Worktree(..) => {
            setup::init_ctx(&args, InitCtxOptions::default(), out)
        }
        Subcommands::Commit(..) | Subcommands::Status { .. } | Subcommands::Diff(..) => {
            setup::init_ctx(
                &args,
                InitCtxOptions {
                    background_sync: BackgroundSync::Enabled { silent: false },
                    // to create the initial commit in an unborn repo
                    target_requirement: TargetRequirement::OptionalIfUnborn,
                    ..Default::default()
                },
                out,
            )
        }
        Subcommands::Pull { .. }
        | Subcommands::Fetch { .. }
        | Subcommands::Push(..)
        | Subcommands::Oplog(..)
        | Subcommands::Undo(..)
        | Subcommands::Redo(..)
        | Subcommands::RefreshRemoteData { .. }
        | Subcommands::Merge { .. } => setup::init_ctx(&args, InitCtxOptions::default(), out),
        Subcommands::Clean { .. }
        | Subcommands::Show { .. }
        | Subcommands::Squash(..)
        | Subcommands::Move(..)
        | Subcommands::Split(..)
        | Subcommands::_Reword2(..)
        | Subcommands::Reword { .. }
        | Subcommands::Absorb { .. }
        | Subcommands::Discard(..)
        | Subcommands::Pr(..)
        | Subcommands::Resolve { .. }
        | Subcommands::Uncommit(..)
        | Subcommands::Amend(..)
        | Subcommands::Pick(..)
        | Subcommands::Revert(..)
        | Subcommands::Unapply(..)
        | Subcommands::Apply(..) => setup::init_ctx(
            &args,
            InitCtxOptions {
                background_sync: BackgroundSync::Enabled { silent: false },
                ..Default::default()
            },
            out,
        ),
        Subcommands::Tui(..) => setup::init_ctx(
            &args,
            InitCtxOptions {
                background_sync: BackgroundSync::Enabled { silent: true },
                ..Default::default()
            },
            out,
        ),
        Subcommands::Log(..) => setup::init_ctx(
            &args,
            InitCtxOptions {
                // Its output is often piped to tools that count or filter lines.
                background_sync: BackgroundSync::Enabled { silent: true },
                target_requirement: TargetRequirement::IfInferable,
                ..Default::default()
            },
            out,
        ),
        Subcommands::Teardown { .. } => setup::init_ctx(
            &args,
            InitCtxOptions {
                workspace_check: setup::WorkspaceCheck::Disabled,
                target_requirement: TargetRequirement::Optional,
                ..Default::default()
            },
            out,
        ),
        Subcommands::AgentLog { .. } => {
            unreachable!("agentlog command is handled before metrics setup")
        }
    };
    let mut ctx = match ctx {
        Ok(ctx) => ctx,
        Err(CliError::Internal(err, location)) => {
            return Err(CliError::Initialization(err, location));
        }
        Err(err) => return Err(err),
    };

    // If `Some`, and if result is `Ok`, this is passed to
    // `report_newly_conflicted()`.
    let mut newly_conflicted_data: Option<command::legacy::conflict_notice::ConflictSnapshot> =
        None;
    // If `Some`, and if result is `Ok`, this is passed to
    // `run_status_after_if_requested()`.
    let mut status_after_data: Option<bool> = None;
    // If `Some`, the command was refused, which is returned once the status is out.
    let mut rejection = None;
    let mut command_outcome = None;
    let ws: Option<WorkspaceState> = match cmd {
        Subcommands::Init(..) | Subcommands::Clone(..) => unreachable!("handled above"),
        Subcommands::Metrics { .. }
        | Subcommands::Gui { .. }
        | Subcommands::Completions { .. }
        | Subcommands::Update(..)
        | Subcommands::Help { .. }
        | Subcommands::Onboarding
        | Subcommands::Setup { .. }
        | Subcommands::Config(..)
        | Subcommands::Alias(..)
        | Subcommands::Skill(..)
        | Subcommands::Agent(..)
        | Subcommands::Mcp(..)
        | Subcommands::Edit { .. }
        | Subcommands::AgentLog { .. }
        | Subcommands::External(..) => {
            unreachable!("handled above")
        }
        #[cfg(feature = "nightly")]
        Subcommands::_Ui(..) => unreachable!("handled above"),
        #[cfg(feature = "nightly")]
        Subcommands::_Open {
            sources,
            program_id,
            gui,
            dry_run,
            json: _,
        } => {
            use crate::utils::IntermediateChannel;

            let invoked_from = InvokedFrom::discover(&args.current_dir)?;
            if gui {
                let link = command::open::gui::open(&ctx, sources, dry_run, &invoked_from)?;
                if let Some(link) = link {
                    out.print_cli_output(link)?;
                }
            } else {
                let out = IntermediateChannel::new(out);
                command::open::open(&ctx, out, sources, program_id, &invoked_from)?;
            }
            None
        }
        #[cfg(feature = "nightly")]
        Subcommands::_Expand { cli_id, json: _ } => {
            let outcome =
                command::expand::handle(&ctx, cli_id, &InvokedFrom::discover(&args.current_dir)?)?;
            out.print_cli_output(outcome)?;
            None
        }
        Subcommands::Worktree(worktree::Platform { cmd, json: _ }) => {
            match cmd.unwrap_or(worktree::Subcommands::List {
                archived: false,
                active: false,
            }) {
                worktree::Subcommands::List { archived, active } => {
                    let outcome = command::worktree::list::list(&ctx, archived, active)?;
                    out.print_cli_output(outcome)?;
                }
                worktree::Subcommands::Archive { worktree } => {
                    let outcome = command::worktree::archive::set_archived(
                        &ctx,
                        &args.current_dir,
                        &worktree,
                        true,
                    )?;
                    out.print_cli_output(outcome)?;
                }
                worktree::Subcommands::Unarchive { worktree } => {
                    let outcome = command::worktree::archive::set_archived(
                        &ctx,
                        &args.current_dir,
                        &worktree,
                        false,
                    )?;
                    out.print_cli_output(outcome)?;
                }
                worktree::Subcommands::Remove { force, worktree } => {
                    let outcome = command::worktree::remove::remove(
                        &mut ctx,
                        &args.current_dir,
                        &worktree,
                        force,
                    )?;
                    out.print_cli_output(outcome)?;
                }
                worktree::Subcommands::New {
                    name,
                    branch,
                    above,
                } => {
                    let name = name.or(branch);
                    let outcome =
                        command::worktree::new::new(&mut ctx, name.as_ref(), above.as_ref())?;
                    out.print_cli_output(outcome)?;
                }
                worktree::Subcommands::Recycle => {
                    let outcome = command::worktree::recycle::recycle(&mut ctx)?;
                    out.print_cli_output(outcome)?;
                }
            }
            None
        }
        Subcommands::Branch(branch::Platform { cmd, json: _ }) => match cmd {
            None => {
                let outcome = command::legacy::branch::handle_no_subcommand(&mut ctx)?;
                out.print_cli_output(outcome)?;
                None
            }
            Some(branch::Subcommands::List {
                filter,
                local,
                remote,
                all,
                no_ahead,
                review,
                no_check,
                empty,
            }) => {
                let outcome = command::legacy::branch::list_branches(
                    &mut ctx, filter, local, remote, all, no_ahead, review, no_check, empty,
                )?;
                out.print_cli_output(outcome)?;
                None
            }
            Some(branch::Subcommands::Show {
                branch,
                review,
                files,
                ai,
                check,
            }) => {
                let outcome = command::legacy::branch::show_branches(
                    &mut ctx, branch, review, files, ai, check,
                )?;
                out.print_cli_output(outcome)?;
                None
            }
            Some(branch::Subcommands::New(new_args)) => {
                use crate::utils::IntermediateChannel;

                let status_after = args.status_after;
                out.begin_status_after(status_after);
                status_after_data = Some(status_after);

                newly_conflicted_data = Some(command::legacy::conflict_notice::snapshot(&ctx));
                let outcome = command::legacy::branch::new::new(
                    &mut ctx,
                    IntermediateChannel::new(out),
                    new_args,
                    &InvokedFrom::discover(&args.current_dir)?,
                )?;
                out.print_cli_output(outcome)?;
                None
            }
            Some(branch::Subcommands::Delete { branches }) => {
                use crate::utils::IntermediateChannel;

                let status_after = args.status_after;
                out.begin_status_after(status_after);
                status_after_data = Some(status_after);

                newly_conflicted_data = Some(command::legacy::conflict_notice::snapshot(&ctx));
                let (outcome, ws) = command::legacy::branch::delete(
                    &mut ctx,
                    IntermediateChannel::new(out),
                    branches,
                )?;
                out.print_cli_output(outcome)?;
                Some(ws)
            }
            Some(branch::Subcommands::Update {
                branch,
                strategy,
                dry_run,
                verbose,
                interactive,
            }) => {
                let status_after = args.status_after && !dry_run && !interactive;
                out.begin_status_after(status_after);
                status_after_data = Some(status_after);
                let outcome = command::branch::update(
                    &mut ctx,
                    &branch,
                    strategy,
                    dry_run,
                    verbose,
                    interactive,
                )?;
                out.print_cli_output(outcome)?;
                None
            }
            Some(branch::Subcommands::Move { .. }) => {
                return Err(bad_input(
                    "`but branch move` has been removed. Use `but move` instead.",
                )
                .into());
            }
        },
        Subcommands::Switch(switch_args) => {
            use crate::utils::IntermediateChannel;

            let outcome = command::legacy::switch::switch(
                &mut ctx,
                IntermediateChannel::new(out),
                switch_args,
                &InvokedFrom::discover(&args.current_dir)?,
            )?;
            out.print_cli_output(outcome)?;
            None
        }
        Subcommands::Pull {
            check,
            update,
            json: _,
        } => command::legacy::pull::handle(&mut ctx, out, check, &update).await?,
        Subcommands::Fetch { json: _ } => {
            use std::fmt::Write;
            let mut progress = out.progress_channel();
            writeln!(
                progress,
                "{}",
                theme::get().attention.paint(
                    "Assuming you meant to check for upstream work, running `but pull --check`"
                )
            )?;
            command::legacy::pull::handle(
                &mut ctx,
                out,
                true,
                <args::PullUpdate as clap::ValueEnum>::value_variants(),
            )
            .await?
        }
        Subcommands::Clean {
            dry_run,
            pull,
            include_upstream,
            json: _,
        } => {
            let status_after = args.status_after;
            if pull {
                use std::fmt::Write;
                let mut progress = out.progress_channel();
                writeln!(progress, "Pulling latest...")?;
                command::legacy::pull::handle(
                    &mut ctx,
                    out,
                    false,
                    <args::PullUpdate as clap::ValueEnum>::value_variants(),
                )
                .await?;
                writeln!(progress, "Pull complete.")?;
            }
            out.begin_status_after(status_after);
            status_after_data = Some(status_after);
            let (outcome, ws) = command::legacy::clean::handle(
                &mut ctx,
                command::legacy::clean::CleanOptions {
                    dry_run,
                    include_upstream,
                },
            )?;
            out.print_cli_output(outcome)?;
            ws
        }
        Subcommands::Status {
            show_files,
            verbose,
            refresh_prs: sync_prs,
            upstream,
            no_hint,
            short: _,
            json: _,
        } => {
            use crate::command::legacy::status::FilesStatusFlag;
            use crate::command::legacy::status::StatusFlags;

            let show_files = if show_files {
                FilesStatusFlag::All
            } else {
                FilesStatusFlag::None
            };
            let flags = StatusFlags {
                show_files,
                verbose,
                refresh_prs: sync_prs,
                show_upstream: upstream,
                hint: !no_hint,
            };
            command::legacy::status::worktree(
                &mut ctx,
                out,
                flags,
                command::legacy::status::StatusRenderMode::Oneshot(Some(InvokedFrom::discover(
                    &args.current_dir,
                )?)),
            )?;
            None
        }
        Subcommands::Tui(tui_args) => {
            use crate::command::legacy::status::{StatusFlags, StatusRenderMode, TuiLaunchOptions};

            if !out.format().allows_human_ui() {
                return Err(bad_input(
                    "Interactive terminal UI is not available for this output format.",
                )
                .into());
            }

            let mut options = TuiLaunchOptions::resolve(tui_args);
            options.invoked_from = Some(InvokedFrom::discover(&args.current_dir)?);
            command::legacy::status::worktree(
                &mut ctx,
                out,
                StatusFlags::for_tui(),
                StatusRenderMode::Tui(options),
            )?;
            None
        }
        Subcommands::Diff(diff_args) => {
            use crate::utils::IntermediateChannel;

            let outcome = command::legacy::diff::diff(
                &mut ctx,
                IntermediateChannel::new(out),
                diff_args,
                &InvokedFrom::discover(&args.current_dir)?,
            )?;
            out.print_cli_output(outcome)?;
            None
        }
        Subcommands::Log(log_args) => {
            let invoked_from = InvokedFrom::discover(&args.current_dir)?;
            let outcome = command::legacy::log::log(&ctx, log_args, &invoked_from)?;
            out.print_cli_output(outcome)?;
            None
        }
        Subcommands::Show {
            commit,
            verbose,
            stat,
            json: _,
        } => {
            return Ok(DispatchOutcome::ExitWithoutDestructors(
                command::legacy::show::show_commit(
                    &mut ctx,
                    crate::utils::IntermediateChannel::new(out),
                    &commit,
                    verbose,
                    stat,
                )
                .and_then(|outcome| out.print_cli_output(outcome)),
            ));
        }
        Subcommands::Commit(commit_args) => {
            use crate::utils::IntermediateChannel;

            let status_after = args.status_after;
            out.begin_status_after(status_after);
            status_after_data = Some(status_after);

            newly_conflicted_data = Some(command::legacy::conflict_notice::snapshot(&ctx));
            let (outcome, ws) = command::legacy::commit::commit(
                &mut ctx,
                IntermediateChannel::new(out),
                commit_args,
                &InvokedFrom::discover(&args.current_dir)?,
                &args.current_dir,
            )?;
            let metrics_outcome = command::CommandOutcome::Commit(outcome.clone());
            out.print_cli_output(outcome)?;
            command_outcome = Some(metrics_outcome);
            Some(ws)
        }
        Subcommands::Squash(squash_args) => {
            use crate::utils::IntermediateChannel;

            let status_after = args.status_after;
            out.begin_status_after(status_after);
            status_after_data = Some(status_after);

            newly_conflicted_data = Some(command::legacy::conflict_notice::snapshot(&ctx));
            let (outcome, ws) = command::legacy::squash::squash(
                &mut ctx,
                IntermediateChannel::new(out),
                squash_args,
                &InvokedFrom::discover(&args.current_dir)?,
                &args.current_dir,
            )?;
            out.print_cli_output(outcome)?;
            ws
        }
        Subcommands::Move(move_args) => {
            use crate::utils::IntermediateChannel;

            let status_after = args.status_after;
            out.begin_status_after(status_after);
            status_after_data = Some(status_after);

            newly_conflicted_data = Some(command::legacy::conflict_notice::snapshot(&ctx));
            let (outcome, ws) = command::legacy::r#move::r#move(
                &mut ctx,
                IntermediateChannel::new(out),
                move_args,
                &args.current_dir,
            )?;
            out.print_cli_output(outcome)?;
            Some(ws)
        }
        Subcommands::Split(split_args) => {
            use crate::utils::IntermediateChannel;

            let status_after = args.status_after;
            out.begin_status_after(status_after);
            status_after_data = Some(status_after);

            newly_conflicted_data = Some(command::legacy::conflict_notice::snapshot(&ctx));
            let (outcome, ws) = command::legacy::split::split(
                &mut ctx,
                IntermediateChannel::new(out),
                split_args,
                &args.current_dir,
            )?;
            out.print_cli_output(outcome)?;
            Some(ws)
        }
        Subcommands::Push(push_args) => {
            command::legacy::push::handle(push_args, &mut ctx, out).await?;
            None
        }
        Subcommands::_Reword2(reword_args) => {
            use crate::utils::IntermediateChannel;

            let status_after = args.status_after;
            out.begin_status_after(status_after);
            status_after_data = Some(status_after);

            let (outcome, ws) = command::legacy::reword2::reword(
                &mut ctx,
                IntermediateChannel::new(out),
                reword_args,
            )?;
            out.print_cli_output(outcome)?;
            ws
        }
        Subcommands::Reword {
            target,
            message,
            file,
            format,
            diff,
            no_diff,
            allow_merged,
            json: _,
        } => {
            let message = match file {
                Some(file) => Some(file.read_non_empty(&args.current_dir)?),
                None => message.map(|parts| parts.join("\n\n")),
            };
            let status_after = args.status_after;
            out.begin_status_after(status_after);
            status_after_data = Some(status_after);
            let outcome = command::legacy::reword::reword_target(
                &mut ctx,
                crate::utils::IntermediateChannel::new(out),
                target,
                message.as_deref(),
                format,
                // clap's `conflicts_with` should prevent this being `None` but better safe than
                // sorry
                ShowDiffInEditor::from_args(diff, no_diff).unwrap_or(ShowDiffInEditor::Unspecified),
                allow_merged,
            )?;
            out.print_cli_output(outcome)?;
            None
        }
        Subcommands::Oplog(args::oplog::Platform { cmd, json: _ }) => match cmd {
            Some(args::oplog::Subcommands::List { since, snapshot }) => {
                let filter = if snapshot {
                    Some(command::legacy::oplog::OplogFilter::Snapshot)
                } else {
                    None
                };
                let outcome =
                    command::legacy::oplog::show_oplog(&mut ctx, since.as_deref(), filter)?;
                out.print_cli_output(outcome)?;
                None
            }
            Some(args::oplog::Subcommands::Snapshot { message }) => {
                let outcome =
                    command::legacy::oplog::create_snapshot(&mut ctx, message.as_deref())?;
                out.print_cli_output(outcome)?;
                None
            }
            Some(args::oplog::Subcommands::Restore { oplog_sha }) => {
                let outcome = command::legacy::oplog::restore_to_oplog(&mut ctx, out, &oplog_sha)?;
                out.print_cli_output(outcome)?;
                None
            }
            None => {
                let outcome = command::legacy::oplog::show_oplog(&mut ctx, None, None)?;
                out.print_cli_output(outcome)?;
                None
            }
        },
        Subcommands::Undo(undo_args) => {
            use crate::utils::IntermediateChannel;

            let status_after = args.status_after;
            out.begin_status_after(status_after);
            status_after_data = Some(status_after);

            let outcome = command::legacy::undo_redo::undo(
                &mut ctx,
                IntermediateChannel::new(out),
                undo_args,
                &InvokedFrom::discover(&args.current_dir)?,
            )?;
            out.print_cli_output(outcome)?;
            None
        }
        Subcommands::Redo(redo_args) => {
            use crate::utils::IntermediateChannel;

            let status_after = args.status_after;
            out.begin_status_after(status_after);
            status_after_data = Some(status_after);

            let outcome = command::legacy::undo_redo::redo(
                &mut ctx,
                IntermediateChannel::new(out),
                redo_args,
                &InvokedFrom::discover(&args.current_dir)?,
            )?;
            out.print_cli_output(outcome)?;
            None
        }
        Subcommands::Absorb {
            source,
            dry_run,
            allow_merged,
            json: _,
        } => {
            let status_after = args.status_after;
            out.begin_status_after(status_after);
            status_after_data = Some(status_after);
            newly_conflicted_data = Some(command::legacy::conflict_notice::snapshot(&ctx));
            let outcome = command::legacy::absorb::handle(
                &mut ctx,
                crate::utils::IntermediateChannel::new(out),
                source.as_deref(),
                dry_run,
                allow_merged,
                &InvokedFrom::discover(&args.current_dir)?,
            )?;
            // Unlike other refused commands, it can have absorbed the rest, so the status follows.
            rejection = out.print_cli_output(outcome).err();
            None
        }
        Subcommands::Discard(discard_args) => {
            use crate::utils::IntermediateChannel;

            let status_after = args.status_after;
            out.begin_status_after(status_after);
            status_after_data = Some(status_after);

            newly_conflicted_data = Some(command::legacy::conflict_notice::snapshot(&ctx));
            let (outcome, ws) = command::legacy::discard::discard(
                &mut ctx,
                IntermediateChannel::new(out),
                discard_args,
                &InvokedFrom::discover(&args.current_dir)?,
            )?;
            out.print_cli_output(outcome)?;
            ws
        }
        Subcommands::_Comment(comment_args) => {
            use crate::utils::IntermediateChannel;

            let outcome =
                command::comment::comment(&mut ctx, IntermediateChannel::new(out), comment_args)?;
            out.print_cli_output(outcome)?;
            None
        }
        Subcommands::Teardown {
            checkout_to,
            json: _,
        } => {
            let outcome = command::legacy::teardown::teardown(&mut ctx, checkout_to, out)
                .map_err(|err| err.context("Failed to teardown GitButler project."))?;
            out.print_cli_output(outcome)?;
            None
        }
        Subcommands::Pr(forge::pr::Platform {
            cmd,
            draft: top_level_draft,
        }) => {
            match cmd {
                Some(forge::pr::Subcommands::New {
                    branch,
                    message,
                    file,
                    skip_force_push_protection,
                    with_force,
                    no_hooks,
                    default,
                    draft,
                    json: _,
                }) => {
                    let draft = top_level_draft || draft;
                    let file = file.map(|file| file.read(&args.current_dir)).transpose()?;
                    let message_content = command::legacy::forge::review::join_review_message(
                        message.unwrap_or_default(),
                        file,
                    );
                    // Parse early to fail fast on invalid content
                    let review_message = match message_content {
                        Some(content) => Some(
                            command::legacy::forge::review::parse_review_message(
                                content.trim_start(),
                            )
                            .ok_or_else(|| {
                                bad_input("Aborting due to empty PR title").hint(
                                    "Put the title on the first line of the message, or use `-t` for the default title and description",
                                )
                            })?,
                        ),
                        None => None,
                    };
                    if !out.can_prompt() {
                        if branch.is_none() {
                            return Err(bad_input(
                                "Non-interactive environment detected. Please specify a branch.",
                            )
                            .into());
                        }
                        if review_message.is_none() && !default {
                            return Err(bad_input(
                                "Non-interactive environment detected. Provide one of: --message (-m), --file (-F), or --default (-t)."
                            ).into());
                        }
                    }
                    let outcome = command::legacy::forge::review::create_review(
                        &mut ctx,
                        &args.current_dir,
                        branch,
                        skip_force_push_protection,
                        with_force,
                        !no_hooks,
                        default,
                        draft,
                        review_message,
                        out,
                    )
                    .await
                    .map_err(|err| err.context("Failed to create forge review for branch."))?;
                    out.print_cli_output(outcome)?;
                    None
                }
                Some(forge::pr::Subcommands::Template { template_path }) => {
                    command::legacy::forge::review::set_review_template(
                        &mut ctx,
                        template_path,
                        out,
                    )
                    .context("Failed to set forge review template.")?;
                    None
                }
                Some(forge::pr::Subcommands::AutoMerge { selector, off }) => {
                    command::legacy::forge::review::enable_auto_merge(&mut ctx, selector, off, out)
                        .await
                        .map_err(|err| err.context("Failed to set the auto-merge state."))?;
                    None
                }
                Some(forge::pr::Subcommands::SetDraft { selector }) => {
                    command::legacy::forge::review::set_draftiness(&mut ctx, selector, true, out)
                        .await
                        .map_err(|err| err.context("Failed to set reviews as draft."))?;
                    None
                }
                Some(forge::pr::Subcommands::SetReady { selector }) => {
                    command::legacy::forge::review::set_draftiness(&mut ctx, selector, false, out)
                        .await
                        .map_err(|err| err.context("Failed to set reviews as ready-for-review."))?;
                    None
                }
                Some(forge::pr::Subcommands::Open { selector }) => {
                    command::legacy::forge::review::open_review(&mut ctx, selector, out)
                        .await
                        .context("Failed to open review in browser.")?;
                    None
                }
                None => {
                    let outcome = command::legacy::forge::review::create_review(
                        &mut ctx,
                        &args.current_dir,
                        None,
                        false,
                        true,
                        true,
                        false,
                        top_level_draft,
                        None,
                        out,
                    )
                    .await
                    .map_err(|err| err.context("Failed to create forge review for branch."))?;
                    out.print_cli_output(outcome)?;
                    None
                }
            }
        }
        Subcommands::RefreshRemoteData {
            fetch,
            pr: prs,
            ci,
            updates,
        } => {
            command::legacy::refresh::handle(
                &mut ctx,
                out,
                fetch,
                prs,
                ci,
                updates,
                &app_settings,
            )?;
            None
        }
        Subcommands::Resolve {
            cmd,
            targets,
            ai,
            json: _,
        } => {
            let status_after = args.status_after
                && matches!(&cmd, Some(crate::args::resolve::Subcommands::Finish));
            out.begin_status_after(status_after);
            let result = command::legacy::resolve::handle(&mut ctx, out, cmd, targets, ai);
            if result.is_ok() {
                run_status_after_if_requested(
                    status_after,
                    app_settings.agent_skill_notices,
                    &mut ctx,
                    out,
                    &args.current_dir,
                );
            }
            return Ok(DispatchOutcome::ExitWithoutDestructors(result));
        }
        Subcommands::Uncommit(uncommit_args) => {
            use crate::utils::IntermediateChannel;

            let status_after = args.status_after;
            out.begin_status_after(status_after);
            status_after_data = Some(status_after);

            newly_conflicted_data = Some(command::legacy::conflict_notice::snapshot(&ctx));
            let (outcome, ws) = command::legacy::uncommit::uncommit(
                &mut ctx,
                IntermediateChannel::new(out),
                uncommit_args,
            )?;
            out.print_cli_output(outcome)?;
            ws
        }
        Subcommands::Amend(amend_args) => {
            use crate::utils::IntermediateChannel;

            let status_after = args.status_after;
            out.begin_status_after(status_after);
            status_after_data = Some(status_after);

            newly_conflicted_data = Some(command::legacy::conflict_notice::snapshot(&ctx));
            let (outcome, ws) = command::legacy::amend::amend(
                &mut ctx,
                IntermediateChannel::new(out),
                amend_args,
                &InvokedFrom::discover(&args.current_dir)?,
            )?;
            out.print_cli_output(outcome)?;
            ws
        }
        Subcommands::Merge {
            branch,
            yes,
            no_ff,
            ff_only,
            whole_stack,
        } => {
            let conflicts_before = command::legacy::conflict_notice::snapshot(&ctx);
            let result = command::legacy::merge::handle(
                &mut ctx,
                out,
                &branch,
                yes,
                no_ff,
                ff_only,
                whole_stack,
            )
            .map_err(|err| err.context("Failed to merge branch."));
            if let Ok(conflicted_commits) = result {
                command::legacy::conflict_notice::report_newly_conflicted(
                    &ctx,
                    out,
                    conflicts_before,
                    conflicted_commits,
                );
                return Ok(DispatchOutcome::ExitWithoutDestructors(Ok(())));
            } else {
                return Ok(DispatchOutcome::ExitWithoutDestructors(result.map(|_| ())));
            }
        }
        Subcommands::Pick(pick_args) => {
            use crate::utils::IntermediateChannel;

            let status_after = args.status_after;
            out.begin_status_after(status_after);
            status_after_data = Some(status_after);

            newly_conflicted_data = Some(command::legacy::conflict_notice::snapshot(&ctx));
            let (outcome, ws) = command::legacy::pick::pick(
                &mut ctx,
                IntermediateChannel::new(out),
                pick_args,
                &InvokedFrom::discover(&args.current_dir)?,
            )?;
            out.print_cli_output(outcome)?;
            Some(ws)
        }
        Subcommands::Revert(revert_args) => {
            use crate::utils::IntermediateChannel;

            let status_after = args.status_after;
            out.begin_status_after(status_after);
            status_after_data = Some(status_after);

            newly_conflicted_data = Some(command::legacy::conflict_notice::snapshot(&ctx));
            let (outcome, ws) = command::legacy::revert::revert(
                &mut ctx,
                IntermediateChannel::new(out),
                revert_args,
                &InvokedFrom::discover(&args.current_dir)?,
            )?;
            out.print_cli_output(outcome)?;
            Some(ws)
        }
        Subcommands::Unapply(unapply_args) => {
            use crate::utils::IntermediateChannel;

            let status_after = args.status_after;
            out.begin_status_after(status_after);
            status_after_data = Some(status_after);

            let outcome = command::legacy::unapply::unapply(
                &mut ctx,
                IntermediateChannel::new(out),
                unapply_args,
            )?;
            out.print_cli_output(outcome)?;
            None
        }
        Subcommands::Apply(apply_args) => {
            use crate::utils::IntermediateChannel;

            let status_after = args.status_after;
            out.begin_status_after(status_after);
            status_after_data = Some(status_after);

            let outcome =
                command::legacy::apply::apply(&mut ctx, IntermediateChannel::new(out), apply_args)?;
            out.print_cli_output(outcome)?;
            None
        }
    };

    if let Some(ws) = ws {
        if !ws.conflicted_checkouts.is_empty() {
            command::legacy::conflict_notice::report_checkout_conflicts(
                out,
                &ws.conflicted_checkouts,
            );
        }
        if let Some(conflicts_before) = newly_conflicted_data {
            command::legacy::conflict_notice::report_newly_conflicted(
                &ctx,
                out,
                conflicts_before,
                ws.conflicted_commits,
            );
        }
    }
    if let Some(status_after) = status_after_data {
        run_status_after_if_requested(
            status_after,
            app_settings.agent_skill_notices,
            &mut ctx,
            out,
            &args.current_dir,
        );
    }
    if let Some(err) = rejection {
        return Err(err);
    }

    if let Some(outcome) = command_outcome {
        return Ok(DispatchOutcome::ReturnWithOutcome(outcome));
    }
    Ok(DispatchOutcome::Return)
}

fn run_agentlog_command(
    current_dir: &std::path::Path,
    mut cmd: but_agentlog::Command,
    out: &mut OutputChannel,
) -> CliResult<()> {
    let quiet = matches!(cmd, but_agentlog::Command::Hook { .. });
    match &mut cmd {
        but_agentlog::Command::Hook { agent, .. } if agent.is_none() => {
            use utils::detect_agent::Agent as DetectedAgent;

            *agent = match utils::detect_agent::detect() {
                Some(DetectedAgent::Codex) => Some(but_agentlog::Agent::Codex),
                Some(DetectedAgent::ClaudeCode | DetectedAgent::ClaudeCodeCowork) => {
                    Some(but_agentlog::Agent::Claude)
                }
                _ => None,
            };
        }
        _ => {}
    }

    let report = but_agentlog::run_from_dir(current_dir, cmd)?;
    if quiet {
        return Ok(());
    }
    out.print_cli_output(AgentLogOutcome(report))
}

/// The report of an agentlog command, printed with its `Display` implementation.
#[must_use]
struct AgentLogOutcome(but_agentlog::AgentLogOutput);

impl utils::CliOutputHuman for AgentLogOutcome {
    fn on_human(
        self,
        out: &mut dyn utils::WriteWithUtils,
        _agent: bool,
        _theme: &'static theme::Theme,
    ) -> Result<()> {
        writeln!(out, "{}", self.0)?;
        Ok(())
    }
}

impl utils::CliOutput for AgentLogOutcome {
    type Json = but_agentlog::AgentLogOutput;

    fn on_json(self) -> but_agentlog::AgentLogOutput {
        self.0
    }
}

pub(crate) fn is_not_in_git_repository_error(err: &anyhow::Error) -> bool {
    matches!(
        err.downcast_ref::<gix::Error>()
            .and_then(|err| err.downcast_any_ref::<gix::discover::upwards::Error>()),
        Some(
            gix::discover::upwards::Error::NoGitRepository { .. }
                | gix::discover::upwards::Error::NoGitRepositoryWithinCeiling { .. }
                | gix::discover::upwards::Error::NoGitRepositoryWithinFs { .. }
        )
    )
}

fn discover_optional_context(path: &std::path::Path) -> CliResult<Option<but_ctx::Context>> {
    match but_ctx::Context::discover(path) {
        Ok(ctx) => Ok(Some(ctx)),
        Err(err) if is_not_in_git_repository_error(&err) => Ok(None),
        Err(err) => Err(CliError::Internal(err, std::panic::Location::caller())),
    }
}

fn run_status_after_if_requested(
    status_after: bool,
    agent_skill_notices: bool,
    ctx: &mut but_ctx::Context,
    out: &mut OutputChannel,
    current_dir: &std::path::Path,
) {
    if !status_after {
        if agent_skill_notices
            && out.is_json()
            && let Some(notice) = command::skill::agent_skill_update_notice()
        {
            eprintln!("{notice}");
        }
        return;
    }
    let mutation_json = out.take_json_buffer();
    run_status_after(
        agent_skill_notices,
        ctx,
        out,
        mutation_json,
        InvokedFrom::discover(current_dir).ok(),
    );
}

/// Run workspace status output after a mutation command when explicitly requested.
///
/// In human mode, prints a blank line then full status.
/// In JSON mode, combines the mutation's buffered JSON with status JSON into
/// `{"result": <mutation_output>, "status": <workspace_status>}`.
/// For JSON commands, reconciles stale skill installations and includes an
/// update announcement or failure notice under `agent_skill_notice`.
/// The global `--status-after` flag controls whether this function runs.
///
/// Status errors are handled gracefully: in JSON mode the mutation result is
/// always emitted (with a `"status_error"` field on failure); in human mode
/// a warning is printed to stderr.
fn run_status_after(
    agent_skill_notices: bool,
    ctx: &mut but_ctx::Context,
    out: &mut OutputChannel,
    mutation_json: Option<serde_json::Value>,
    invoked_from: Option<InvokedFrom>,
) {
    use crate::command::legacy::status::StatusFlags;

    // The status is outside the command's `--json-schema`, which rejects `--status-after`.
    out.set_json_outputs(None);

    if let Err(err) = ctx.invalidate_workspace_cache() {
        eprintln!("warning: failed to write status after mutation: {err}");
        return;
    }

    let agent_skill_notice = (agent_skill_notices && out.format().is_json())
        .then(command::skill::agent_skill_update_notice)
        .flatten();

    if out.is_json() {
        out.start_json_buffering();
        let status_result = command::legacy::status::worktree(
            ctx,
            out,
            StatusFlags {
                show_files: crate::command::legacy::status::FilesStatusFlag::All,
                ..StatusFlags::all_false()
            },
            command::legacy::status::StatusRenderMode::Oneshot(invoked_from),
        );
        let status_json = out.take_json_buffer().unwrap_or(serde_json::Value::Null);

        let mut combined = match status_result {
            Ok(()) => serde_json::json!({
                "result": mutation_json.unwrap_or(serde_json::Value::Null),
                "status": status_json,
            }),
            Err(err) => {
                eprintln!(
                    "warning: status after mutation failed: {err:#}. Run 'but status' separately to check workspace state."
                );
                serde_json::json!({
                    "result": mutation_json.unwrap_or(serde_json::Value::Null),
                    "status_error": format!("{err:#}"),
                })
            }
        };
        if let Some(notice) = agent_skill_notice
            && let Some(object) = combined.as_object_mut()
        {
            object.insert(
                "agent_skill_notice".to_string(),
                serde_json::Value::String(notice),
            );
        }
        if let Err(err) = out.write_value(combined) {
            eprintln!("warning: failed to write status after mutation: {err}");
        }
    } else {
        if let Some(human) = out.for_human() {
            writeln!(human).ok();
        }
        if let Err(err) = command::legacy::status::worktree(
            ctx,
            out,
            StatusFlags {
                show_files: crate::command::legacy::status::FilesStatusFlag::All,
                verbose: true,
                hint: true,
                ..StatusFlags::all_false()
            },
            command::legacy::status::StatusRenderMode::Oneshot(invoked_from),
        ) {
            eprintln!(
                "warning: status after mutation failed: {err:#}. Run 'but status' separately to check workspace state."
            );
        }
    }
}

mod legacy;

mod setup;
pub mod trace;
mod utils;
#[doc(hidden)]
pub use utils::detect_agent::ENVIRONMENT_VARIABLES as AGENT_ENVIRONMENT_VARIABLES;

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_args_and_output_format(
        args: Vec<OsString>,
        agent_detected: bool,
    ) -> (Args, OutputFormat) {
        match parse_invocation(args, agent_detected) {
            Invocation::Run {
                args,
                output_format,
                json_outputs: _,
            } => (args, output_format),
            Invocation::PrintJsonSchema(_) => panic!("expected a command to run"),
        }
    }

    #[test]
    fn repository_discovery_errors_keep_their_classification() -> anyhow::Result<()> {
        let tmp = tempfile::tempdir()?;
        let err = anyhow::Error::from(gix::discover(tmp.path()).unwrap_err())
            .context("discovering the optional repository");
        assert!(
            is_not_in_git_repository_error(&err),
            "missing repositories are recognized through both error wrappers"
        );

        let err = anyhow::Error::from(gix::Error::from_error(
            gix::discover::upwards::Error::NoTrustedGitRepository {
                path: tmp.path().into(),
                candidate: tmp.path().into(),
                required: gix::sec::Trust::Full,
                trust: gix::sec::Trust::Reduced,
            },
        ))
        .context("discovering the optional repository");
        assert!(
            !is_not_in_git_repository_error(&err),
            "an untrusted repository must remain an error rather than being treated as an absent repository"
        );
        Ok(())
    }

    fn os_args(args: &[&str]) -> Vec<OsString> {
        args.iter().map(|arg| OsString::from(*arg)).collect()
    }

    #[test]
    fn watwat_enables_maximum_tracing() {
        let mut args = os_args(&["but", "-C", "repo", "watwat", "status", "--verbose"]);

        assert!(expand_watwat(&mut args), "watwat should be recognized");
        assert_eq!(
            args,
            os_args(&["but", "-C", "repo", "-tttt", "status", "--verbose"])
        );
    }

    #[test]
    fn ordinary_commands_are_unchanged_by_watwat_expansion() {
        let mut args = os_args(&["but", "status"]);

        assert!(!expand_watwat(&mut args), "status is not watwat");
        assert_eq!(args, os_args(&["but", "status"]));
    }

    #[test]
    fn expanded_alias_arguments_control_terminal_theme_detection() {
        let (expanded_args, warning) = expand_aliases_with(os_args(&["but", "js"]), |alias| {
            assert_eq!(alias, "js", "the external command should be expanded");
            Ok(os_args(&["status", "--json"]))
        });

        assert!(
            warning.is_none(),
            "successful alias expansion should not produce a warning"
        );
        temp_env::with_var(envs::BUT_OUTPUT_FORMAT, None::<&str>, || {
            assert!(
                !should_detect_terminal_theme(&expanded_args, false, true),
                "an alias that enables JSON output should not query the terminal"
            );
        });
    }

    #[test]
    fn terminal_theme_detection_is_limited_to_interactive_human_output() {
        temp_env::with_var(envs::BUT_OUTPUT_FORMAT, None::<&str>, || {
            assert!(
                should_detect_terminal_theme(&os_args(&["but", "status"]), false, true),
                "an interactive human command should detect the terminal theme"
            );
            assert!(
                !should_detect_terminal_theme(&os_args(&["but", "status"]), true, true),
                "an agent command should not query the terminal"
            );
            assert!(
                !should_detect_terminal_theme(&os_args(&["but", "status", "--json"]), false, true),
                "a JSON command should not query the terminal"
            );
            assert!(
                !should_detect_terminal_theme(
                    &os_args(&["but", "status", "--json-schema"]),
                    false,
                    true
                ),
                "a JSON schema request should not query the terminal"
            );
            assert!(
                !should_detect_terminal_theme(&os_args(&["but", "status"]), false, false),
                "a redirected command should not query the terminal"
            );
        });

        temp_env::with_var(envs::BUT_OUTPUT_FORMAT, Some("json"), || {
            assert!(
                !should_detect_terminal_theme(&os_args(&["but", "status"]), false, true),
                "JSON output selected through the environment should not query the terminal"
            );
        });
    }

    #[test]
    fn explicit_theme_overrides_detection_and_detection_falls_back_to_dark() {
        assert_eq!(
            resolve_theme_preset(Some(OsStr::new("light")), Some(theme::ThemePreset::Dark))
                .unwrap(),
            theme::ThemePreset::Light,
            "BUT_THEME should override the detected terminal theme"
        );
        assert_eq!(
            resolve_theme_preset(None, Some(theme::ThemePreset::Light)).unwrap(),
            theme::ThemePreset::Light,
            "the detected terminal theme should be used without an override"
        );
        assert_eq!(
            resolve_theme_preset(None, None).unwrap(),
            theme::ThemePreset::Dark,
            "failed terminal detection should fall back to the dark preset"
        );
    }

    #[test]
    fn detected_agent_defaults_to_agent_output() {
        let (_, format) = temp_env::with_var(envs::BUT_OUTPUT_FORMAT, None::<&str>, || {
            parse_args_and_output_format(os_args(&["but", "status"]), true)
        });

        assert!(matches!(format, OutputFormat::Human { agent: true }));
    }

    #[test]
    fn detected_agent_preserves_environment_output_format() {
        let (_, format) = temp_env::with_var(envs::BUT_OUTPUT_FORMAT, Some("json"), || {
            parse_args_and_output_format(os_args(&["but", "status"]), true)
        });

        assert!(matches!(format, OutputFormat::Json));
    }

    #[test]
    fn json_after_a_command_with_its_own_flag_selects_json() {
        let (args, format) = temp_env::with_var(envs::BUT_OUTPUT_FORMAT, None::<&str>, || {
            parse_args_and_output_format(os_args(&["but", "commit", "--json"]), false)
        });

        assert!(matches!(format, OutputFormat::Json));
        let Some(Subcommands::Commit(platform)) = args.cmd else {
            panic!("expected commit");
        };
        assert!(platform.json.json, "commit has its own --json flag");
    }

    #[test]
    fn json_before_a_command_with_its_own_flag_still_selects_json() {
        let (_, format) = temp_env::with_var(envs::BUT_OUTPUT_FORMAT, None::<&str>, || {
            parse_args_and_output_format(os_args(&["but", "--json", "commit"]), false)
        });

        assert!(matches!(format, OutputFormat::Json));
    }

    #[test]
    fn json_from_the_environment_only_applies_to_commands_that_print_json() {
        let (_, format) = temp_env::with_var(envs::BUT_OUTPUT_FORMAT, Some("json"), || {
            parse_args_and_output_format(os_args(&["but", "merge", "A"]), false)
        });

        assert!(matches!(format, OutputFormat::Human { agent: false }));
    }

    #[test]
    fn json_after_a_subcommand_covers_it_when_its_parent_takes_json() {
        let (_, format) = temp_env::with_var(envs::BUT_OUTPUT_FORMAT, None::<&str>, || {
            parse_args_and_output_format(os_args(&["but", "worktree", "list", "--json"]), false)
        });

        assert!(matches!(format, OutputFormat::Json));
    }

    #[test]
    fn json_before_a_subcommand_covers_it_when_its_parent_takes_json() {
        let (_, format) = temp_env::with_var(envs::BUT_OUTPUT_FORMAT, None::<&str>, || {
            parse_args_and_output_format(os_args(&["but", "worktree", "--json", "list"]), false)
        });

        assert!(matches!(format, OutputFormat::Json));
    }

    #[test]
    fn json_before_an_external_command_leaves_it_to_dispatch() {
        let (args, format) = temp_env::with_var(envs::BUT_OUTPUT_FORMAT, None::<&str>, || {
            parse_args_and_output_format(os_args(&["but", "--json", "stauts"]), false)
        });

        assert!(matches!(args.cmd, Some(Subcommands::External(_))));
        assert!(matches!(format, OutputFormat::Human { agent: false }));
    }

    #[test]
    fn subcommand_path_names_every_level() {
        let matches = Args::command()
            .try_get_matches_from(["but", "-C", ".", "worktree", "list", "--json"])
            .unwrap();

        assert_eq!(subcommand_path(&matches), "worktree list");
    }

    #[test]
    fn detected_agent_omits_status_after_mutation_by_default() {
        let (args, _) =
            parse_args_and_output_format(os_args(&["but", "commit", "--no-message"]), true);

        assert!(
            !args.status_after,
            "detected agents must not request mutation status implicitly"
        );
    }

    #[test]
    fn detected_agent_can_request_status_after_mutation() {
        let (args, _) = parse_args_and_output_format(
            os_args(&["but", "commit", "--status-after", "--no-message"]),
            true,
        );

        assert!(
            args.status_after,
            "detected agents must retain an explicit mutation status request"
        );
    }

    #[test]
    fn detected_agent_defaults_early_help_to_agent_output() {
        let format = temp_env::with_var(envs::BUT_OUTPUT_FORMAT, None::<&str>, || {
            early_help_format(&os_args(&["but", "--help"]), true)
        });

        assert!(matches!(format, OutputFormat::Human { agent: true }));
    }
}

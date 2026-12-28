//! `--json-schema`, which prints the JSON schema of a command's `--json` output instead of running
//! the command.

use std::{any::TypeId, ffi::OsString, str::FromStr};

use clap::{CommandFactory as _, parser::ValueSource};
use schemars::{JsonSchema, Schema, SchemaGenerator};

use crate::{args::Args, utils::CliOutput};

/// A type a command can print with `--json`.
#[derive(Clone, Copy)]
pub(crate) struct JsonOutput {
    type_id: TypeId,
    schema: fn(&mut SchemaGenerator) -> Schema,
}

impl JsonOutput {
    /// The JSON that `O` prints.
    fn of<O: CliOutput>() -> JsonOutput {
        JsonOutput {
            type_id: TypeId::of::<O::Json>(),
            schema: <O::Json as JsonSchema>::json_schema,
        }
    }

    pub(crate) fn type_id(&self) -> TypeId {
        self.type_id
    }
}

/// The schema `args` asks for with `--json-schema`, or `None` if it doesn't ask for one.
///
/// `--json-schema` takes no other arguments, so this parses `args` with every requirement
/// lifted, then rejects any argument given besides `--json-schema`. Clap's `exclusive` can't do
/// this: it only checks the level of the command line the flag is on, and it doesn't lift
/// required argument groups such as the targeting flags of `but move`.
pub(crate) fn parse_request(args: &[OsString]) -> Option<Result<Schema, clap::Error>> {
    if !args.iter().any(|arg| arg == "--json-schema") {
        return None;
    }
    // A command line that doesn't parse even without requirements gets its error from the
    // regular parse.
    let matches = without_requirements(Args::command())
        .try_get_matches_from(args)
        .ok()?;
    // `--json-schema` can also be a positional value, as in `but commit -- --json-schema`.
    if !matches!(
        leaf(&matches).try_get_one::<bool>("json_schema"),
        Ok(Some(true))
    ) {
        return None;
    }
    if let Err(err) = reject_other_args(Args::command(), &matches) {
        return Some(Err(err));
    }
    let command_path = command_path(&matches);
    let outputs = outputs(&command_path)
        .expect("every command that takes `--json-schema` lists what it prints");
    Some(Ok(schema(&outputs, &command_path)))
}

/// `command` and its subcommands with no required arguments or argument groups.
///
/// `required_unless_present_any` and `required_unless_present_all` stay. No command that takes
/// `--json` uses them, and a test parses `but <command> --json-schema` for every such command.
fn without_requirements(command: clap::Command) -> clap::Command {
    let groups: Vec<clap::Id> = command
        .get_groups()
        .map(|group| group.get_id().clone())
        .collect();
    let mut command = command.arg_required_else_help(false).mut_args(|arg| {
        arg.required(false)
            .required_unless_present(clap::builder::Resettable::Reset)
    });
    for group in groups {
        command = command.mut_group(group, |group| group.required(false));
    }
    command.mut_subcommands(without_requirements)
}

/// The matches of the innermost subcommand in `matches`, or `matches` without a subcommand.
pub(crate) fn leaf(matches: &clap::ArgMatches) -> &clap::ArgMatches {
    let mut matches = matches;
    while let Some((_, sub_matches)) = matches.subcommand() {
        matches = sub_matches;
    }
    matches
}

/// The names of the subcommands in `matches`, such as `["worktree", "list"]`.
pub(crate) fn command_path(matches: &clap::ArgMatches) -> Vec<&str> {
    std::iter::successors(matches.subcommand(), |(_, matches)| matches.subcommand())
        .map(|(name, _)| name)
        .collect()
}

/// Everything the command at `command_path` can print with `--json`, or `None` if it doesn't
/// take `--json`.
///
/// Every subcommand enum has an exhaustive match here, so a new subcommand doesn't compile until
/// it says what it prints. Debug builds check every printed output against this list, and a
/// test checks that it names exactly the commands that take `--json`.
pub(crate) fn outputs(command_path: &[&str]) -> Option<Vec<JsonOutput>> {
    use crate::{
        args::SubcommandDiscriminant as Command,
        command::legacy::{
            absorb, apply, clean, commit, diff, discard, init, log, r#move, pick, pull, push,
            resolve, revert, reword, reword2, show, squash, status, switch, teardown, unapply,
            undo_redo,
        },
    };

    let (name, path) = command_path.split_first()?;
    // An external command's name doesn't parse.
    let outputs = match name.parse::<Command>().ok()? {
        Command::Status => Vec::from([
            JsonOutput::of::<status::StatusOutcome>(),
            // In resolution mode, `but status` shows the resolution's status.
            JsonOutput::of::<resolve::ConflictedFilesOutcome>(),
            JsonOutput::of::<resolve::WorkflowHelpOutcome>(),
        ]),
        Command::Init => Vec::from([JsonOutput::of::<init::InitOutcome>()]),
        Command::Clone => Vec::from([JsonOutput::of::<crate::command::clone::CloneOutcome>()]),
        Command::Diff => Vec::from([JsonOutput::of::<diff::DiffOutcome<'static>>()]),
        Command::Show => Vec::from([JsonOutput::of::<show::ShowOutcome>()]),
        Command::Log => Vec::from([JsonOutput::of::<log::LogOutcome<'static>>()]),
        Command::Commit => Vec::from([JsonOutput::of::<commit::CommitOutcome>()]),
        Command::Squash | Command::Uncommit | Command::Amend => {
            Vec::from([JsonOutput::of::<squash::SquashOutcome>()])
        }
        Command::Move | Command::Split => Vec::from([JsonOutput::of::<r#move::MoveOutcome>()]),
        Command::_Reword2 => Vec::from([JsonOutput::of::<reword2::RewordOutcome>()]),
        Command::Reword => Vec::from([JsonOutput::of::<reword::RewordOutcome>()]),
        Command::Discard => Vec::from([JsonOutput::of::<discard::DiscardOutcome>()]),
        Command::_Comment => comment_outputs(path)?,
        Command::Unapply => Vec::from([JsonOutput::of::<unapply::UnapplyOutcome>()]),
        Command::Apply => Vec::from([JsonOutput::of::<apply::ApplyOutcome>()]),
        Command::Push => Vec::from([
            JsonOutput::of::<push::DryRunOutcome>(),
            JsonOutput::of::<push::SinglePushOutcome>(),
            JsonOutput::of::<push::BatchPushOutcome>(),
        ]),
        Command::Pull => Vec::from([
            JsonOutput::of::<pull::PullOutcome>(),
            JsonOutput::of::<pull::CheckOutcome>(),
        ]),
        Command::Fetch => Vec::from([JsonOutput::of::<pull::CheckOutcome>()]),
        // `--pull` prints the pull's outcome before the clean's.
        Command::Clean => Vec::from([
            JsonOutput::of::<clean::CleanOutcome>(),
            JsonOutput::of::<pull::PullOutcome>(),
        ]),
        Command::Absorb => Vec::from([JsonOutput::of::<absorb::AbsorbOutcome>()]),
        Command::Undo | Command::Redo => {
            Vec::from([JsonOutput::of::<undo_redo::UndoRedoOutcome>()])
        }
        Command::Teardown => Vec::from([JsonOutput::of::<teardown::TeardownOutcome>()]),
        Command::Pick => Vec::from([JsonOutput::of::<pick::PickOutcome>()]),
        Command::Revert => Vec::from([JsonOutput::of::<revert::RevertOutcome>()]),
        Command::Switch => Vec::from([JsonOutput::of::<switch::SwitchOutcome>()]),
        Command::Alias => alias_outputs(path)?,
        Command::AgentLog => agentlog_outputs(path)?,
        Command::Resolve => resolve_outputs(path)?,
        Command::Oplog => oplog_outputs(path)?,
        Command::Branch => branch_outputs(path)?,
        Command::Worktree => worktree_outputs(path)?,
        Command::Config => config_outputs(path)?,
        Command::Skill => skill_outputs(path)?,
        Command::Pr => pr_outputs(path)?,
        Command::Update => update_outputs(path)?,
        Command::Agent => agent_outputs(path)?,
        #[cfg(feature = "nightly")]
        Command::_Expand => Vec::from([JsonOutput::of::<crate::command::expand::ExpandOutcome>()]),
        #[cfg(feature = "nightly")]
        Command::_Ui => ui_outputs(path)?,
        #[cfg(feature = "nightly")]
        Command::_Open => Vec::from([JsonOutput::of::<crate::command::open::gui::GuiOutcome>()]),
        Command::Merge
        | Command::Setup
        | Command::Gui
        | Command::Tui
        | Command::Edit
        | Command::RefreshRemoteData
        | Command::Mcp
        | Command::Metrics
        | Command::Completions
        | Command::Help
        | Command::Onboarding
        | Command::External => return None,
    };
    Some(outputs)
}

/// The subcommand `command_path` starts with: `Some(None)` for an empty path, and `None` for a
/// name that isn't one of `K`'s.
fn subcommand<K: FromStr>(command_path: &[&str]) -> Option<Option<K>> {
    match command_path.first() {
        None => Some(None),
        Some(name) => name.parse().ok().map(Some),
    }
}

/// [`outputs`] for `but resolve <command_path>`.
fn resolve_outputs(command_path: &[&str]) -> Option<Vec<JsonOutput>> {
    use crate::{args::resolve::SubcommandDiscriminant as Resolve, command::legacy::resolve};

    Some(match subcommand(command_path)? {
        None => Vec::from([
            JsonOutput::of::<resolve::ConflictedCommitsOutcome>(),
            JsonOutput::of::<resolve::ConflictedFilesOutcome>(),
            JsonOutput::of::<resolve::MarkedResolvedOutcome>(),
            JsonOutput::of::<resolve::AiResolutionsOutcome>(),
            JsonOutput::of::<resolve::ApplyResolutionsOutcome>(),
            JsonOutput::of::<resolve::WorkflowHelpOutcome>(),
        ]),
        Some(Resolve::Conflicts) => Vec::from([JsonOutput::of::<resolve::ListConflictsOutcome>()]),
        Some(Resolve::Apply) => Vec::from([JsonOutput::of::<resolve::ApplyResolutionsOutcome>()]),
        Some(Resolve::Status) => Vec::from([
            JsonOutput::of::<resolve::ConflictedFilesOutcome>(),
            JsonOutput::of::<resolve::WorkflowHelpOutcome>(),
        ]),
        Some(Resolve::Finish) => Vec::from([
            JsonOutput::of::<resolve::ConflictsAfterRebaseOutcome>(),
            JsonOutput::of::<resolve::WorkflowHelpOutcome>(),
        ]),
        Some(Resolve::Cancel) => Vec::from([
            JsonOutput::of::<resolve::ResolutionCancelledOutcome>(),
            JsonOutput::of::<resolve::WorkflowHelpOutcome>(),
        ]),
    })
}

/// [`outputs`] for `but oplog <command_path>`.
fn oplog_outputs(command_path: &[&str]) -> Option<Vec<JsonOutput>> {
    use crate::{args::oplog::SubcommandDiscriminant as Oplog, command::legacy::oplog};

    Some(match subcommand(command_path)? {
        None | Some(Oplog::List) => Vec::from([JsonOutput::of::<oplog::OplogOutcome>()]),
        Some(Oplog::Snapshot) => Vec::from([JsonOutput::of::<oplog::SnapshotOutcome>()]),
        Some(Oplog::Restore) => Vec::from([JsonOutput::of::<oplog::RestoreOutcome>()]),
    })
}

/// [`outputs`] for `but branch <command_path>`.
fn branch_outputs(command_path: &[&str]) -> Option<Vec<JsonOutput>> {
    use crate::{
        args::branch::SubcommandDiscriminant as Branch,
        command::{branch, legacy::branch as legacy_branch, legacy::discard},
    };

    Some(match subcommand(command_path)? {
        None | Some(Branch::List) => {
            Vec::from([JsonOutput::of::<legacy_branch::list::ListOutcome>()])
        }
        Some(Branch::Show) => Vec::from([JsonOutput::of::<legacy_branch::show::ShowOutcome>()]),
        Some(Branch::New) => Vec::from([JsonOutput::of::<legacy_branch::new::NewOutcome>()]),
        Some(Branch::Delete) => Vec::from([JsonOutput::of::<discard::DiscardOutcome>()]),
        Some(Branch::Update) => Vec::from([JsonOutput::of::<branch::update::UpdateOutcome>()]),
        // Always an error that points at `but move`.
        Some(Branch::Move) => Vec::new(),
    })
}

/// [`outputs`] for `but worktree <command_path>`.
fn worktree_outputs(command_path: &[&str]) -> Option<Vec<JsonOutput>> {
    use crate::{args::worktree::SubcommandDiscriminant as Worktree, command::worktree};

    Some(match subcommand(command_path)? {
        None | Some(Worktree::List) => Vec::from([JsonOutput::of::<worktree::list::ListOutcome>()]),
        Some(Worktree::New) => Vec::from([JsonOutput::of::<worktree::new::NewOutcome>()]),
        Some(Worktree::Recycle) => {
            Vec::from([JsonOutput::of::<worktree::recycle::RecycleOutcome>()])
        }
        Some(Worktree::Archive | Worktree::Unarchive) => {
            Vec::from([JsonOutput::of::<worktree::archive::ArchiveOutcome>()])
        }
        Some(Worktree::Remove) => Vec::from([JsonOutput::of::<worktree::remove::RemoveOutcome>()]),
    })
}

/// [`outputs`] for `but config <command_path>`.
fn config_outputs(command_path: &[&str]) -> Option<Vec<JsonOutput>> {
    use crate::{
        args::config::{
            AiSubcommandDiscriminant as Ai, ForgeSubcommandDiscriminant as Forge,
            SubcommandDiscriminant as Config, UserSubcommandDiscriminant as User,
        },
        command::config,
    };

    let path = command_path.get(1..).unwrap_or_default();
    Some(match subcommand(command_path)? {
        None => Vec::from([JsonOutput::of::<config::OverviewOutcome>()]),
        Some(Config::User) => match subcommand(path)? {
            None | Some(User::Set | User::Unset) => {
                Vec::from([JsonOutput::of::<config::UserConfigOutcome>()])
            }
        },
        Some(Config::Target) => Vec::from([JsonOutput::of::<config::TargetOutcome>()]),
        Some(Config::PushRemote) => Vec::from([JsonOutput::of::<config::PushRemoteOutcome>()]),
        Some(Config::Metrics) => Vec::from([JsonOutput::of::<config::MetricsOutcome>()]),
        Some(Config::Feature) => Vec::from([JsonOutput::of::<config::FeatureOutcome>()]),
        Some(Config::Ai) => match subcommand(path)? {
            None
            | Some(
                Ai::Show | Ai::Openai | Ai::Anthropic | Ai::Ollama | Ai::Lmstudio | Ai::Openrouter,
            ) => Vec::from([JsonOutput::of::<config::AiConfigOutcome>()]),
        },
        Some(Config::Forge) => match subcommand(path)? {
            None | Some(Forge::ListUsers) => {
                Vec::from([JsonOutput::of::<config::ForgeAccountsOutcome>()])
            }
            // Signing in needs a terminal, so it never prints JSON.
            Some(Forge::Auth) => Vec::new(),
            Some(Forge::Forget) => Vec::from([JsonOutput::of::<config::ForgetOutcome>()]),
            Some(Forge::GithubStacks) => {
                Vec::from([JsonOutput::of::<config::GithubStacksOutcome>()])
            }
            #[cfg(feature = "nightly")]
            Some(Forge::_Move) => Vec::from([JsonOutput::of::<
                crate::command::legacy::forge::move_repo::MoveOutcome,
            >()]),
        },
    })
}

/// [`outputs`] for `but skill <command_path>`.
fn skill_outputs(command_path: &[&str]) -> Option<Vec<JsonOutput>> {
    use crate::{args::skill::SubcommandDiscriminant as Skill, command::skill};

    Some(match subcommand(command_path)? {
        None | Some(Skill::Reference | Skill::Concepts | Skill::Examples) => {
            Vec::from([JsonOutput::of::<skill::DocOutcome>()])
        }
        Some(Skill::Install) => Vec::from([JsonOutput::of::<skill::InstallOutcome>()]),
        // `--update` prints each installation it updates before the check.
        Some(Skill::Check) => Vec::from([
            JsonOutput::of::<skill::CheckOutcome>(),
            JsonOutput::of::<skill::InstallOutcome>(),
        ]),
    })
}

/// [`outputs`] for `but alias <command_path>`.
fn alias_outputs(command_path: &[&str]) -> Option<Vec<JsonOutput>> {
    use crate::{args::alias::SubcommandDiscriminant as Alias, command::alias};

    Some(match subcommand(command_path)? {
        None | Some(Alias::List | Alias::Add | Alias::Remove) => {
            Vec::from([JsonOutput::of::<alias::AliasOutcome>()])
        }
    })
}

/// [`outputs`] for `but _comment <command_path>`.
fn comment_outputs(command_path: &[&str]) -> Option<Vec<JsonOutput>> {
    use crate::{args::comment::SubcommandDiscriminant as Comment, command::comment};

    Some(match subcommand(command_path)? {
        // `but _comment` can't run without a subcommand.
        None => return None,
        Some(Comment::List | Comment::Archive | Comment::Add) => {
            Vec::from([JsonOutput::of::<comment::CommentOutcome>()])
        }
    })
}

/// [`outputs`] for `but agentlog <command_path>`.
fn agentlog_outputs(command_path: &[&str]) -> Option<Vec<JsonOutput>> {
    use but_agentlog::CommandDiscriminant as AgentLog;

    Some(match subcommand(command_path)? {
        // `but agentlog` can't run without a subcommand.
        None => return None,
        Some(
            AgentLog::Hook | AgentLog::Show | AgentLog::Skim | AgentLog::Publish | AgentLog::Sync,
        ) => Vec::from([JsonOutput::of::<crate::AgentLogOutcome>()]),
    })
}

/// [`outputs`] for `but pr <command_path>`.
fn pr_outputs(command_path: &[&str]) -> Option<Vec<JsonOutput>> {
    use crate::{args::forge::pr::SubcommandDiscriminant as Pr, command::legacy::forge};

    match subcommand(command_path)? {
        Some(Pr::New) => Some(Vec::from([JsonOutput::of::<
            forge::review::CreateReviewOutcome,
        >()])),
        None | Some(Pr::AutoMerge | Pr::SetDraft | Pr::SetReady | Pr::Template) => None,
    }
}

/// [`outputs`] for `but update <command_path>`.
fn update_outputs(command_path: &[&str]) -> Option<Vec<JsonOutput>> {
    use crate::{args::update::SubcommandDiscriminant as Update, command::update};

    match subcommand(command_path)? {
        Some(Update::Check | Update::Suppress) => {
            Some(Vec::from([JsonOutput::of::<update::UpdateOutcome>()]))
        }
        // `but update` can't run without a subcommand.
        None => None,
        #[cfg(all(unix, not(feature = "packaged-but-distribution")))]
        Some(Update::Install) => None,
    }
}

/// [`outputs`] for `but agent <command_path>`.
fn agent_outputs(command_path: &[&str]) -> Option<Vec<JsonOutput>> {
    use crate::{args::agent::SubcommandDiscriminant as Agent, command::agent};

    match subcommand(command_path)? {
        Some(Agent::Setup) => Some(Vec::from([JsonOutput::of::<agent::PolicyOutcome>()])),
        Some(Agent::Uninstall) => Some(Vec::from([JsonOutput::of::<
            agent::uninstall::UninstallOutcome,
        >()])),
        None => None,
    }
}

/// [`outputs`] for `but _ui <command_path>`.
#[cfg(feature = "nightly")]
fn ui_outputs(command_path: &[&str]) -> Option<Vec<JsonOutput>> {
    use crate::args::ui::SubcommandDiscriminant as Ui;

    Some(match subcommand(command_path)? {
        // `but _ui` can't run without a subcommand.
        None => return None,
        Some(
            Ui::State
            | Ui::Actions
            | Ui::Dispatch
            | Ui::Select
            | Ui::Focus
            | Ui::Type
            | Ui::Open
            | Ui::Close
            | Ui::Read,
        ) => Vec::from([JsonOutput::of::<crate::command::ui::UiOutcome>()]),
    })
}

/// The schema of `outputs`, titled after the command at `command_path`, such as
/// `["worktree", "list"]`.
pub(crate) fn schema(outputs: &[JsonOutput], command_path: &[&str]) -> Schema {
    // Schemars describes what deserializes by default, which makes `Option` fields optional,
    // though serialization always writes them unless they are skipped.
    let mut generator = schemars::generate::SchemaSettings::default()
        .for_serialize()
        .into_generator();
    let body = match outputs {
        [] => schemars::json_schema!({
            "description": "This command prints no JSON.",
            "not": {},
        }),
        [output] => (output.schema)(&mut generator),
        outputs => {
            let any_of: Vec<Schema> = outputs
                .iter()
                .map(|output| (output.schema)(&mut generator))
                .collect();
            schemars::json_schema!({ "anyOf": any_of })
        }
    };

    let mut root = schemars::json_schema!({
        "$schema": generator.settings().meta_schema,
        "title": title(command_path),
    });
    let root_object = root.ensure_object();
    if let Some(body) = body.as_object() {
        for (key, value) in body {
            root_object
                .entry(key.clone())
                .or_insert_with(|| value.clone());
        }
    }
    let definitions = generator.take_definitions(true);
    if !definitions.is_empty() {
        root_object.insert("$defs".into(), definitions.into());
    }
    root
}

/// `["worktree", "list"]` becomes `WorktreeListOutcome`.
fn title(command_path: &[&str]) -> String {
    let mut title = String::new();
    for word in command_path.iter().flat_map(|name| name.split(['-', '_'])) {
        let mut chars = word.chars();
        if let Some(first) = chars.next() {
            title.extend(first.to_uppercase());
            title.push_str(chars.as_str());
        }
    }
    title.push_str("Outcome");
    title
}

/// Reject every argument on the command line other than `--json-schema`, at every level of
/// the subcommands in `matches`.
fn reject_other_args(
    mut root: clap::Command,
    matches: &clap::ArgMatches,
) -> Result<(), clap::Error> {
    // Naming an argument in the error needs a built command.
    root.build();
    let mut command = &root;
    let mut matches = matches;
    loop {
        // Clap copies a global argument such as `--json-schema` itself to every level.
        let given = command.get_arguments().find(|arg| {
            arg.get_id() != "json_schema"
                && matches.value_source(arg.get_id().as_str()) == Some(ValueSource::CommandLine)
        });
        if let Some(arg) = given {
            return Err(command.clone().error(
                clap::error::ErrorKind::ArgumentConflict,
                format!("the argument '--json-schema' cannot be used with '{arg}'"),
            ));
        }
        let Some((name, sub_matches)) = matches.subcommand() else {
            return Ok(());
        };
        let Some(subcommand) = command.find_subcommand(name) else {
            return Ok(());
        };
        command = subcommand;
        matches = sub_matches;
    }
}

#[cfg(test)]
mod tests {
    use clap::CommandFactory as _;

    use crate::args::Args;

    /// The paths of `command`'s subcommands at every depth, and whether each takes `--json`.
    fn json_flags(command: &clap::Command, path: &[String], out: &mut Vec<(Vec<String>, bool)>) {
        for subcommand in command.get_subcommands() {
            if subcommand.get_name() == "help" {
                continue;
            }
            let mut path = path.to_vec();
            path.push(subcommand.get_name().to_owned());
            let takes_json = subcommand
                .get_arguments()
                .any(|arg| arg.get_id() == "json_schema");
            out.push((path.clone(), takes_json));
            json_flags(subcommand, &path, out);
        }
    }

    #[test]
    fn every_command_that_takes_json_lists_its_outputs() {
        let mut root = Args::command();
        root.build();
        let mut commands = Vec::new();
        json_flags(&root, &[], &mut commands);

        let mismatched: Vec<_> = commands
            .into_iter()
            .filter(|(path, takes_json)| {
                let runs_with_json = *takes_json && !subcommand_is_required(&root, path);
                let path: Vec<&str> = path.iter().map(String::as_str).collect();
                super::outputs(&path).is_some() != runs_with_json
            })
            .collect();
        assert_eq!(
            mismatched,
            Vec::new(),
            "`outputs` lists exactly the commands that can run with `--json`"
        );
    }

    #[test]
    fn every_command_name_parses_as_a_subcommand_discriminant() {
        let mut root = Args::command();
        root.build();
        let unparsed: Vec<&str> = root
            .get_subcommands()
            .map(clap::Command::get_name)
            .filter(|name| name.parse::<crate::args::SubcommandDiscriminant>().is_err())
            .collect();
        assert_eq!(unparsed, Vec::<&str>::new());
    }

    #[test]
    fn every_command_that_takes_json_prints_its_schema_without_arguments() {
        let mut root = Args::command();
        root.build();
        let mut commands = Vec::new();
        json_flags(&root, &[], &mut commands);

        let failing: Vec<_> = commands
            .into_iter()
            .filter(|(path, takes_json)| {
                let mut args = Vec::from([std::ffi::OsString::from("but")]);
                args.extend(path.iter().map(std::ffi::OsString::from));
                args.push("--json-schema".into());
                *takes_json
                    && !subcommand_is_required(&root, path)
                    && !matches!(super::parse_request(&args), Some(Ok(_)))
            })
            .map(|(path, _)| path)
            .collect();
        assert_eq!(failing, Vec::<Vec<String>>::new());
    }

    /// Whether the command at `path` can only run with a subcommand, like `but agentlog`.
    fn subcommand_is_required(root: &clap::Command, path: &[String]) -> bool {
        let mut command = root;
        for name in path {
            command = command
                .find_subcommand(name)
                .expect("the path comes from the tree");
        }
        command.is_subcommand_required_set()
    }

    #[test]
    fn title_joins_the_command_path() {
        assert_eq!(super::title(&["worktree", "list"]), "WorktreeListOutcome");
        assert_eq!(
            super::title(&["config", "push-remote"]),
            "ConfigPushRemoteOutcome"
        );
        assert_eq!(super::title(&["_reword2"]), "Reword2Outcome");
    }
}

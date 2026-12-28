use super::*;

use crate::{
    args::{Subcommands, agent, branch, config, update},
    bad_input,
};

use crate::args::commit;

use crate::args::atoms::CliIdArg;

fn prop<'a>(props: &'a [(String, serde_json::Value)], key: &str) -> Option<&'a serde_json::Value> {
    props
        .iter()
        .find_map(|(prop_key, value)| (prop_key.as_str() == key).then_some(value))
}

fn assert_command(subcommand: Subcommands, expected: &str) {
    assert_eq!(
        Event::new(EventKind::Cli(subcommand.to_metrics_command())).props["command"],
        serde_json::json!(expected)
    );
}

#[test]
fn experimental_metric_names_require_nightly() {
    assert_eq!(
        CommandName::from_str("expand", false).is_ok(),
        cfg!(feature = "nightly"),
        "expand metrics must only be accepted in nightly builds"
    );
    assert_eq!(
        serde_json::from_value::<CommandName>(serde_json::json!("expand")).is_ok(),
        cfg!(feature = "nightly"),
        "serialized expand metrics must follow the same feature gate"
    );
    assert!(
        CommandName::from_str("open", false).is_ok(),
        "open metrics are also used by the stable open command"
    );
}

#[test]
fn metrics_use_invoked_command_names() {
    assert_command(
        Subcommands::Update(update::Platform {
            cmd: update::Subcommands::Check {
                json: Default::default(),
            },
        }),
        "updateCheck",
    );
    assert_command(
        Subcommands::Update(update::Platform {
            cmd: update::Subcommands::Suppress {
                days: 7,
                json: Default::default(),
            },
        }),
        "updateSuppress",
    );
    assert_command(
        Subcommands::Agent(agent::Platform {
            cmd: Some(agent::Subcommands::Setup {
                print: false,
                stub: false,
                json: Default::default(),
            }),
        }),
        "agentSetup",
    );
    // Bare `but agent` (no subcommand) maps to the same metric.
    assert_command(
        Subcommands::Agent(agent::Platform { cmd: None }),
        "agentSetup",
    );
    assert_command(
        Subcommands::Branch(branch::Platform {
            cmd: None,
            json: Default::default(),
        }),
        "branchList",
    );
    assert_command(
        Subcommands::Move(crate::args::r#move::Platform {
            switch: false,
            branch: Some(Some(CliIdArg("main".to_owned()))),
            above: None,
            below: None,
            unstack: false,
            message: None,
            file: None,
            sources: Vec::from([CliIdArg("ci".to_owned())]),
            allow_merged: Default::default(),
            json: Default::default(),
        }),
        "move",
    );

    #[cfg(all(unix, not(feature = "packaged-but-distribution")))]
    assert_command(
        Subcommands::Update(update::Platform {
            cmd: update::Subcommands::Install {
                target: Some("0.20.0".into()),
            },
        }),
        "updateInstall",
    );

    assert_command(
        Subcommands::Amend(crate::args::amend::Platform {
            target: Some(CliIdArg("c1".into())),
            sources: vec![CliIdArg("a1".into())],
            allow_merged: Default::default(),
            json: Default::default(),
        }),
        "amend",
    );
}

#[test]
fn formerly_unknown_commands_use_explicit_names() {
    #[cfg(feature = "nightly")]
    assert_command(
        Subcommands::_Expand {
            cli_id: CliIdArg("c1".into()),
            json: Default::default(),
        },
        "expand",
    );
    assert_command(
        Subcommands::Config(config::Platform {
            cmd: None,
            json: Default::default(),
        }),
        "config",
    );
    assert_command(
        Subcommands::Config(config::Platform {
            cmd: Some(config::Subcommands::User { cmd: None }),
            json: Default::default(),
        }),
        "config",
    );
    assert_command(
        Subcommands::Config(config::Platform {
            cmd: Some(config::Subcommands::Metrics { status: None }),
            json: Default::default(),
        }),
        "config",
    );

    assert_command(
        Subcommands::Teardown {
            checkout_to: None,
            json: Default::default(),
        },
        "teardown",
    );
}

#[test]
fn formerly_unclassified_commands_have_explicit_names() {
    let commands = [
        (
            Subcommands::_Comment(crate::args::comment::Platform {
                cmd: crate::args::comment::Subcommands::List {
                    wait: false,
                    timeout: 60,
                },
                json: Default::default(),
            }),
            "comment",
        ),
        (Subcommands::Completions { shell: None }, "completions"),
        (Subcommands::Help { topic: None }, "help"),
        (Subcommands::Onboarding, "onboarding"),
        (
            Subcommands::Mcp(crate::args::mcp::Platform {
                cmd: crate::args::mcp::Subcommands::Serve,
            }),
            "mcp",
        ),
        (
            Subcommands::Metrics {
                command_name: CommandName::Status,
                props: "{}".into(),
            },
            "metrics",
        ),
        (
            Subcommands::AgentLog {
                cmd: but_agentlog::Command::Sync,
                json: Default::default(),
            },
            "agentLog",
        ),
    ];

    for (command, expected) in commands {
        assert_command(command, expected);
    }
}

#[test]
fn extra_props_keep_useful_source_and_target_kinds() {
    let moved = Subcommands::Move(crate::args::r#move::Platform {
        switch: false,
        branch: Some(Some(CliIdArg("main".to_owned()))),
        above: None,
        below: None,
        unstack: false,
        message: None,
        file: None,
        sources: Vec::from([CliIdArg("ci".to_owned())]),
        allow_merged: Default::default(),
        json: Default::default(),
    });
    let props = moved.to_metrics_extra_props();
    assert_eq!(
        prop(&props, "sourceKind"),
        Some(&serde_json::json!("commitOrBranch"))
    );
    assert_eq!(
        prop(&props, "targetKind"),
        Some(&serde_json::json!("commitOrBranchOrUnassigned"))
    );
}

#[test]
fn commit_extra_props_describe_targeting_and_selection_without_ids() {
    let cases = [
        (
            Some(Some("private-branch")),
            None,
            None,
            false,
            false,
            0,
            "namedBranch",
            "allChanges",
        ),
        (
            Some(None),
            None,
            None,
            false,
            true,
            0,
            "generatedBranch",
            "empty",
        ),
        (
            None,
            Some("private-commit"),
            None,
            true,
            false,
            0,
            "above",
            "interactive",
        ),
        (
            None,
            None,
            Some("private-commit"),
            false,
            false,
            2,
            "below",
            "explicitChanges",
        ),
    ];

    for (branch, above, below, interactive, empty, change_count, target, selection) in cases {
        let command = Subcommands::Commit(commit::Platform {
            message: Some(vec!["private message".into()]),
            no_message: false,
            file: None,
            branch: branch.map(|name| name.map(|name| CliIdArg(name.into()))),
            above: above.map(|value| CliIdArg(value.into())),
            below: below.map(|value| CliIdArg(value.into())),
            empty,
            interactive,
            changes: (0..change_count)
                .map(|index| CliIdArg(format!("private-change-{index}")))
                .collect(),
            no_hooks: false,
            allow_merged: Default::default(),
            switch: false,
            json: Default::default(),
        });
        let props = command.to_metrics_extra_props();

        assert_eq!(prop(&props, "targetMode"), Some(&serde_json::json!(target)));
        assert_eq!(
            prop(&props, "selectionMode"),
            Some(&serde_json::json!(selection))
        );
        let json = serde_json::to_string(&props).expect("metric props serialize");
        assert!(
            !json.contains("private"),
            "metric props must not contain user IDs"
        );
    }
}

#[test]
fn external_extra_props_include_sanitized_subcommand() {
    let props = Subcommands::External(vec![" typo-OK ".into()]).to_metrics_extra_props();
    assert_eq!(
        prop(&props, "externalSubcommand"),
        Some(&serde_json::json!("typo-OK"))
    );

    let props = Subcommands::External(vec!["/tmp/private".into()]).to_metrics_extra_props();
    assert_eq!(
        prop(&props, "externalSubcommand"),
        Some(&serde_json::json!(INVALID_UNRECOGNIZED_SUBCOMMAND))
    );

    let props = Subcommands::External(vec!["customer123".into()]).to_metrics_extra_props();
    assert_eq!(
        prop(&props, "externalSubcommand"),
        Some(&serde_json::json!(INVALID_UNRECOGNIZED_SUBCOMMAND))
    );
}

#[test]
fn internal_errors_omit_private_details() {
    let result = Err::<(), CliError>(
        anyhow::anyhow!("private-branch-name failed")
            .context("private-path failed")
            .into(),
    );
    let props = Props::from_cli_error_result(std::time::Instant::now(), &result);

    assert_eq!(props.values["error"], "Internal error");
    assert_eq!(props.values["errorKind"], "internal");
    assert!(!props.values.contains_key("errorMessage"));
    assert!(!props.values.contains_key("errorRoot"));
    assert!(!props.as_json_string().contains("private-branch-name"));
    assert!(!props.as_json_string().contains("private-path"));
}

#[test]
fn internal_errors_and_preconditions_report_the_line_that_left_the_command() {
    fn internal() -> anyhow::Result<()> {
        anyhow::bail!("private failure")
    }
    fn precondition() -> anyhow::Result<()> {
        but_error::bail_precondition!("private refusal")
    }
    let line = line!() + 2;
    fn command(step: fn() -> anyhow::Result<()>) -> crate::CliResult<()> {
        step()?;
        Ok(())
    }
    let site = format!("{}:{line}", file!().replace('\\', "/"));

    for (step, kind) in [
        (internal as fn() -> anyhow::Result<()>, "internal"),
        (precondition, "badInput"),
    ] {
        let result = command(step).map_err(|err| err.context("private context"));
        let props = Props::from_cli_error_result(std::time::Instant::now(), &result);

        assert_eq!(props.values["errorKind"], kind);
        assert_eq!(props.values["errorSite"], site.as_str(), "{kind}");
    }
}

#[test]
fn internal_errors_report_the_class_of_their_cause_without_the_path() {
    let missing = std::fs::read("private-path").unwrap_err();
    let result = Err::<(), CliError>(
        anyhow::Error::new(missing)
            .context("Could not read private-path")
            .into(),
    );
    let props = Props::from_cli_error_result(std::time::Instant::now(), &result);

    assert_eq!(
        props.values["errorClass"], "NotFound",
        "the context above the cause doesn't hide what kind of failure it is"
    );
    assert!(
        !props.as_json_string().contains("private-path"),
        "the class is a fixed word, so it leaves out what the error's text names"
    );
}

#[test]
fn errors_carried_through_a_callback_report_the_line_that_raised_them() {
    fn run_callback(callback: impl FnOnce() -> anyhow::Result<()>) -> anyhow::Result<()> {
        callback()
    }
    fn internal() -> crate::CliResult<()> {
        Err(anyhow::anyhow!("private failure"))?
    }
    fn refusal() -> crate::CliResult<()> {
        Err(bad_input("private refusal").into())
    }
    let raised_by = |step: fn() -> crate::CliResult<()>| step().unwrap_err().site();

    for (step, kind) in [
        (internal as fn() -> crate::CliResult<()>, "internal"),
        (refusal, "badInput"),
    ] {
        let result = run_callback(|| step().map_err(CliError::carry)).map_err(|err| err.into());
        let props = Props::from_cli_error_result(std::time::Instant::now(), &result);

        assert_eq!(
            props.values["errorKind"], kind,
            "the callback's error is still the one that was raised"
        );
        assert_eq!(
            props.values["errorSite"],
            raised_by(step).unwrap(),
            "{kind}: it keeps the line that raised it, not the one that left the callback"
        );
    }
}

#[test]
fn initialization_errors_use_distinct_kind_without_private_details() {
    let result = Err::<(), _>(CliError::Initialization(
        anyhow::anyhow!("No git repository found at /Users/alice/secret-client"),
        std::panic::Location::caller(),
    ));

    let props = Props::from_cli_error_result(std::time::Instant::now(), &result);

    assert_eq!(props.values["errorKind"], "initialization");
    assert!(
        !props.as_json_string().contains("secret-client"),
        "initialization failures must stay low-cardinality"
    );
}

#[test]
fn explained_commit_rejections_omit_private_details() {
    let result = Err::<(), CliError>(
        anyhow::Error::new(crate::utils::rejection::ExplainedRejection(
            "Cannot commit private/path on private-branch".to_string(),
        ))
        .into(),
    );

    let props = Props::from_cli_error_result(std::time::Instant::now(), &result);

    assert_eq!(props.values["error"], "Command rejection");
    assert_eq!(props.values["errorKind"], "commandRejection");
    assert_eq!(props.values["errorCode"], "changesRejected");
    assert_eq!(props.values["retryable"], false);
    assert_eq!(props.values["stateChanged"], false);
    assert!(!props.values.contains_key("errorMessage"));
    assert!(!props.values.contains_key("errorRoot"));
    assert!(!props.as_json_string().contains("private/path"));
    assert!(!props.as_json_string().contains("private-branch"));
}

#[test]
fn command_failures_do_not_guess_mutation_outcomes() {
    let result = Err::<(), CliError>(anyhow::anyhow!("private failure").into());
    let props = Props::from_cli_error_result(std::time::Instant::now(), &result);

    assert!(!props.values.contains_key("agentSetupOutcome"));
}

#[test]
fn cli_error_metrics_use_low_cardinality_failure_details() {
    let bad_input_result = Err::<(), _>(
        bad_input("Branch 'branch-with-private-name' not found")
            .arg_name("<BRANCH>")
            .arg_value("another-private-branch-name")
            .hint("Use a branch name")
            .into(),
    );

    let props = Props::from_cli_error_result(std::time::Instant::now(), &bad_input_result);

    assert_eq!(props.values["errorKind"], "badInput");
    assert_eq!(props.values["error"], "Bad input");
    assert!(!props.values.contains_key("errorMessage"));
    assert_eq!(props.values["badInputArgName"], "<BRANCH>");
    assert_eq!(props.values["badInputHasHint"], true);
    assert!(
        props.values["errorSite"]
            .as_str()
            .expect("metric value is a string")
            .starts_with(&format!("{}:", file!().replace('\\', "/"))),
        "the site is where the bad input was raised, not where `BadInput` is defined"
    );
    assert!(!props.values.contains_key("errorCode"));
    assert!(!props.as_json_string().contains("branch-with-private-name"));
    assert!(
        !props
            .as_json_string()
            .contains("another-private-branch-name")
    );

    let coded_result = Err::<(), _>(
        bad_input("No git repository found")
            .code("NoGitRepository")
            .into(),
    );
    let props = Props::from_cli_error_result(std::time::Instant::now(), &coded_result);
    assert_eq!(props.values["errorCode"], "NoGitRepository");

    let external_result = Err::<(), _>(CliError::ExternalCommandNotFound("typo".into()));
    let props = Props::from_cli_error_result(std::time::Instant::now(), &external_result);

    assert_eq!(props.values["error"], "Unrecognized subcommand");
    assert_eq!(props.values["errorKind"], "externalCommandNotFound");
    assert_eq!(props.values["unrecognizedSubcommand"], "typo");
    assert!(!props.values.contains_key("errorMessage"));

    let external_result = Err::<(), _>(CliError::ExternalCommandFailed(42));
    let props = Props::from_cli_error_result(std::time::Instant::now(), &external_result);
    assert_eq!(props.values["error"], "External command failed");
    assert_eq!(props.values["errorKind"], "externalCommandFailed");

    let external_result = Err::<(), _>(CliError::ExternalCommandNotFound(" typo-123_OK ".into()));
    let props = Props::from_cli_error_result(std::time::Instant::now(), &external_result);
    assert_eq!(props.values["unrecognizedSubcommand"], "typo-123_OK");

    let external_result = Err::<(), _>(CliError::ExternalCommandNotFound("/tmp/private".into()));
    let props = Props::from_cli_error_result(std::time::Instant::now(), &external_result);
    assert_eq!(
        props.values["unrecognizedSubcommand"],
        INVALID_UNRECOGNIZED_SUBCOMMAND
    );
    assert!(!props.as_json_string().contains("/tmp/private"));

    let long_command = "a".repeat(UNRECOGNIZED_SUBCOMMAND_MAX_CHARS + 1);
    let external_result = Err::<(), _>(CliError::ExternalCommandNotFound(long_command.into()));
    let props = Props::from_cli_error_result(std::time::Instant::now(), &external_result);
    assert_eq!(
        props.values["unrecognizedSubcommand"]
            .as_str()
            .expect("metric value is a string")
            .len(),
        UNRECOGNIZED_SUBCOMMAND_MAX_CHARS
    );
}

#[test]
fn parse_errors_name_the_command_reason_and_flag_without_user_text() {
    use clap::Parser;

    let cases = [
        // `-a` was removed from `branch new`.
        (
            "branch new -a private-name",
            "branchNew",
            "UnknownArgument",
            Some("-a"),
        ),
        // An unknown subcommand reports its parent's default command.
        (
            "worktree create private-name",
            "worktreeList",
            "InvalidSubcommand",
            None,
        ),
        // An unexpected positional is the user's own text.
        ("status private-name", "status", "UnknownArgument", None),
        // The command can't be built without its required argument.
        (
            "uncommit",
            "uncommit",
            "MissingRequiredArgument",
            Some("<SOURCES>..."),
        ),
    ];
    for (line, command, code, arg_name) in cases {
        let args: Vec<std::ffi::OsString> =
            format!("but {line}").split(' ').map(Into::into).collect();
        let err = crate::args::Args::try_parse_from(&args).expect_err("the line is rejected");

        let (actual_command, props) = parse_error_event(&args, &err, false).expect("an event");

        assert_eq!(serde_json::json!(actual_command), command, "{line}");
        assert_eq!(props.values["errorKind"], "parseError", "{line}");
        assert_eq!(props.values["errorCode"], code, "{line}");
        assert_eq!(
            props
                .values
                .get("badInputArgName")
                .and_then(|name| name.as_str()),
            arg_name,
            "{line}"
        );
        assert!(!props.as_json_string().contains("private"), "{line}");
    }

    let args: Vec<std::ffi::OsString> = ["but", "metrics", "--bogus"].map(Into::into).into();
    let err = crate::args::Args::try_parse_from(&args).expect_err("the line is rejected");
    assert!(
        parse_error_event(&args, &err, false).is_none(),
        "the metrics transport must not report its own failures"
    );
}

#[test]
fn rejected_subcommand_words_are_kept_unless_they_look_like_a_name() {
    use clap::Parser;

    for (line, word) in [
        ("branch create", Some("create")),
        ("branch private-name", Some(INVALID_UNRECOGNIZED_SUBCOMMAND)),
        ("branch Private", Some(INVALID_UNRECOGNIZED_SUBCOMMAND)),
        ("status private-name", None),
    ] {
        let args: Vec<std::ffi::OsString> =
            format!("but {line}").split(' ').map(Into::into).collect();
        let err = crate::args::Args::try_parse_from(&args).expect_err("the line is rejected");

        let (_, props) = parse_error_event(&args, &err, false).expect("an event");

        assert_eq!(
            props
                .values
                .get("unrecognizedSubcommand")
                .and_then(|word| word.as_str()),
            word,
            "{line}"
        );
        assert!(!props.as_json_string().contains("rivate"), "{line}");
    }
}

#[test]
fn change_count_buckets_are_low_cardinality() {
    let values = [0, 1, 2, 3, 4, 10, 11, 100].map(change_count_bucket);
    assert_eq!(
        values,
        [
            "0", "1", "2to3", "2to3", "4to10", "4to10", "11plus", "11plus"
        ]
    );
}

#[test]
fn agent_setup_outcome_properties_are_centralized() {
    use crate::command::CommandOutcome;

    let mut ctx = OneshotMetricsContext::new(CommandName::AgentSetup, Vec::new(), ".".into());
    ctx.record_outcome(&CommandOutcome::AgentSetupCompleted {
        manual_instructions_required: true,
    });

    assert_eq!(
        prop(&ctx.extra_props, "agentSetupOutcome"),
        Some(&serde_json::json!("completedWithManualStep"))
    );
    assert_eq!(
        prop(&ctx.extra_props, "agentSetupManualInstructionsRequired"),
        Some(&serde_json::json!(true))
    );

    for (outcome, expected) in [
        (CommandOutcome::AgentSetupPrintOnly, "printOnly"),
        (CommandOutcome::AgentSetupCancelled, "cancelled"),
    ] {
        let mut ctx = OneshotMetricsContext::new(CommandName::AgentSetup, Vec::new(), ".".into());
        ctx.record_outcome(&outcome);
        assert_eq!(
            prop(&ctx.extra_props, "agentSetupOutcome"),
            Some(&serde_json::json!(expected))
        );
    }
}

#[test]
fn commit_outcome_properties_are_low_cardinality() {
    use crate::{
        command::legacy::commit::{BranchNameTarget, CommitOutcome},
        id::CommitId,
    };

    let branch_name = gix::refs::FullName::try_from("refs/heads/private-branch").unwrap();
    let outcome = CommitOutcome {
        new_commit: CommitId {
            commit_id: gix::ObjectId::null(gix::hash::Kind::Sha1),
            change_id: None,
        },
        branch_name: Some(BranchNameTarget::New(branch_name)),
        changed_path_count: 11,
        post_commit_hook_failure: None,
        hook_time: std::time::Duration::from_millis(1500),
    };
    let mut ctx = OneshotMetricsContext::new(CommandName::Commit, Vec::new(), ".".into());
    ctx.record_outcome(&crate::command::CommandOutcome::Commit(outcome));

    assert_eq!(
        prop(&ctx.extra_props, "createdBranch"),
        Some(&serde_json::json!(true))
    );
    assert_eq!(
        prop(&ctx.extra_props, "resolvedTargetKind"),
        Some(&serde_json::json!("newBranch"))
    );
    assert_eq!(
        prop(&ctx.extra_props, "changedPathCountBucket"),
        Some(&serde_json::json!("11plus"))
    );
    assert_eq!(
        prop(&ctx.extra_props, "hookDurationMs"),
        Some(&serde_json::json!(1500)),
        "the hook time is in milliseconds"
    );
    assert_eq!(
        prop(&ctx.extra_props, "stateChanged"),
        Some(&serde_json::json!(true))
    );
    let serialized = serde_json::to_string(&ctx.extra_props).unwrap();
    assert!(!serialized.contains("private-branch"));
    assert!(!serialized.contains("0000000000000000000000000000000000000000"));
}

#[test]
fn workspace_shape_never_initializes_a_project() {
    but_testsupport::isolated_app_data_dir(|| {
        let tmp = tempfile::tempdir().expect("tempdir");
        let repo_dir = tmp.path().join("repo");
        gix::init(&repo_dir).expect("init plain repo");
        let mut event = Event::new(EventKind::Cli(CommandName::Commit));

        add_workspace_shape(&mut event, &repo_dir);
        let data_dir = repo_dir.join(".git/gitbutler");
        assert!(!data_dir.exists());
        assert!(!event.props.contains_key("totalLanesInWorkspace"));

        std::fs::create_dir(&data_dir).expect("create project data dir");
        add_workspace_shape(&mut event, &repo_dir);
        assert_eq!(
            std::fs::read_dir(&data_dir).expect("read data dir").count(),
            0
        );
        assert!(!event.props.contains_key("totalLanesInWorkspace"));

        let db = but_db::DbHandle::db_file_path(&data_dir);
        std::fs::write(&db, []).expect("create an unmigrated database");
        add_workspace_shape(&mut event, &repo_dir);
        assert_eq!(
            std::fs::metadata(db).expect("read database size").len(),
            0,
            "metrics must leave an existing unmigrated database alone"
        );
    });
}

#[test]
fn workspace_shape_counts_lanes_and_stacked_branches() {
    but_testsupport::isolated_app_data_dir(|| {
        let sandbox =
            but_testsupport::Sandbox::open_or_init_scenario_with_target_and_default_settings(
                "one-stack-three-dependent-branches",
            );
        let repo = sandbox.open_repo();
        let workdir = repo.workdir().expect("scenario is not bare").to_owned();
        but_db::DbHandle::new_in_directory(repo.git_dir().join("gitbutler"))
            .expect("create project db");

        let mut event = Event::new(EventKind::Cli(CommandName::Commit));
        add_workspace_shape(&mut event, &workdir);

        assert_eq!(event.props["totalLanesInWorkspace"], serde_json::json!(1));
        assert_eq!(
            event.props["totalBranchesInWorkspace"],
            serde_json::json!(3)
        );
        assert_eq!(event.props["maxBranchesPerLane"], serde_json::json!(3));
    });
}

#[test]
fn checkout_context_names_the_checkout_kind_and_workspace_mode() {
    let sandbox =
        but_testsupport::Sandbox::open_with_default_settings("one-stack-three-dependent-branches");
    // Worktrees made after the sandbox copy, as copied ones point back into the fixture.
    sandbox.invoke_bash(
        "git worktree add -q .git/gitbutler/test-worktrees/linked A
         git worktree add -q --detach .git/gitbutler/test-worktrees/detached B",
    );
    let main = sandbox.projects_root().to_owned();
    let worktrees = main.join(".git/gitbutler/test-worktrees");
    let context = |dir: &Path| {
        let mut event = Event::new(EventKind::Cli(CommandName::Status));
        add_checkout_context(&mut event, dir);
        (
            event.props.get("checkoutKind").cloned(),
            event.props.get("workspaceMode").cloned(),
        )
    };
    let props = |checkout: &str, mode: &str| {
        (
            Some(serde_json::json!(checkout)),
            Some(serde_json::json!(mode)),
        )
    };

    assert_eq!(context(&main), props("main", "workspace"));
    assert_eq!(
        context(&worktrees.join("linked")),
        props("linkedWorktree", "workspace"),
        "a linked worktree reports the main worktree's mode, not its own branch"
    );
    assert_eq!(
        context(&worktrees.join("detached")),
        props("detachedWorktree", "workspace")
    );

    sandbox.invoke_bash("git symbolic-ref HEAD refs/heads/gitbutler/edit");
    assert_eq!(
        context(&main),
        props("main", "workspace"),
        "edit mode is part of the workspace"
    );

    sandbox.invoke_bash(
        "git symbolic-ref HEAD refs/heads/gitbutler/workspace
         git checkout -q main",
    );
    assert_eq!(
        context(&worktrees.join("linked")),
        props("linkedWorktree", "singleBranch")
    );

    let outside = tempfile::tempdir().expect("tempdir");
    assert_eq!(
        context(outside.path()),
        (None, None),
        "outside a repository nothing is known"
    );
    gix::init_bare(outside.path().join("bare.git")).expect("init bare repo");
    assert_eq!(
        context(&outside.path().join("bare.git")),
        (None, None),
        "a bare repository has no checkout"
    );
}

#[test]
fn status_events_include_one_percent_sampling_rate() {
    let props = sample_props(Props::new(), CommandName::Status, false, 0.005)
        .expect("draw below the rate should capture");

    assert_eq!(
        props.values["samplingRate"],
        serde_json::json!(0.01),
        "status events should carry their effective sampling rate"
    );
}

#[test]
fn cli_command_sampling_policy_matches_expected_rates() {
    let sampled_commands = CommandName::value_variants()
        .iter()
        .filter_map(|command| {
            let rate = command.sample_rate();
            (rate < 1.0).then(|| {
                (
                    command
                        .to_possible_value()
                        .expect("command names have clap values")
                        .get_name()
                        .to_owned(),
                    rate,
                )
            })
        })
        .collect::<Vec<_>>();

    assert_eq!(
        sampled_commands,
        vec![
            ("status".into(), 0.01),
            ("diff".into(), 0.05),
            ("branch-list".into(), 0.10),
            ("refresh-remote-data".into(), 0.05),
        ],
        "only the selected read-only commands should be sampled"
    );
}

#[test]
fn full_rate_cli_events_include_sampling_rate() {
    let props = sample_props(Props::new(), CommandName::Commit, false, 1.0)
        .expect("full-rate events should always capture");

    assert_eq!(
        props.values["samplingRate"],
        serde_json::json!(1.0),
        "full-rate events should record their rate"
    );
}

#[test]
fn command_rejections_bypass_sampling() {
    let result = Err::<(), _>(CliError::CommandRejection);
    let props = Props::from_cli_error_result(std::time::Instant::now(), &result);
    let props = sample_props(props, CommandName::Status, result.is_err(), 1.0)
        .expect("failed events should bypass sampling");

    assert_eq!(
        (&props.values["errorKind"], &props.values["samplingRate"]),
        (
            &serde_json::json!("commandRejection"),
            &serde_json::json!(1.0)
        ),
        "typed failures should use the full sampling rate"
    );
}

#[test]
fn failures_outside_a_repository_use_the_command_rate() {
    let result = Err::<(), CliError>(
        bad_input("No git repository found")
            .code(crate::setup::NO_GIT_REPOSITORY)
            .into(),
    );
    let props = || Props::from_cli_error_result(std::time::Instant::now(), &result);

    assert!(
        sample_props(props(), CommandName::Status, true, 0.5).is_none(),
        "a loop of `but status` outside a repository is sampled like successful runs"
    );
    let props = sample_props(props(), CommandName::Status, true, 0.005)
        .expect("draw below the rate should capture");
    assert_eq!(
        props.values["samplingRate"],
        serde_json::json!(0.01),
        "the event carries the rate it was sampled at"
    );
}

#[test]
fn successful_sampled_events_can_be_dropped() {
    assert!(
        sample_props(Props::new(), CommandName::Status, false, 0.5).is_none(),
        "successful status events above the rate should be dropped"
    );
}

#[test]
fn transport_rejects_malformed_or_invalid_rates() {
    for json in [
        "not-json",
        r#"{"samplingRate":"invalid"}"#,
        r#"{"samplingRate":0}"#,
        r#"{"samplingRate":1.1}"#,
    ] {
        assert!(
            prepare_transport_props(json).is_err(),
            "invalid transport properties must not produce an event: {json}"
        );
    }
}

#[test]
fn transport_keeps_a_valid_parent_rate_without_resampling() {
    let props = prepare_transport_props(r#"{"samplingRate":0.01}"#)
        .expect("a valid transport payload should parse");

    assert_eq!(
        props.values["samplingRate"],
        serde_json::json!(0.01),
        "the parent's effective rate must survive transport"
    );
}

#[test]
fn legacy_transport_events_without_a_rate_use_full_rate() {
    let props = prepare_transport_props("{}").expect("empty properties are valid JSON");

    assert_eq!(
        props.values["samplingRate"],
        serde_json::json!(1.0),
        "legacy events were emitted at the full rate"
    );
}

#[test]
fn transport_failures_without_a_rate_are_kept() {
    let props = prepare_transport_props(r#"{"error":"Internal error","errorKind":"internal"}"#)
        .expect("failure properties are valid JSON");

    assert_eq!(
        props.values["samplingRate"],
        serde_json::json!(1.0),
        "transport failures should use the full sampling rate"
    );
}

#[test]
fn commands_with_their_own_event_lifecycle_do_not_create_cli_context() {
    let mut settings = AppSettings::default();
    settings.telemetry.app_metrics_enabled = true;

    let commands = [
        Subcommands::Completions { shell: None },
        Subcommands::Mcp(crate::args::mcp::Platform {
            cmd: crate::args::mcp::Subcommands::Serve,
        }),
        Subcommands::Metrics {
            command_name: CommandName::Status,
            props: "{}".into(),
        },
    ];

    assert!(
        commands.iter().all(|command| {
            command
                .to_metrics_context(&settings, std::path::Path::new("."))
                .is_none()
        }),
        "commands that own or intentionally omit reporting should not get a CLI context"
    );
}

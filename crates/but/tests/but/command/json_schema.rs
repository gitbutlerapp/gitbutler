use crate::utils::Sandbox;

#[test]
fn prints_the_schema_of_the_json_output_outside_a_repository() {
    let env = Sandbox::empty();

    env.but("commit --json-schema")
        .assert()
        .success()
        .stderr_eq(snapbox::str![])
        .stdout_eq(snapbox::str![[r#"
{
  "$schema": "https://json-schema.org/draft/2020-12/schema",
  "title": "CommitOutcome",
  "description": "The output of `but commit --json`.",
  "type": "object",
  "properties": {
    "commitId": {
      "description": "The full hash of the new commit.",
      "type": "string"
    },
    "changeId": {
      "description": "The change ID of the new commit.",
      "type": [
        "string",
        "null"
      ]
    },
    "branch": {
      "description": "The short name of the branch the commit created, null when it went on an existing branch.",
      "type": [
        "string",
        "null"
      ]
    }
  },
  "required": [
    "commitId",
    "changeId",
    "branch"
  ]
}

"#]]);
}

#[test]
fn rejects_another_flag() {
    let env = Sandbox::empty();

    env.but("commit --json-schema -m message")
        .assert()
        .failure()
        .stdout_eq(snapbox::str![])
        .stderr_eq(snapbox::str![[r#"
error: the argument '--json-schema' cannot be used with '--message <MESSAGE>'

Usage: but commit [OPTIONS] [CHANGES]...

For more information, try '--help'.

"#]]);
}

#[test]
fn rejects_json() {
    let env = Sandbox::empty();

    env.but("commit --json-schema --json")
        .assert()
        .failure()
        .stdout_eq(snapbox::str![])
        .stderr_eq(snapbox::str![[r#"
error: the argument '--json-schema' cannot be used with '--json'

Usage: but commit [OPTIONS] [CHANGES]...

For more information, try '--help'.

"#]]);
}

#[test]
fn rejects_changes() {
    let env = Sandbox::empty();

    env.but("commit --json-schema file.txt")
        .assert()
        .failure()
        .stdout_eq(snapbox::str![])
        .stderr_eq(snapbox::str![[r#"
error: the argument '--json-schema' cannot be used with '[CHANGES]...'

Usage: but commit [OPTIONS] [CHANGES]...

For more information, try '--help'.

"#]]);
}

#[test]
fn rejects_a_flag_before_the_subcommand() {
    let env = Sandbox::empty();

    env.but("--status-after commit --json-schema")
        .assert()
        .failure()
        .stdout_eq(snapbox::str![])
        .stderr_eq(snapbox::str![[r#"
error: the argument '--json-schema' cannot be used with '--status-after'

Usage: but [OPTIONS] [COMMAND]

For more information, try '--help'.

"#]]);
}

#[test]
fn rejects_current_dir() {
    let env = Sandbox::empty();

    env.but("-C . commit --json-schema")
        .assert()
        .failure()
        .stdout_eq(snapbox::str![])
        .stderr_eq(snapbox::str![[r#"
error: the argument '--json-schema' cannot be used with '--current-dir <PATH>'

Usage: but [OPTIONS] [COMMAND]

For more information, try '--help'.

"#]]);
}

#[test]
fn is_not_taken_by_commands_without_json() {
    let env = Sandbox::empty();

    env.but("merge --json-schema")
        .assert()
        .failure()
        .stdout_eq(snapbox::str![])
        .stderr_eq(snapbox::str![[r#"
error: unexpected argument '--json-schema' found

  tip: to pass '--json-schema' as a value, use '-- --json-schema'

Usage: but[EXE] merge [OPTIONS] <BRANCHES>...

For more information, try '--help'.

"#]]);
}

#[test]
fn skips_required_arguments() {
    let env = Sandbox::empty();

    let output = env
        .but("show --json-schema")
        .assert()
        .success()
        .stderr_eq(snapbox::str![])
        .get_output()
        .stdout
        .clone();
    let schema: serde_json::Value = serde_json::from_slice(&output).unwrap();
    assert_eq!(schema["title"], "ShowOutcome");
}

#[test]
fn is_titled_after_the_subcommand() {
    let env = Sandbox::empty();

    let output = env
        .but("worktree list --json-schema")
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let schema: serde_json::Value = serde_json::from_slice(&output).unwrap();
    assert_eq!(schema["title"], "WorktreeListOutcome");
}

#[test]
fn is_taken_before_the_subcommand() {
    let env = Sandbox::empty();

    let output = env
        .but("worktree --json-schema list")
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let schema: serde_json::Value = serde_json::from_slice(&output).unwrap();
    assert_eq!(schema["title"], "WorktreeListOutcome");
}

#[test]
fn rejects_json_on_the_parent_command() {
    let env = Sandbox::empty();

    env.but("config --json user --json-schema")
        .assert()
        .failure()
        .stdout_eq(snapbox::str![])
        .stderr_eq(snapbox::str![[r#"
error: the argument '--json-schema' cannot be used with '--json'

Usage: but config [OPTIONS] [COMMAND]

For more information, try '--help'.

"#]]);
}

#[test]
fn lists_every_output_of_a_command_that_prints_several() {
    let env = Sandbox::empty();

    let output = env
        .but("pull --json-schema")
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let schema: serde_json::Value = serde_json::from_slice(&output).unwrap();
    let descriptions: Vec<_> = schema["anyOf"]
        .as_array()
        .unwrap()
        .iter()
        .map(|output| output["description"].as_str().unwrap())
        .collect();
    assert_eq!(
        descriptions,
        [
            "The output of `but pull --json`.",
            "The output of `but pull --check --json` and `but fetch --json`.",
        ]
    );
}

#[test]
fn says_when_a_command_prints_no_json() {
    let env = Sandbox::empty();

    env.but("branch move --json-schema")
        .assert()
        .success()
        .stderr_eq(snapbox::str![])
        .stdout_eq(snapbox::str![[r#"
{
  "$schema": "https://json-schema.org/draft/2020-12/schema",
  "title": "BranchMoveOutcome",
  "description": "This command prints no JSON.",
  "not": {}
}

"#]]);
}

#[test]
fn rejects_arguments_after_the_subcommand_when_given_before_it() {
    let env = Sandbox::empty();

    env.but("worktree --json-schema list --active")
        .assert()
        .failure()
        .stdout_eq(snapbox::str![])
        .stderr_eq(snapbox::str![[r#"
error: the argument '--json-schema' cannot be used with '--active'

Usage: but worktree list [OPTIONS]

For more information, try '--help'.

"#]]);
}

#[test]
fn skips_required_argument_groups() {
    let env = Sandbox::empty();

    let output = env
        .but("move --json-schema")
        .assert()
        .success()
        .stderr_eq(snapbox::str![])
        .get_output()
        .stdout
        .clone();
    let schema: serde_json::Value = serde_json::from_slice(&output).unwrap();
    assert_eq!(schema["title"], "MoveOutcome");
}

#[test]
fn is_a_positional_value_after_a_double_dash() {
    let env = Sandbox::empty();

    env.but("commit -- --json-schema")
        .assert()
        .failure()
        .stdout_eq(snapbox::str![])
        .stderr_eq(snapbox::str![[r#"
Error: No git repository found at .git

Hint: Run `but init` to initialize a Git repository.

"#]]);
}

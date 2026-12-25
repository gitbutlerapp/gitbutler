use crate::utils::Sandbox;

use snapbox::str;

#[test]
fn local_alias_roundtrip_uses_repo_config() {
    let env = Sandbox::empty();
    env.invoke_bash("git init repo");

    env.invoke_git_fails(
        "-C repo config --local --get but.alias.st",
        "no local alias is set",
    );
    env.but("-C repo alias add st status").assert().success();
    assert_eq!(
        env.invoke_git("-C repo config --local --get but.alias.st"),
        "status"
    );

    env.but("-C repo alias remove st").assert().success();
    env.invoke_git_fails(
        "-C repo config --local --get but.alias.st",
        "local alias should be removed from repo config",
    );
}

#[test]
fn global_aliases_work_outside_a_repository() {
    let env = Sandbox::empty();
    let global_config = env.projects_root().join("global.gitconfig");

    env.but("alias add features 'config feature' --global")
        .env("GIT_CONFIG_GLOBAL", &global_config)
        .assert()
        .success();
    assert_eq!(
        env.invoke_git("config --file global.gitconfig --get but.alias.features"),
        "config feature"
    );

    env.but("alias list")
        .env("GIT_CONFIG_GLOBAL", &global_config)
        .assert()
        .success();

    env.but("features")
        .env("GIT_CONFIG_GLOBAL", &global_config)
        .assert()
        .success();

    env.but("alias remove features --global")
        .env("GIT_CONFIG_GLOBAL", &global_config)
        .assert()
        .success();
    env.invoke_git_fails(
        "config --file global.gitconfig --get but.alias.features",
        "global alias should be removed from the configured global file",
    );
    env.but("alias add mine status")
        .assert()
        .failure()
        .stderr_eq(snapbox::str![[r#"
Error: Local Git configuration requires a git repository

"#]]);
}

#[test]
fn version_without_dashes_prints_the_version() {
    let env = Sandbox::empty();

    env.but("version")
        .assert()
        .success()
        .stderr_eq(str![])
        .stdout_eq(str![[r#"
but [..]

"#]]);
}

#[test]
fn can_invoke_alias() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);

    env.but("alias add b branch").assert().success();

    env.but("b")
        .assert()
        .stdout_eq(str![[r#"
Applied branches
active  ✓ *A          26y ago    author

"#]])
        .stderr_eq(str![[]]);
}

#[test]
fn can_invoke_alias_with_root_flags() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);

    env.but("alias add b branch").assert().success();

    let output = env.but("-t b").output().unwrap();
    assert!(
        output.status.success(),
        "alias with root trace flag should succeed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n");
    assert_eq!(
        stdout,
        "Applied branches\nactive  ✓ *A          26y ago    author\n"
    );

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.lines().any(|line| line.starts_with("INFO ")),
        "trace flag should emit INFO logs: {stderr}"
    );
}

#[test]
fn can_invoke_alias_with_root_flags_with_args() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);

    env.but("alias add b branch").assert().success();
    let log_file_path = env.projects_root().join("log_file.txt");

    env.but("-t --log-file")
        .arg(&log_file_path)
        .arg("b")
        .assert()
        .stdout_eq(str![[r#"
Applied branches
active  ✓ *A          26y ago    author

"#]])
        .stderr_eq(str![[]]);

    let log_file_content = std::fs::read_to_string(&log_file_path).unwrap();
    assert!(!log_file_content.is_empty(), "Log file must be non-empty");
}

#[cfg(unix)]
#[test]
/// We allow aliases to shadow external commands. This is mostly for the sake of simplicity. There's
/// no particular security concern with this as aliases can only be defined in trusted files, so
/// there's no risk that you'd for example clone a repository with a malicious alias (as is the case
/// with Cargo, see https://github.com/rust-lang/cargo/issues/10049).
fn can_invoke_alias_that_shadows_external_command() {
    use std::{fs, os::unix::fs::PermissionsExt};

    use tempfile::tempdir;

    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);

    let bin = tempdir().unwrap();
    let helper = bin.path().join("but-z");
    fs::write(&helper, "#!/bin/sh\necho 'called but-z'\n").unwrap();
    let mut perms = fs::metadata(&helper).unwrap().permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&helper, perms).unwrap();

    let path = std::env::var("PATH").unwrap_or_default();
    let new_path = format!("{}:{path}", bin.path().display());

    env.but("z")
        .env("PATH", &new_path)
        .assert()
        .stdout_eq(str![[r#"
called but-z

"#]])
        .stderr_eq(str![[]]);

    // Alias should shadow external command
    env.but("alias add z branch").assert().success();
    env.but("z")
        .env("PATH", &new_path)
        .assert()
        .stdout_eq(str![[r#"
Applied branches
active  ✓ *A          26y ago    author

"#]])
        .stderr_eq(str![[]]);
}

#[cfg(unix)]
#[test]
fn alias_expansion_failure_falls_back_to_original_args() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");

    env.but("alias add bad").arg("'").assert().success();

    env.but("bad")
        .assert()
        .stdout_eq(str![[]])
        .stderr_eq(str![[r#"
Failed to expand alias 'bad': missing closing quote
Skipping alias expansion
error: unrecognized subcommand 'bad'

  tip: some similar subcommands exist: 'land', 'onboarding'

Usage: but [OPTIONS] [COMMAND]

For more information, try '--help'.

"#]]);
}

#[cfg(unix)]
#[test]
/// `but alias add branch help` rejects aliases that conflict with known commands, but a user
/// can still write such an alias into git config directly. Known subcommands must not expand!
///
/// There are multiple layers of protection in the application against this. The parsing should make
/// it impossible as known subcommands should not be parsed as external commands, and the alias
/// expansion itself should bail if a known subcommand is passed in.
fn alias_of_known_subcommand_is_not_expanded() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);

    env.invoke_git("config --local but.alias.branch help");

    env.but("branch")
        .assert()
        .stdout_eq(str![[r#"
Applied branches
active  ✓ *A          26y ago    author

"#]])
        .stderr_eq(str![[]]);
}

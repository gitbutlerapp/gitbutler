use snapbox::str;

mod serve;

use crate::utils::{CommandExt, Sandbox};

pub(super) fn relative_agent_skill_path(agent_dir: &str) -> std::path::PathBuf {
    std::path::PathBuf::from(agent_dir)
        .join("skills")
        .join("gitbutler")
}

fn disable_agent_skill_notices(env: &Sandbox) {
    let settings_path = env.app_data_dir().join("gitbutler/settings.json");
    let mut settings: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(&settings_path).expect("settings were written"),
    )
    .expect("settings are valid JSON");
    settings["agentSkillNotices"] = false.into();
    std::fs::write(settings_path, settings.to_string()).expect("settings are writable");
}

/// Turn the sandbox root into a repository whose config cannot be parsed, so
/// discovery fails outright instead of reporting "not a repository".
pub(super) fn corrupt_repository(env: &Sandbox) {
    let git_dir = env.projects_root().join(".git");
    std::fs::create_dir_all(git_dir.join("refs")).unwrap();
    std::fs::create_dir_all(git_dir.join("objects")).unwrap();
    std::fs::write(git_dir.join("HEAD"), "ref: refs/heads/main\n").unwrap();
    std::fs::write(git_dir.join("config"), "[core\n").unwrap();
}

fn path_ends_with_gitbutler_agents_dir(path: &str) -> bool {
    let normalized = path.replace('\\', "/");
    normalized.ends_with("/.agents/skills/gitbutler")
        || normalized.ends_with(".agents/skills/gitbutler")
}

#[test]
fn skill_check_local_outside_repo_fails() {
    let env = Sandbox::empty();

    env.but("skill check --local")
        .assert()
        .failure()
        .stdout_eq(str![[]])
        .stderr_eq(str![[r#"
Error: Cannot check local installations: not in a git repository.
Use --global to check global installations, or run from within a repository.

"#]]);
}

#[test]
fn skill_check_json_output_is_valid() {
    let env = Sandbox::empty();

    // Check with --global to avoid needing a repo context
    // The JSON output should always be valid even if no skills are found
    let output = env
        .but("skill check --global --json")
        .allow_json()
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();

    // Verify it's valid JSON
    let json: serde_json::Value = serde_json::from_slice(&output).unwrap();

    // Verify the expected structure
    assert!(json.get("cli_version").is_some(), "should have cli_version");
    assert!(json.get("skills").is_some(), "should have skills array");
    assert!(
        json.get("outdated_count").is_some(),
        "should have outdated_count"
    );
}

#[test]
fn skill_install_json_outside_repo_requires_path_instead_of_repo_context() {
    let env = Sandbox::empty();

    env.but("skill install --json")
        .allow_json()
        .assert()
        .failure()
        .stdout_eq(str![[]])
        .stderr_eq(str![[r#"
Error: No supported agent was detected. In non-interactive mode, specify --path or --detect. Use --path <path> to choose an installation directory, or --detect to update an existing installation.

"#]]);
}

#[test]
fn skill_install_bare_defaults_to_detected_agents_global_dir() {
    // A detected agent running the bare command without a terminal gets its
    // own global skill directory instead of the interactive wizard - this is
    // the command the not-installed status notice suggests.
    for (agent, agent_dir) in [("codex", ".codex"), ("kiro", ".kiro"), ("junie", ".junie")] {
        let env = Sandbox::empty();
        let output = env
            .but("skill install")
            .env("AI_AGENT", agent)
            .assert()
            .success()
            .get_output()
            .stdout
            .clone();

        let skill_md = env
            .home_dir()
            .join(relative_agent_skill_path(agent_dir))
            .join("SKILL.md");
        assert!(
            skill_md.is_file(),
            "the {agent} skill lands in its global directory under the sandboxed home"
        );

        // A skill installed mid-session is invisible to the agent's harness until
        // the next session, so the agent is pointed at the file directly.
        let stdout = String::from_utf8_lossy(&output);
        assert!(
            !stdout.contains("AGENT ACTION REQUIRED"),
            "{agent} installation should finish without another action request"
        );
        assert!(
            stdout.contains("To use it in this session, read "),
            "an agent caller is told to read the skill now, got: {stdout}"
        );
    }
}

#[test]
fn claude_code_global_skill_lives_in_claude_config_dir() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("zero-stacks");
    env.setup_metadata(&[]);
    let config_dir = env.app_data_dir().join("claude-config");
    let but = |args: &str| {
        env.but(args)
            .env("AI_AGENT", "claude-code")
            .env("CLAUDE_CONFIG_DIR", &config_dir)
    };

    // With the variable set, Claude Code doesn't load skills from `~/.claude`,
    // so a copy there doesn't count.
    env.but("skill install")
        .env("AI_AGENT", "claude-code")
        .assert()
        .success();
    but("alias list").assert().success().stdout_eq(str![[r#"
⚠ AGENT ACTION REQUIRED: The GitButler skill is not installed for this agent.
...
"#]]);

    but("skill install").assert().success();
    but("alias list").assert().success().stdout_eq(str![[r#"
Default aliases (overridable):
...
"#]]);
    but("skill check --global")
        .assert()
        .success()
        .stdout_eq(str![[r#"

CLI version: [..]

Found 1 skill installation(s):

  ✓ Claude Code (global) - [..]/claude-config/skills/gitbutler [..]

✓ All skills are up to date!

"#]]);
}

#[test]
fn agent_skill_notice_gating() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("zero-stacks");
    env.setup_metadata(&[]);

    // JSON stdout remains machine-readable. Skill upkeep is silent when nothing needs attention.
    let json_run = env
        .but("alias --json list")
        .as_agent()
        .allow_json()
        .output()
        .expect("status --json runs");
    assert!(json_run.status.success());
    assert!(
        !String::from_utf8_lossy(&json_run.stdout).contains("AGENT ACTION REQUIRED"),
        "JSON status output carries no skill notice"
    );

    // A human-text agent run delivers the notice, leading the output so
    // output-trimming pipes like `head` keep it.
    let stdout_of = || {
        let out = env
            .but("alias list")
            .as_agent()
            .output()
            .expect("alias list runs");
        assert!(out.status.success());
        String::from_utf8(out.stdout).unwrap()
    };
    // Wording is pinned by the status snapshot; this asserts placement only.
    let stdout = stdout_of();
    assert!(
        stdout.starts_with("⚠ AGENT ACTION REQUIRED"),
        "the notice must lead the output, got: {stdout}"
    );

    // The not-installed notice is not debounced - every session and every
    // agent is nudged on each status until the skill is installed, rather
    // than one delivery silencing all others for hours.
    assert!(
        stdout_of().contains("AGENT ACTION REQUIRED"),
        "the not-installed notice keeps showing until the skill is installed"
    );

    let failed = env
        .but("alias add 'bad name' status")
        .as_agent()
        .output()
        .expect("alias add runs");
    assert!(!failed.status.success());
    assert!(
        String::from_utf8_lossy(&failed.stdout).starts_with("⚠ AGENT ACTION REQUIRED"),
        "failed normal commands receive the same pre-dispatch notice"
    );
}

#[test]
fn agent_skill_notices_can_be_disabled_in_persisted_settings() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("zero-stacks");
    env.setup_metadata(&[]);

    disable_agent_skill_notices(&env);

    for _ in 0..2 {
        env.but("status")
            .as_agent()
            .assert()
            .success()
            // Repeated status output remains normal while notices are disabled.
            .stdout_eq(snapbox::str![[r#"
╭┄ @ [uncommitted] (no changes)
┊
┴ 0dc3733 (common base, main, origin/main) 2000-01-02 add M

Hint: commits are listed newest first. The first token on each line is the ID to use in commands.
Hint: run `but branch new` to create a new branch to work on

"#]]);
    }

    env.but("alias list")
        .as_agent()
        .assert()
        .success()
        // Other notice-worthy human commands also retain their normal output.
        .stdout_eq(snapbox::str![[r#"
Default aliases (overridable):

  default  →  status
  st       →  status
  stf      →  status --files
  c        →  commit
  s        →  squash
  m        →  move
  wt       →  worktree
  b        →  branch
  sw       →  switch
  version  →  --version

"#]]);

    env.but("alias --json list")
        .as_agent()
        .allow_json()
        .assert()
        .success()
        // JSON output keeps its existing command-specific shape.
        .stdout_eq(snapbox::str![[r#"
{
  "user": [],
  "default": {
    "default": "status",
    "st": "status",
    "stf": "status --files",
    "c": "commit",
    "s": "squash",
    "m": "move",
    "wt": "worktree",
    "b": "branch",
    "sw": "switch",
    "version": "--version"
  }
}

"#]]);
}

#[test]
fn agent_skill_notice_is_scoped_to_the_driving_agents_format() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("zero-stacks");
    env.setup_metadata(&[]);

    // A Cursor session installs the skill into its own format directory.
    env.but("skill install")
        .env("AI_AGENT", "cursor")
        .assert()
        .success();
    assert!(
        env.home_dir()
            .join(".cursor")
            .join("skills")
            .join("gitbutler")
            .join("SKILL.md")
            .is_file(),
        "the Cursor install landed in the sandboxed home"
    );

    // Claude Code cannot read `.cursor/skills`, so it must still be told to
    // install its own copy - the Cursor install does not count for it.
    let claude = env
        .but("alias list")
        .env("AI_AGENT", "claude-code")
        .output()
        .expect("alias list runs");
    assert!(claude.status.success());
    let stdout = String::from_utf8_lossy(&claude.stdout);
    assert!(
        stdout.contains("AGENT ACTION REQUIRED")
            && stdout.contains("The GitButler skill is not installed for this agent"),
        "another agent's install must not silence Claude Code, got: {stdout}"
    );

    // The Cursor session, whose format holds the install, is satisfied.
    let cursor = env
        .but("alias list")
        .env("AI_AGENT", "cursor")
        .output()
        .expect("alias list runs");
    assert!(cursor.status.success());
    assert!(
        !String::from_utf8_lossy(&cursor.stdout).contains("AGENT ACTION REQUIRED"),
        "the agent whose format holds the install gets no notice"
    );

    env.but("skill install --path .claude/skills/gitbutler")
        .assert()
        .success();
    let claude = env
        .but("alias list")
        .env("AI_AGENT", "claude-code")
        .output()
        .expect("alias list runs");
    assert!(
        !String::from_utf8_lossy(&claude.stdout).contains("AGENT ACTION REQUIRED"),
        "a repository-local install also satisfies its agent"
    );
}

#[test]
fn agent_skill_notice_accepts_compatible_shared_local_install() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("zero-stacks");
    env.setup_metadata(&[]);
    env.but("skill install --path .agents/skills/gitbutler")
        .assert()
        .success();

    for agent in ["opencode", "devin"] {
        let output = env
            .but("alias list")
            .env("AI_AGENT", agent)
            .output()
            .expect("alias list runs");
        assert!(output.status.success());
        assert!(
            !String::from_utf8_lossy(&output.stdout).contains("AGENT ACTION REQUIRED"),
            "{agent} should accept the shared local skill format"
        );
    }
}

#[test]
fn agent_skill_notice_reports_a_stale_local_skill_despite_a_current_global_copy() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("zero-stacks");
    env.setup_metadata(&[]);

    env.but("skill install --path .codex/skills/gitbutler")
        .assert()
        .success();
    std::fs::write(
        env.projects_root().join(".codex/skills/gitbutler/SKILL.md"),
        "---\nname: but\nversion: old\n---\n",
    )
    .unwrap();
    env.but("skill install").as_agent().assert().success();

    let output = env
        .but("alias list")
        .as_agent()
        .output()
        .expect("alias list runs");
    let stdout = String::from_utf8_lossy(&output.stdout);

    assert!(
        stdout.starts_with("⚠ AGENT ACTION REQUIRED")
            && stdout.contains("but skill check --update"),
        "the stale local copy must not hide behind the current global copy, got: {stdout}"
    );
}

#[test]
fn skill_check_update_repairs_a_stale_local_skill() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("zero-stacks");
    env.setup_metadata(&[]);

    env.but("skill install --path .codex/skills/gitbutler")
        .assert()
        .success();
    std::fs::write(
        env.projects_root().join(".codex/skills/gitbutler/SKILL.md"),
        "---\nname: but\nversion: old\n---\n",
    )
    .unwrap();

    // The staleness notice tells agents to run exactly this command; it must
    // converge instead of failing (it used to bail about a relative --path the
    // agent never passed when the repository was discovered from a relative
    // working directory).
    env.but("skill check --update")
        .as_agent()
        .assert()
        .success();

    // The local copy is current again, so the notice stops.
    let output = env
        .but("alias list")
        .as_agent()
        .output()
        .expect("alias list runs");
    assert!(
        !String::from_utf8_lossy(&output.stdout).contains("AGENT ACTION REQUIRED"),
        "the suggested remediation must clear the notice"
    );
}

#[test]
fn agent_skill_notice_repairs_another_agents_stale_global_skill() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("zero-stacks");
    env.setup_metadata(&[]);
    env.but("skill install").as_agent().assert().success();
    env.but("skill install")
        .env("AI_AGENT", "claude-code")
        .assert()
        .success();

    let claude_skill_path = env.home_dir().join(".claude/skills/gitbutler/SKILL.md");
    let expected = std::fs::read_to_string(&claude_skill_path).unwrap();
    std::fs::write(&claude_skill_path, "---\nname: but\nversion: old\n---\n").unwrap();

    let output = env
        .but("alias list")
        .as_agent()
        .output()
        .expect("alias list runs");
    let stdout = String::from_utf8_lossy(&output.stdout);

    assert!(
        stdout.contains("was out of date and was updated")
            && !stdout.contains("but skill check --update"),
        "another agent's stale global skill should be repaired before a read-only command, got: {stdout}"
    );
    assert_eq!(
        std::fs::read_to_string(&claude_skill_path).unwrap(),
        expected,
        "the detected agent should refresh other agents' global GitButler skill installations"
    );
}

#[test]
fn json_agent_command_repairs_stale_global_skill_without_wrapping_stdout() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("one-stack");
    env.setup_metadata(&["A"]);
    env.but("skill install").as_agent().assert().success();
    env.but("skill install")
        .env("AI_AGENT", "claude-code")
        .assert()
        .success();

    let claude_skill_path = env.home_dir().join(".claude/skills/gitbutler/SKILL.md");
    let expected = std::fs::read_to_string(&claude_skill_path).unwrap();
    let stale_skill = "---\nname: but\nversion: old\n---\n";
    std::fs::write(&claude_skill_path, stale_skill).unwrap();
    env.file("file.txt", "Some text");

    let output = env
        .but("commit --no-message --json")
        .as_agent()
        .allow_json()
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "the JSON mutation used to verify skill repair must succeed"
    );
    let stdout: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(
        stdout.get("commitId").is_some()
            && stdout.get("changeId").is_some()
            && stdout.get("status").is_none(),
        "the default JSON mutation result should remain native and omit status: {stdout}"
    );

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("was out of date and was updated"),
        "JSON commands should report skill upkeep on stderr without wrapping stdout, got: {stderr}"
    );
    assert_eq!(
        std::fs::read_to_string(&claude_skill_path).unwrap(),
        expected,
        "a JSON agent command should still refresh other agents' global skill installations"
    );

    disable_agent_skill_notices(&env);
    std::fs::write(&claude_skill_path, stale_skill).unwrap();
    env.file("another-file.txt", "More text");

    let output = env
        .but("commit --no-message --json --status-after")
        .as_agent()
        .allow_json()
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "the opted-out JSON mutation succeeds"
    );
    let stdout: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(
        stdout.get("status").is_some() && stdout.get("agent_skill_notice").is_none(),
        "the opted-out JSON result includes status without a skill notice: {stdout}"
    );
    assert_eq!(
        std::fs::read_to_string(&claude_skill_path).unwrap(),
        stale_skill,
        "disabling notices also skips the freshness work that produces them"
    );

    env.file("third-file.txt", "Even more text");
    let output = env
        .but("commit --no-message --json")
        .as_agent()
        .allow_json()
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "the opted-out JSON mutation without status-after succeeds"
    );
    let stdout: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(
        stdout.get("commitId").is_some()
            && stdout.get("changeId").is_some()
            && stdout.get("status").is_none(),
        "the opted-out JSON mutation remains native: {stdout}"
    );
    assert!(
        !String::from_utf8_lossy(&output.stderr).contains("was out of date and was updated"),
        "the opted-out JSON mutation must not emit a freshness notice"
    );
    assert_eq!(
        std::fs::read_to_string(&claude_skill_path).unwrap(),
        stale_skill,
        "the no-status-after path must also skip skill freshness work"
    );
}

#[test]
fn unrelated_update_failure_does_not_hide_missing_skill_hint() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("zero-stacks");
    env.setup_metadata(&[]);
    env.but("skill install")
        .env("AI_AGENT", "claude-code")
        .assert()
        .success();

    let claude_skill_dir = env.home_dir().join(".claude/skills/gitbutler");
    std::fs::write(
        claude_skill_dir.join("SKILL.md"),
        "---\nname: but\nversion: old\n---\n",
    )
    .unwrap();
    let concepts_path = claude_skill_dir.join("references/concepts.md");
    std::fs::remove_file(&concepts_path).unwrap();
    std::fs::create_dir(&concepts_path).unwrap();

    let output = env
        .but("alias list")
        .as_agent()
        .output()
        .expect("alias list runs");
    let stdout = String::from_utf8_lossy(&output.stdout);

    assert!(
        stdout.contains("The GitButler skill is not installed for this agent")
            && !stdout.contains("auto-update failed"),
        "another agent's update failure must not hide the caller's missing skill hint, got: {stdout}"
    );

    env.but("skill install").as_agent().assert().success();
    let codex_skill_path = env.home_dir().join(".codex/skills/gitbutler/SKILL.md");
    let expected = std::fs::read_to_string(&codex_skill_path).unwrap();
    std::fs::write(&codex_skill_path, "---\nname: but\nversion: old\n---\n").unwrap();

    let output = env
        .but("alias list")
        .as_agent()
        .output()
        .expect("alias list runs");
    assert_eq!(
        std::fs::read_to_string(&codex_skill_path).unwrap(),
        expected,
        "a failed Claude update should not prevent a later Codex update"
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("auto-update failed"),
        "an unrelated failure should still be reported after other updates finish, got: {stdout}"
    );

    let output = env
        .but("alias list")
        .env("AI_AGENT", "claude-code")
        .output()
        .expect("alias list runs");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("auto-update failed"),
        "an installed caller's update failure should retain its actionable details, got: {stdout}"
    );
}

#[test]
fn skill_install_path_outside_repo_requires_global() {
    let env = Sandbox::empty();
    let install_path = relative_agent_skill_path(".claude");

    env.but("")
        .arg("skill")
        .arg("install")
        .args(["--json"])
        .arg("--path")
        .arg(&install_path)
        .allow_json()
        .assert()
        .failure()
        .stdout_eq(str![[]])
        .stderr_eq(str![[r#"
Error: Cannot use relative --path outside a git repository unless --global is specified.
Use --global --path <path> for a global installation, use an absolute path, or run from within a repository for local installation.

"#]]);
}

#[test]
fn skill_install_absolute_path_outside_repo_does_not_require_global() {
    let env = Sandbox::empty();
    let install_dir = env.projects_root().join("abs-skill-install");

    let output = env
        .but("")
        .arg("skill")
        .arg("install")
        .args(["--json"])
        .arg("--path")
        .arg(&install_dir)
        .allow_json()
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();

    let json: serde_json::Value = serde_json::from_slice(&output).unwrap();
    assert_eq!(json.get("success").and_then(|v| v.as_bool()), Some(true));
    let expected_path = install_dir.display().to_string();
    let paths = json
        .get("paths")
        .and_then(|v| v.as_array())
        .expect("paths array should be present");
    assert_eq!(
        paths.iter().map(|v| v.as_str()).collect::<Vec<_>>(),
        vec![Some(expected_path.as_str())]
    );
}

#[test]
fn skill_install_explicit_path_does_not_claim_the_agent_will_load_it() {
    let env = Sandbox::empty();
    let install_dir = env.projects_root().join("agent-skill-install");

    let output = env
        .but("")
        .arg("skill")
        .arg("install")
        .args(["--global"])
        .arg("--path")
        .arg(&install_dir)
        .as_agent()
        .assert()
        .success()
        .stderr_eq(str![[]])
        .get_output()
        .stdout
        .clone();

    let stdout = std::str::from_utf8(&output).unwrap();
    assert!(
        stdout.contains("GitButler skill installed successfully"),
        "agent skill install should print the human success message, got: {stdout}"
    );
    assert!(
        stdout.contains("Files installed:"),
        "agent skill install should print installed files, got: {stdout}"
    );
    assert!(
        !stdout.contains("To use it in this session"),
        "the read-it-now hint is for detected agent callers only, got: {stdout}"
    );
}

#[test]
fn skill_check_detects_agent_skills_installation_in_repo() {
    let env = Sandbox::open_with_default_settings("repo-no-remote");
    let install_path = relative_agent_skill_path(".agents");

    env.but("")
        .arg("skill")
        .arg("install")
        .args(["--json"])
        .arg("--path")
        .arg(&install_path)
        .allow_json()
        .assert()
        .success();

    let output = env
        .but("skill check --local --json")
        .allow_json()
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();

    let json: serde_json::Value = serde_json::from_slice(&output).unwrap();
    let skills = json
        .get("skills")
        .and_then(|value| value.as_array())
        .expect("skills array should be present");

    assert!(
        skills.iter().any(|skill| {
            skill
                .get("path")
                .and_then(|value| value.as_str())
                .is_some_and(path_ends_with_gitbutler_agents_dir)
                && skill.get("format_name").and_then(|value| value.as_str()) == Some("Agent Skills")
                && skill.get("scope").and_then(|value| value.as_str()) == Some("local")
        }),
        "expected Agent Skills installation in .agents/skills/gitbutler, got: {skills:?}"
    );
}

#[test]
fn skill_check_marks_an_incomplete_bundle_outdated() {
    let env = Sandbox::open_with_default_settings("repo-no-remote");
    let install_path = relative_agent_skill_path(".agents");
    env.but("")
        .arg("skill")
        .arg("install")
        .arg("--path")
        .arg(&install_path)
        .assert()
        .success();
    std::fs::remove_file(
        env.projects_root()
            .join(&install_path)
            .join("references/concepts.md"),
    )
    .unwrap();

    let output = env
        .but("skill check --local --json")
        .allow_json()
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let json: serde_json::Value = serde_json::from_slice(&output).unwrap();

    assert_eq!(
        json.get("outdated_count").and_then(|value| value.as_u64()),
        Some(1)
    );
}

#[test]
fn skill_install_detect_finds_agent_skills_installation_in_repo() {
    let env = Sandbox::open_with_default_settings("repo-no-remote");
    let install_path = relative_agent_skill_path(".agents");

    env.but("")
        .arg("skill")
        .arg("install")
        .args(["--json"])
        .arg("--path")
        .arg(&install_path)
        .allow_json()
        .assert()
        .success();

    let output = env
        .but("skill install --json --detect")
        .allow_json()
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();

    let json: serde_json::Value = serde_json::from_slice(&output).unwrap();
    let paths = json
        .get("paths")
        .and_then(|value| value.as_array())
        .expect("paths array should be present");
    assert!(
        paths
            .iter()
            .filter_map(|value| value.as_str())
            .any(path_ends_with_gitbutler_agents_dir),
        "expected detect to reuse .agents/skills/gitbutler, got: {json:?}"
    );
}

#[test]
fn skill_install_detect_updates_every_installation_in_scope() {
    let env = Sandbox::open_with_default_settings("repo-no-remote");

    // Two GitButler skills installed under different formats in the local scope.
    for agent_dir in [".agents", ".claude"] {
        env.but("")
            .arg("skill")
            .arg("install")
            .args(["--json"])
            .arg("--path")
            .arg(relative_agent_skill_path(agent_dir))
            .allow_json()
            .assert()
            .success();
    }

    let output = env
        .but("skill install --json --detect")
        .allow_json()
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();

    let json: serde_json::Value = serde_json::from_slice(&output).unwrap();
    let paths = json
        .get("paths")
        .and_then(|value| value.as_array())
        .expect("paths array should be present");
    assert_eq!(
        paths.len(),
        2,
        "detect refreshes every install in the scope, got: {json:?}"
    );
}

#[test]
fn skill_check_ignores_format_outside_its_scope() {
    let env = Sandbox::open_with_default_settings("repo-no-remote");

    // `.copilot/skills` is a global-only format. Installed inside a repo via an
    // explicit --path, a local-scope scan must not discover (and later overwrite)
    // it as a local install.
    let copilot_path = std::path::PathBuf::from(".copilot")
        .join("skills")
        .join("gitbutler");
    env.but("")
        .arg("skill")
        .arg("install")
        .args(["--json"])
        .arg("--path")
        .arg(&copilot_path)
        .allow_json()
        .assert()
        .success();

    let output = env
        .but("skill check --local --json")
        .allow_json()
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();

    let json: serde_json::Value = serde_json::from_slice(&output).unwrap();
    let skills = json
        .get("skills")
        .and_then(|value| value.as_array())
        .expect("skills array should be present");
    assert!(
        !skills.iter().any(|skill| {
            skill
                .get("path")
                .and_then(|value| value.as_str())
                .is_some_and(|path| {
                    path.replace('\\', "/")
                        .ends_with(".copilot/skills/gitbutler")
                })
        }),
        "a global-only .copilot install must not be discovered in local scope, got: {skills:?}"
    );
}

#[test]
fn skill_install_surfaces_non_repo_discovery_errors() {
    let env = Sandbox::empty();
    let invalid_dir = env.projects_root().join("not-a-directory");
    std::fs::write(&invalid_dir, "not a dir").unwrap();

    let output = env
        .but("")
        .arg("-C")
        .arg(&invalid_dir)
        .arg("skill")
        .arg("install")
        .args(["--json"])
        .allow_json()
        .assert()
        .failure();

    let stderr = std::str::from_utf8(&output.get_output().stderr).unwrap();
    assert!(
        stderr.contains("Failed to access a directory, or path is not a directory"),
        "Expected directory access error, got: {stderr}"
    );
    assert!(
        !stderr.contains("In non-interactive mode, you must specify --path"),
        "Unexpected fallback to non-interactive path prompt: {stderr}"
    );
}

#[test]
fn skill_global_install_and_check_work_inside_an_unreadable_repository() {
    let env = Sandbox::empty();
    corrupt_repository(&env);

    env.but("skill install --global --path .agents/skills/gitbutler")
        .assert()
        .success();
    env.but("skill check --global")
        .assert()
        .success()
        .stdout_eq(str![[r#"
...
✓ All skills are up to date!

"#]]);

    // Local scope still needs the repository, and the real failure is reported.
    env.but("skill check --local")
        .assert()
        .failure()
        .stderr_eq(str![[r#"
Error: Repository configuration could not be loaded[..]
...
"#]]);
}

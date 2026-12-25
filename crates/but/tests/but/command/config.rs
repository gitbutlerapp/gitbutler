use crate::utils::{CommandExt as _, Sandbox};
use snapbox::str;

#[test]
fn github_stacks_configuration_is_repository_local() {
    let env = Sandbox::open_with_default_settings("repo-with-remote-and-head");

    env.but("config --json forge github-stacks")
        .assert()
        .success()
        .stdout_eq(str![[r#"
{
  "mode": "auto"
}

"#]]);
    env.but("config forge github-stacks enable")
        .assert()
        .success()
        .stdout_eq(str![[r#"
✓ Native GitHub stacks are enabled for this repository
The repository must be enrolled in GitHub's stacked pull requests preview.

"#]]);
    assert_eq!(
        env.invoke_git("config --local --get gitbutler.githubStackingMode"),
        "native"
    );
    env.but("config --json forge github-stacks")
        .assert()
        .success()
        .stdout_eq(snapbox::str![[r#"
{
  "mode": "native"
}

"#]]);
    env.but("config --json forge github-stacks disable")
        .allow_json()
        .assert()
        .success()
        .stdout_eq(str![[r#"
{
  "mode": "disabled"
}

"#]]);
    assert_eq!(
        env.invoke_git("config --local --get gitbutler.githubStackingMode"),
        "disabled"
    );
    env.but("config forge github-stacks auto")
        .assert()
        .success()
        .stdout_eq(str![[r#"
✓ Native GitHub stacks are automatic for this repository
They are used when the repository is enrolled in GitHub's stacked pull requests preview.

"#]]);
    assert_eq!(
        env.invoke_git("config --local --get gitbutler.githubStackingMode"),
        "auto",
        "selecting auto should persist it in repository-local git config"
    );
}

#[test]
fn github_stacks_configuration_requires_a_repository() {
    Sandbox::empty()
        .but("config forge github-stacks enable")
        .assert()
        .failure()
        .stderr_eq(str![[r#"
Error: No git repository found at .git

Hint: Run `but init` to initialize a Git repository.

"#]]);
}

#[test]
fn target_change_prints_json() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("zero-stacks");
    env.invoke_git("branch dev main");

    env.but("config target dev --json")
        .allow_json()
        .assert()
        .success()
        .stdout_eq(str![[r#"
{
  "branch": "dev",
  "remote_url": "./fake/local/path/which-is-fine-as-we-dont-fetch-or-push",
  "sha": "0dc37334a458df421bf67ea806103bf5004845dd"
}

"#]]);
}

#[test]
fn target_that_cannot_be_read_is_an_error() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("zero-stacks");
    env.invoke_git("branch dev main");
    env.but("config target dev").assert().success();
    env.invoke_git("branch -D dev");

    env.but("config target --json")
        .allow_json()
        .assert()
        .failure()
        .stdout_eq(str![])
        .stderr_eq(str![[r#"
Error: Failed to read the target branch 'dev'

Caused by:
    0: DefaultTargetNotFound
    1: The ref partially named "refs/heads/dev" could not be found[..]

"#]]);
}

#[test]
fn target_configures_distinct_push_remote_for_fork() {
    let env = Sandbox::open_with_default_settings("repo-with-remote-and-head");
    env.invoke_git("remote add upstream .");
    env.invoke_git("update-ref refs/remotes/upstream/main refs/remotes/origin/main");
    env.invoke_git("branch --set-upstream-to=upstream/main main");

    env.but("config target upstream/main --push-remote origin")
        .assert()
        .success();

    assert_eq!(
        env.invoke_git("config --local --get gitbutler.project.targetRef"),
        "refs/heads/main",
        "remote input resolves to its local tracking branch"
    );
    assert_eq!(
        env.invoke_git("config --local --get gitbutler.project.pushRemote"),
        "origin"
    );
}

// regression test for https://linear.app/gitbutler/issue/GB-2242
#[test]
fn target_remote_shorthand_without_tracking_branch_hints_to_track_it() {
    let env = Sandbox::open_with_default_settings("repo-with-remote-and-head");
    env.invoke_git("remote add upstream .");
    env.invoke_git("update-ref refs/remotes/upstream/main refs/remotes/origin/main");

    // nothing is being migrated, so the error doesn't call upstream/main the current target.
    // The hint names main rather than leaving a branch open to fill in, as an agent fills it with
    // the branch it works on, which then becomes the target and pushes to upstream/main.
    env.but("config target upstream/main")
        .assert()
        .failure()
        .stderr_eq(str![[r#"
Error: No local branch tracks upstream/main

Hint: Make a local branch track upstream/main with `git branch --set-upstream-to=upstream/main main`, or choose a local target branch with `but config target <branch>`

"#]]);

    // run the command the hint suggests
    env.invoke_git("branch --set-upstream-to=upstream/main main");

    env.but("config target upstream/main").assert().success();
    assert_eq!(
        env.invoke_git("config --local --get gitbutler.project.targetRef"),
        "refs/heads/main",
        "the shorthand resolves to the branch that now tracks it"
    );
    assert_eq!(
        env.invoke_git("rev-parse --abbrev-ref main@{upstream}"),
        "upstream/main",
        "main keeps its upstream although origin has a main too"
    );
}

// regression test for https://linear.app/gitbutler/issue/GB-2244
#[test]
fn target_remote_shorthand_without_namesake_creates_it_tracking_that_remote() {
    let env = Sandbox::open_with_default_settings("repo-with-remote-and-head");
    env.invoke_bash("git checkout -q -b feature && git branch -q -D main");
    env.invoke_git("remote add upstream .");
    env.invoke_git("update-ref refs/remotes/upstream/main refs/remotes/origin/main");

    // a fresh clone working on a feature branch has no local main to infer the target from
    env.but("status").assert().failure().stderr_eq(str![[r#"
Error: No target branch is configured and none could be inferred

Hint: Run `but config target <remote>/<branch>` to configure one

"#]]);

    // run the command the hint suggests
    env.but("config target upstream/main").assert().success();
    assert_eq!(
        env.invoke_git("rev-parse --abbrev-ref main@{upstream}"),
        "upstream/main",
        "main is created to track the remote branch named, not origin/main of the default remote"
    );
    assert_eq!(
        env.invoke_git("config --local --get gitbutler.project.targetRef"),
        "refs/heads/main",
    );
    env.but("status").assert().success();
}

/// A clone in `repo` of `remote.git`, where `main` is named `renamed_to` since. The remote's other
/// branches are `others`.
fn clone_with_renamed_main(renamed_to: &str, others: &[&str]) -> Sandbox {
    let env = Sandbox::empty();
    env.invoke_bash(
        "git init -b main seed\n\
         git -C seed commit --allow-empty -m init\n\
         git clone --bare seed remote.git\n\
         git clone remote.git repo",
    );
    for other in others {
        env.invoke_git(&format!("-C remote.git branch {other} main"));
    }
    env.invoke_git(&format!("-C remote.git branch -m main {renamed_to}"));
    env.invoke_git("-C repo fetch --prune");
    // Fetching leaves it like this, but newer Git versions point it at the new name.
    env.invoke_git("-C repo symbolic-ref refs/remotes/origin/HEAD refs/remotes/origin/main");
    env
}

#[test]
fn target_renamed_on_the_remote_hints_at_its_new_name() {
    let env = clone_with_renamed_main("trunk", &[]);
    for command in ["status", "status --json", "config target main"] {
        env.but(format!("-C repo {command}"))
            .allow_json()
            .assert()
            .failure()
            .stdout_eq(str![])
            .stderr_eq(str![[r#"
Error: The target branch tracks origin/main, which the remote doesn't have

Hint: The remote may have renamed that branch. Run `but config target origin/trunk` to use the one it has now

"#]]);
    }

    // run the command the hint suggests
    env.but("-C repo config target origin/trunk")
        .assert()
        .success();
    for command in ["status", "pull", "push"] {
        env.but(format!("-C repo {command}")).assert().success();
    }
}

#[test]
fn target_renamed_on_the_remote_to_a_default_name_is_found_among_others() {
    let env = clone_with_renamed_main("master", &["feature"]);
    env.but("-C repo status")
        .assert()
        .failure()
        .stderr_eq(str![[r#"
Error: The target branch tracks origin/main, which the remote doesn't have

Hint: The remote may have renamed that branch. Run `but config target origin/master` to use the one it has now

"#]]);
}

#[test]
fn target_missing_on_the_remote_hints_to_choose_when_its_new_name_is_unclear() {
    for (others, change) in [
        (&["feature"][..], ""),
        // Without the remote's `HEAD`, it may never have had `main`, and its only branch may be one
        // to merge into `main`.
        (&[], "git symbolic-ref --delete refs/remotes/origin/HEAD"),
        // `config target` would refuse a branch without common history.
        (
            &[],
            "git update-ref refs/remotes/origin/trunk $(git commit-tree -m unrelated HEAD^{tree})",
        ),
        // An unreadable branch doesn't hide the refusal.
        (
            &[],
            "echo 1234567890123456789012345678901234567890 >.git/refs/remotes/origin/trunk",
        ),
    ] {
        let env = clone_with_renamed_main("trunk", others);
        env.invoke_bash(format!("cd repo\n{change}"));
        env.but("-C repo status")
            .assert()
            .failure()
            .stderr_eq(str![[r#"
Error: The target branch tracks origin/main, which the remote doesn't have

Hint: If the remote renamed that branch, run `but config target <remote>/<branch>` with the `HEAD branch` that `git remote show <remote>` prints. If it never had the branch, publish yours with `git push`

"#]]);
    }
}

#[test]
fn target_in_an_empty_clone_hints_at_the_local_branch() {
    let env = Sandbox::empty();
    env.invoke_bash(
        "git init --bare -b trunk remote.git\n\
         git clone remote.git repo\n\
         git -C repo commit --allow-empty -m first\n\
         git -C repo branch feature",
    );
    for command in ["status", "status --json"] {
        env.but(format!("-C repo {command}"))
            .allow_json()
            .assert()
            .failure()
            .stdout_eq(str![])
            .stderr_eq(str![[r#"
Error: No target branch is configured and none could be inferred

Hint: Run `but config target trunk` to configure one

"#]]);
    }

    // If several track the remote, any of them could be the target.
    env.invoke_git("-C repo config branch.feature.remote origin");
    env.but("-C repo status")
        .assert()
        .failure()
        .stderr_eq(str![[r#"
Error: No target branch is configured and none could be inferred

Hint: Run `but config target <branch>` to configure one

"#]]);
    env.invoke_git("-C repo config --unset branch.feature.remote");

    // run the command the first hint suggests
    env.but("-C repo config target trunk").assert().success();
    for command in ["status", "push", "pull"] {
        env.but(format!("-C repo {command}")).assert().success();
    }
}

#[test]
fn target_remote_head_without_tracking_branch_hints_to_choose_one() {
    let env = Sandbox::open_with_default_settings("repo-with-remote-and-head");
    env.invoke_bash("git checkout -q -b feature && git branch -q -D main");

    // git doesn't accept HEAD as a branch name, so no command can make one track origin/HEAD
    env.but("config target origin/HEAD")
        .assert()
        .failure()
        .stderr_eq(str![[r#"
Error: No local branch tracks origin/HEAD

Hint: Choose a local target branch with `but config target <branch>`

"#]]);
}

#[test]
fn target_accepts_local_branch() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("zero-stacks");
    env.but("config target main").assert().success();
    assert_eq!(
        env.invoke_git("config --local --get gitbutler.project.targetRef"),
        "refs/heads/main",
        "local input is stored directly"
    );
}

// As 0.23.1 left a target main pushed without `-u`: it tracks nothing, and pulls onto it moved the
// cutoff to its unpublished commit. Choosing it again makes it track origin/main, as
// `git branch --set-upstream-to=origin/main main` would, with the cutoff back on origin/main, so
// pulls don't take the unpublished commit for integrated.
#[test]
fn target_untracked_local_branch_tracks_remote_branch_named_as_it() {
    let env = Sandbox::open_with_default_settings("repo-with-remote-and-head");
    env.invoke_git("branch --unset-upstream main");
    env.invoke_git("commit --allow-empty -m unpublished");
    env.invoke_git("config gitbutler.project.targetRef refs/heads/main");
    env.invoke_bash("git config gitbutler.project.targetCommitId $(git rev-parse main)");
    env.invoke_git("config gitbutler.project.portedMeta true");

    env.but("config target main").assert().success();
    assert_eq!(
        env.invoke_git("rev-parse --abbrev-ref main@{upstream}"),
        "origin/main",
        "main tracks the branch named as it on the remote"
    );
    assert_eq!(
        env.project_meta().target_commit_id.map(|id| id.to_string()),
        Some(env.invoke_git("rev-parse origin/main")),
        "the cutoff is back on origin/main, below the unpublished commit"
    );
}

#[test]
fn target_prefers_local_branch_over_remote_shorthand() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("zero-stacks");
    env.invoke_git("branch origin/main main");
    env.but("config target origin/main").assert().success();
    assert_eq!(
        env.invoke_git("config --local --get gitbutler.project.targetRef"),
        "refs/heads/origin/main",
        "an exact local branch name takes precedence over remote shorthand"
    );
}

#[test]
fn target_accepts_qualified_remote_despite_local_name_collision() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("zero-stacks");
    env.invoke_git("branch origin/main main");
    env.invoke_git("branch --set-upstream-to=refs/remotes/origin/main main");
    env.but("config target refs/remotes/origin/main")
        .assert()
        .success();
    assert_eq!(
        env.invoke_git("config --local --get gitbutler.project.targetRef"),
        "refs/heads/main",
        "a qualified remote name bypasses the colliding local name"
    );
}

#[test]
fn config_push_remote_sets_push_remote() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("zero-stacks");
    env.invoke_git("remote add fork .");

    env.but("config push-remote fork")
        .assert()
        .success()
        .stdout_eq(str![[r#"
✓ Push remote set to 'fork'

"#]]);

    assert_eq!(
        env.project_meta().push_remote.as_deref(),
        Some("fork"),
        "the configured push remote should be persisted in project metadata"
    );
}

#[test]
fn config_push_remote_rejects_unknown_remote_without_changing_metadata() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("zero-stacks");
    let before = env.project_meta();

    env.but("config push-remote missing")
        .assert()
        .failure()
        .stderr_eq(str![[r#"
Error: failed to find remote missing

Caused by:
    The remote named "missing" did not exist[..]

"#]]);
    assert_eq!(
        env.project_meta(),
        before,
        "a rejected remote must not alter project metadata"
    );
}

#[test]
fn config_push_remote_shows_effective_remote() {
    let env = Sandbox::init_scenario_with_target_and_default_settings("zero-stacks");

    env.but("config push-remote")
        .assert()
        .success()
        .stdout_eq(str![[r#"

Push Remote:

  origin

"#]]);
}

#[test]
fn feature_config_lists_no_flags() {
    let env = Sandbox::empty();

    env.but("config feature")
        .assert()
        .success()
        .stdout_eq(str![[r#"

Feature Flags:


"#]]);
}

#[test]
fn feature_config_json_lists_no_flags() {
    let env = Sandbox::empty();

    env.but("config --json feature")
        .allow_json()
        .assert()
        .success()
        .stdout_eq(str![[r#"
{}

"#]]);
}

#[test]
fn global_user_configuration_works_outside_a_repository() {
    let env = Sandbox::empty();
    let global_config = env.projects_root().join("global.gitconfig");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let target = env.projects_root().join("actual.gitconfig");
        std::fs::write(&target, "").unwrap();
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o600)).unwrap();
        std::os::unix::fs::symlink(&target, &global_config).unwrap();
    }

    env.but("config user set --global name 'Ada Lovelace'")
        .env("GIT_CONFIG_GLOBAL", &global_config)
        .assert()
        .success();
    assert_eq!(
        env.invoke_git("config --file global.gitconfig --get user.name"),
        "Ada Lovelace"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        assert!(
            std::fs::symlink_metadata(&global_config)
                .unwrap()
                .file_type()
                .is_symlink(),
            "editing global config preserves its symlink"
        );
        assert_eq!(
            std::fs::metadata(env.projects_root().join("actual.gitconfig"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600,
            "editing global config preserves its target's permissions"
        );
    }

    env.but("config user")
        .env("GIT_CONFIG_GLOBAL", &global_config)
        .assert()
        .success();

    env.but("config user unset --global name")
        .env("GIT_CONFIG_GLOBAL", &global_config)
        .assert()
        .success();
    env.invoke_git_fails(
        "config --file global.gitconfig --get user.name",
        "global user name should be removed from the configured global file",
    );
    env.but("config user set name Byron")
        .assert()
        .failure()
        .stderr_eq(str![[r#"
Error: Local Git configuration requires a git repository

"#]]);
}

#[test]
fn global_user_configuration_creates_parent_for_relative_path() {
    let env = Sandbox::empty();

    env.but("config user set --global name 'Ada Lovelace'")
        .env("GIT_CONFIG_GLOBAL", "nested/global.gitconfig")
        .assert()
        .success();
    assert_eq!(
        env.invoke_git("config --file nested/global.gitconfig --get user.name"),
        "Ada Lovelace",
        "relative global config paths are resolved against the command's working directory"
    );
}

#[test]
fn ai_openai_defaults_to_global_config() {
    let env = Sandbox::empty();
    env.invoke_bash("git init repo");
    let global_config = env.projects_root().join("global.gitconfig");

    env.but("-C repo config ai openai --key-option butler-api --model gpt-5.4-nano")
        .env("GIT_CONFIG_GLOBAL", &global_config)
        .assert()
        .success();

    assert_eq!(
        env.invoke_git("config --file global.gitconfig --get gitbutler.aiModelProvider"),
        "openai"
    );
    assert_eq!(
        env.invoke_git("config --file global.gitconfig --get gitbutler.aiOpenAIKeyOption"),
        "butlerAPI"
    );
    assert_eq!(
        env.invoke_git("config --file global.gitconfig --get gitbutler.aiOpenAIModelName"),
        "gpt-5.4-nano"
    );

    env.invoke_git_fails(
        "-C repo config --local --get gitbutler.aiModelProvider",
        "default AI config should not write repo-local keys",
    );
}

#[test]
fn ai_ollama_local_writes_repo_config() {
    let env = Sandbox::empty();
    env.invoke_bash("git init repo");

    env.but("-C repo config ai --local ollama --endpoint localhost:11434 --model llama3.1")
        .assert()
        .success();

    assert_eq!(
        env.invoke_git("-C repo config --local --get gitbutler.aiModelProvider"),
        "ollama"
    );
    assert_eq!(
        env.invoke_git("-C repo config --local --get gitbutler.aiOllamaEndpoint"),
        "localhost:11434"
    );
    assert_eq!(
        env.invoke_git("-C repo config --local --get gitbutler.aiOllamaModelName"),
        "llama3.1"
    );
}

#[test]
fn ai_global_config_works_outside_repository() {
    let env = Sandbox::empty();
    let global_config = env.projects_root().join("global.gitconfig");

    env.but("config ai lmstudio --endpoint http://localhost:1234/v1 --model local-model")
        .env("GIT_CONFIG_GLOBAL", &global_config)
        .assert()
        .success();

    assert_eq!(
        env.invoke_git("config --file global.gitconfig --get gitbutler.aiModelProvider"),
        "lmstudio"
    );
    assert_eq!(
        env.invoke_git("config --file global.gitconfig --get gitbutler.aiLMStudioEndpoint"),
        "http://localhost:1234/v1"
    );
    assert_eq!(
        env.invoke_git("config --file global.gitconfig --get gitbutler.aiLMStudioModelName"),
        "local-model"
    );
}

#[test]
fn ai_show_outputs_current_global_configuration_json() {
    let env = Sandbox::empty();
    let global_config = env.projects_root().join("global.gitconfig");

    env.but("config ai openai --key-option butler-api --model gpt-5.4-nano")
        .env("GIT_CONFIG_GLOBAL", &global_config)
        .assert()
        .success();

    let output = env
        .but("config --json ai show")
        .env("GIT_CONFIG_GLOBAL", &global_config)
        .allow_json()
        .output()
        .unwrap();
    let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();

    assert_eq!(json["provider"], "openai");
    assert_eq!(json["openai_key_option"], "butlerAPI");
    assert_eq!(json["openai_model"], "gpt-5.4-nano");
}

#[test]
fn ai_show_outputs_current_local_configuration_json() {
    let env = Sandbox::empty();
    env.invoke_bash("git init repo");

    env.but("-C repo config ai --local ollama --endpoint localhost:11434 --model llama3.1")
        .assert()
        .success();

    let output = env
        .but("-C repo --json config ai --local show")
        .allow_json()
        .output()
        .unwrap();
    let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();

    assert_eq!(json["provider"], "ollama");
    assert_eq!(json["ollama_endpoint"], "localhost:11434");
    assert_eq!(json["ollama_model"], "llama3.1");
}

#[test]
fn ai_show_outputs_current_global_configuration_human() {
    let env = Sandbox::empty();
    let global_config = env.projects_root().join("global.gitconfig");

    env.but("config ai openai --key-option butler-api --model gpt-5.4-nano")
        .env("GIT_CONFIG_GLOBAL", &global_config)
        .assert()
        .success();

    env.but("config ai show")
        .env("GIT_CONFIG_GLOBAL", &global_config)
        .assert()
        .success()
        .stdout_eq(str![[r#"
AI Configuration (global)

  Provider: openai
  OpenAI key option: butlerAPI
  OpenAI model: gpt-5.4-nano
  OpenAI endpoint: (not set)
  Anthropic key option: (not set)
  Anthropic model: (not set)
  Ollama endpoint: (not set)
  Ollama model: (not set)
  LM Studio endpoint: (not set)
  LM Studio model: (not set)

"#]]);
}

#[test]
fn ai_openai_byok_without_api_key_fails_non_interactive() {
    let env = Sandbox::empty();
    let global_config = env.projects_root().join("global.gitconfig");

    let output = env
        .but("config ai openai --key-option bring-your-own --model gpt-5.4-nano")
        .env("GIT_CONFIG_GLOBAL", &global_config)
        .output()
        .unwrap();

    assert!(!output.status.success(), "command should fail");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains(
            "OpenAI with --key-option bring-your-own requires --api-key or --api-key-env"
        ),
        "unexpected stderr: {stderr}"
    );

    env.invoke_git_fails(
        "config --file global.gitconfig --get gitbutler.aiModelProvider",
        "provider should not be written when BYOK key is missing",
    );
}

#[test]
fn ai_anthropic_byok_without_api_key_fails_non_interactive() {
    let env = Sandbox::empty();
    let global_config = env.projects_root().join("global.gitconfig");

    let output = env
        .but("config ai anthropic --key-option bring-your-own --model claude-3-5-haiku-latest")
        .env("GIT_CONFIG_GLOBAL", &global_config)
        .output()
        .unwrap();

    assert!(!output.status.success(), "command should fail");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains(
            "Anthropic with --key-option bring-your-own requires --api-key or --api-key-env"
        ),
        "unexpected stderr: {stderr}"
    );

    env.invoke_git_fails(
        "config --file global.gitconfig --get gitbutler.aiModelProvider",
        "provider should not be written when BYOK key is missing",
    );
}

#[test]
fn forge_auth_without_terminal_is_bad_input() {
    let env = Sandbox::empty();

    env.but("config forge auth")
        .assert()
        .failure()
        .stderr_eq(str![[r#"
Error: Human input required - run this in a terminal

Hint: Ask the user to run `but config forge auth` in a terminal. If they allow it, log in with a GitHub token instead: `echo "$GH_TOKEN" | but config forge auth --with-token`

"#]]);
}

#[test]
fn forge_auth_with_token_rejects_empty_stdin() {
    let env = Sandbox::empty();

    // Whitespace alone is no token, so nothing is sent to GitHub or stored.
    env.but("config forge auth --with-token")
        .stdin(" \n")
        .assert()
        .failure()
        .stderr_eq(str![[r#"
Error: Bad input for '--with-token'

No token on stdin

Hint: Pipe a GitHub token in: `echo "$GH_TOKEN" | but config forge auth --with-token`

"#]]);
}

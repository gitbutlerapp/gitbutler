use std::{fmt::Write, path::Path};

use crate::theme::{self, Paint};
use but_core::{WORKSPACE_REF_NAME, ref_metadata::LocalRefName, sync::LockScope};
use but_ctx::Context;
use command_group::AsyncCommandGroup;
use gix::bstr::ByteSlice as _;

use crate::{
    args::Args,
    command::worktree::archive::{self, ArchivalOperation},
    error::{BadInput, CliResult, bad_input},
    utils::{
        OutputChannel, binary_path::current_exe_for_but_exec, change_source::InvokedFrom,
        rejection::shell_quote,
    },
};

#[derive(Default)]
pub(crate) enum BackgroundSync {
    Enabled {
        /// If true nothing will be printed when spawning background sync.
        silent: bool,
    },
    #[default]
    Disabled,
}

#[derive(Default)]
pub(crate) enum WorkspaceCheck {
    #[default]
    Enabled,
    Disabled,
}

#[derive(Default)]
pub(crate) enum TargetRequirement {
    /// Ensure a target is configured before returning the context.
    #[default]
    Required,
    /// Allow commands that inspect or set target configuration to run without one.
    Optional,
    /// The target is optional but only if the repo is unborn, otherwise its required
    OptionalIfUnborn,
    /// Like `OptionalIfUnborn`, but go on without a target if none can be inferred.
    IfInferable,
}

#[derive(Default)]
pub(crate) struct InitCtxOptions {
    pub background_sync: BackgroundSync,
    pub workspace_check: WorkspaceCheck,
    /// Controls whether single-branch initialization must lazily infer a target.
    pub target_requirement: TargetRequirement,
}

/// The error code for running outside any Git repository. Metrics sampling matches on it.
pub(crate) const NO_GIT_REPOSITORY: &str = "NoGitRepository";

/// Explain why no repository could be opened at `dir`, suggesting `but init` only where it can work.
fn discovery_failure(dir: &Path, err: &anyhow::Error) -> BadInput {
    let no_repo = crate::is_not_in_git_repository_error(err);
    let dot_git = dir.strip_prefix(".").unwrap_or(dir).join(".git");
    // Discovery looks past a broken `.git`, but `but init` refuses to replace one.
    if no_repo
        && dot_git
            .symlink_metadata()
            .is_err_and(|err| err.kind() == std::io::ErrorKind::NotFound)
    {
        return bad_input(format!("No git repository found at {}", dot_git.display()))
            .hint("Run `but init` to initialize a Git repository.")
            .code(NO_GIT_REPOSITORY);
    }
    let reason = match gix::discover::is_git(&dot_git) {
        Err(broken) if no_repo => format!("{broken:#}"),
        _ => format!("{err:#}"),
    };
    // Other discovery failures stay uncoded, so filtering out the code can't hide them.
    bad_input(format!(
        "Could not open a Git repository in {}: {reason}",
        std::path::absolute(dir).map_or("the current directory".into(), |dir| dir
            .display()
            .to_string())
    ))
    .hint("Change to a directory with a working Git repository.")
}

/// Gets or initializes a non-bare repository context.
///
/// This function discovers the git repository from the current directory, finds or initializes
/// the GitButler project for that repository, unarchives the linked worktree the current
/// directory is in, and optionally triggers a background sync if the configured interval has
/// elapsed.
///
/// # Errors
///
/// Returns an error if:
/// - The repository cannot be discovered
/// - The repository is bare (not supported)
/// - The project cannot be found or initialized
///
/// # Background sync behavior
///
/// Background sync is skipped entirely when the `NO_BG_TASKS` environment variable is set,
/// regardless of any other conditions.
///
/// When `background_sync` is `BackgroundSync::Enabled`, a background sync is initiated if:
/// - The fetch interval is positive (negative or zero disables background sync)
/// - The output format renders human-readable text (human or agent)
/// - Either no previous sync exists, or the elapsed time since the last sync
///   exceeds the configured interval
///
/// When a background sync is initiated and the output format allows human UI messages, a
/// message is written to the output channel showing how long ago the last sync occurred
/// (e.g., "Last fetch was 15m ago. Initiated a background fetch..."). The time is formatted
/// as seconds (s), minutes (m), hours (h), or days (d) depending on the elapsed duration.
///
/// When `background_sync` is `BackgroundSync::Disabled`, no background sync is performed
/// regardless of the configured interval.
pub fn init_ctx(
    args: &Args,
    options: InitCtxOptions,
    out: &mut OutputChannel,
) -> CliResult<Context> {
    let app_settings = crate::app_settings()?;
    let repo = but_ctx::discover_main_repo(&args.current_dir)
        .map_err(|err| discovery_failure(&args.current_dir, &err))?;

    if matches!(options.workspace_check, WorkspaceCheck::Enabled) {
        check_workspace_commits_before_init(&repo)?;
    }

    let (ctx, fetch_interval_minutes, last_fetch) = {
        let Some(workdir) = repo.workdir() else {
            return Err(anyhow::anyhow!("Bare repositories are not supported.").into());
        };
        use but_ctx::LegacyProject;

        let project = match LegacyProject::find_by_worktree_dir(workdir) {
            Ok(project) => project,
            Err(_) => match gitbutler_project::add(workdir)? {
                gitbutler_project::AddProjectOutcome::Added(project)
                | gitbutler_project::AddProjectOutcome::AlreadyExists(project) => project,
                outcome => outcome.try_project()?,
            },
        };
        let mut ctx =
            Context::new_from_legacy_project_and_settings(&project, app_settings.clone())?;

        // now that we have a context we should use the repo from that
        drop(repo);

        match options.target_requirement {
            TargetRequirement::Required => {
                require_target(&mut ctx)?;
            }
            TargetRequirement::OptionalIfUnborn => {
                if ctx.repo.get()?.head()?.is_unborn() {
                    // target is optional, so don't infer it
                } else {
                    require_target(&mut ctx)?;
                }
            }
            TargetRequirement::IfInferable => {
                if !ctx.repo.get()?.head()?.is_unborn() {
                    infer_target(&mut ctx).ok();
                }
            }
            TargetRequirement::Optional => {}
        }

        let fetch_interval_minutes = ctx.settings.fetch.auto_fetch_interval_minutes;
        let last_fetch = ctx
            .legacy_project
            .project_data_last_fetch
            .as_ref()
            .map(|f| f.timestamp());
        (ctx, fetch_interval_minutes, last_fetch)
    };

    unarchive_invoked_worktree(&ctx, &args.current_dir)?;

    // If this is the first time running GitButler, show a metrics info message and update onboarding status
    if !ctx.settings.onboarding_complete && out.format().allows_human_ui() {
        crate::command::onboarding::handle(out)?;
    }

    match options.background_sync {
        BackgroundSync::Disabled => {
            return Ok(ctx);
        }
        BackgroundSync::Enabled { silent } => {
            if std::env::var("NO_BG_TASKS").is_ok() {
                return Ok(ctx);
            }

            // Background sync is a data side effect wanted for human and agent sessions
            // alike; only the ambient message is a human UI affordance.
            if !out.format().is_human_text() {
                return Ok(ctx);
            }

            let sync_operations =
                determine_sync_operations(&ctx, fetch_interval_minutes, last_fetch);

            if sync_operations.has_work() {
                let silent = silent || !out.format().allows_human_ui();
                spawn_background_sync(args, out, last_fetch, sync_operations, silent);
            }
        }
    }

    Ok(ctx)
}

/// Unarchive the linked worktree `directory` is in, as running `but` there means it is in use.
///
/// An archived worktree is left out of the workspace, so every command run in it would refuse
/// its changes or show none. Worktrees already on disk when GitButler first reads a repository
/// start out archived, which includes the one an agent harness made before its first `but` call.
fn unarchive_invoked_worktree(ctx: &Context, directory: &Path) -> anyhow::Result<()> {
    let Some(name) = InvokedFrom::discover(directory)?.linked_worktree else {
        return Ok(());
    };
    let archived = ctx
        .worktrees_with_state()?
        .into_iter()
        .any(|worktree| worktree.archived && worktree.name == name);
    if archived {
        let guard = ctx.shared_worktree_access();
        let op = ArchivalOperation {
            worktree: name,
            archived: false,
        };
        let _outcome = archive::run(ctx, guard.read_permission(), op)?;
    }
    Ok(())
}

fn require_target(ctx: &mut Context) -> CliResult<()> {
    if infer_target(ctx)?.is_some() {
        return Ok(());
    }
    if ctx.repo.get()?.head()?.is_unborn() {
        return Err(bad_input("Checked out to branch without commits")
            .hint("Run `but commit` to create an initial commit")
            .into());
    }
    Err(
        bad_input("No target branch is configured and none could be inferred")
            .hint(format!(
                "Run `but config target {}` to configure one",
                target_to_suggest(&*ctx.repo.get()?)?
            ))
            .into(),
    )
}

/// What to pass to `but config target`. Without remote branches, as in a clone of an empty
/// repository, only a local branch can be the target. `git clone` set up one to track the remote.
fn target_to_suggest(repo: &gix::Repository) -> anyhow::Result<String> {
    let references = repo.references()?;
    if references.remote_branches()?.next().is_some() {
        return Ok("<remote>/<branch>".into());
    }
    let mut tracking = (references.local_branches()?.filter_map(Result::ok)).filter(|branch| {
        let name = branch.name().shorten();
        repo.branch_remote_name(name, gix::remote::Direction::Fetch)
            .is_some()
    });
    let cloned = tracking.next().filter(|_| tracking.next().is_none());
    Ok(cloned.map_or("<branch>".into(), |branch| {
        shell_quote(&branch.name().shorten().to_str_lossy()).into_owned()
    }))
}

/// Return the target branch, choosing one if there is none yet, or `None` if none can be inferred.
pub(crate) fn infer_target(ctx: &mut Context) -> anyhow::Result<Option<LocalRefName>> {
    if let Some(target) = ctx.project_meta()?.target_ref {
        return Ok(Some(target));
    }
    let target = but_workspace::init::infer_default_target_ref(&*ctx.repo.get()?)?;
    if let Some(target) = &target {
        but_api::workspace::set_target_ref_and_init_project(
            ctx,
            target.as_local_full_name_ref(),
            None,
        )?;
    }
    Ok(target)
}

#[derive(Debug)]
struct SyncOperations {
    fetch: bool,
    pr: bool,
    ci: bool,
    updates: bool,
}

impl SyncOperations {
    fn has_work(&self) -> bool {
        self.fetch || self.pr || self.ci || self.updates
    }
}

fn determine_sync_operations(
    ctx: &Context,
    fetch_interval_minutes: isize,
    last_fetch: Option<std::time::SystemTime>,
) -> SyncOperations {
    let should_sync_remote_data = if fetch_interval_minutes > 0 {
        if let Some(last_fetch) = last_fetch {
            match std::time::SystemTime::now().duration_since(last_fetch) {
                Ok(elapsed) => elapsed.as_secs() / 60 >= fetch_interval_minutes as u64,
                Err(_) => true, // System time went backwards, force sync
            }
        } else {
            true // Never synced before, force sync
        }
    } else {
        false // Negative or zero interval disables sync
    };

    // Try to acquire lock for remote data operations (fetch/pr/ci)
    let remote_data_lock = if should_sync_remote_data {
        but_core::sync::try_exclusive_inter_process_access(
            &ctx.gitdir,
            LockScope::BackgroundRefreshOperations,
        )
        .ok()
    } else {
        None
    };

    let update_check_interval_sec = ctx.settings.app_updates_check_interval_sec;
    let should_check_updates = if update_check_interval_sec == 0 {
        None
    } else {
        let cache = Context::app_cache();
        let should_check = but_update::last_checked(&cache)
            .ok()
            .flatten()
            .map(|last_check| {
                let now = chrono::Utc::now();
                let elapsed = now.signed_duration_since(last_check);
                elapsed.num_seconds() >= update_check_interval_sec as i64
            })
            .unwrap_or(true); // No cache exists - this is first check, should check
        should_check.then_some(cache)
    };

    // Try to acquire lock for update check by attempting to get a non-blocking transaction
    let can_check_updates = if let Some(mut cache) = should_check_updates {
        !but_update::is_probably_still_running(&mut cache)
    } else {
        false
    };

    let can_sync_remote_data = remote_data_lock.is_some();

    // Locks are dropped here, allowing the spawned child process to acquire them
    SyncOperations {
        fetch: can_sync_remote_data,
        pr: can_sync_remote_data,
        ci: can_sync_remote_data,
        updates: can_check_updates,
    }
}

fn spawn_background_sync(
    args: &Args,
    out: &mut OutputChannel,
    last_fetch: Option<std::time::SystemTime>,
    operations: SyncOperations,
    silent: bool,
) {
    let mut cmd = {
        match current_exe_for_but_exec() {
            Ok(but_path) => tokio::process::Command::new(but_path),
            Err(e) => {
                tracing::error!(error = %e, "failed to resolve but binary path");
                // We don't want to cause a crash just because we can't spawn background sync, so we fail
                // silently instead
                return;
            }
        }
    };
    cmd.arg("-C")
        .arg(&args.current_dir)
        .arg("refresh-remote-data");

    if operations.fetch {
        cmd.arg("--fetch");
    }
    if operations.pr {
        cmd.arg("--pr");
    }
    if operations.ci {
        cmd.arg("--ci");
    }
    if operations.updates {
        cmd.arg("--updates");
    }

    cmd.stderr(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .group()
        .kill_on_drop(false);

    if cmd.spawn().is_ok() && !silent {
        // Only show "last fetch" message if we're actually fetching
        let msg = if operations.fetch {
            last_fetch
                .and_then(|t| {
                    std::time::SystemTime::now()
                        .duration_since(t)
                        .ok()
                        .map(|elapsed| {
                            let secs = elapsed.as_secs();
                            if secs < 60 {
                                format!("Last fetch was {secs}s ago. ")
                            } else if secs < 3600 {
                                format!("Last fetch was {}m ago. ", secs / 60)
                            } else if secs < 86400 {
                                format!("Last fetch was {}h ago. ", secs / 3600)
                            } else {
                                format!("Last fetch was {}d ago. ", secs / 86400)
                            }
                        })
                })
                .unwrap_or_default()
        } else {
            String::new()
        };

        writeln!(
            out,
            "{}",
            theme::get()
                .hint
                .paint(format!("{msg}Initiated a background sync..."))
        )
        .ok();
    }
}

/// Check if we're on gitbutler/workspace with non-workspace commits on top.
/// If so, refuse and point at `but teardown`, which keeps that work.
fn check_workspace_commits_before_init(repo: &gix::Repository) -> CliResult<()> {
    let head = repo.head()?;
    let head_name = head
        .referent_name()
        .map(|n| n.shorten().to_string())
        .unwrap_or_default();

    if head_name != "gitbutler/workspace" {
        return Ok(());
    }

    let mut workspace_ref = repo.find_reference(WORKSPACE_REF_NAME)?;
    let workspace_commit = workspace_ref.peel_to_commit()?;
    let message = workspace_commit.message_raw()?;
    let message_str = String::from_utf8_lossy(message);
    let first_line = message_str.lines().next().unwrap_or("");

    // If the first line is NOT a workspace commit, someone has committed on top
    if !first_line.starts_with("GitButler Workspace Commit") {
        return Err(bad_input(
            "The tip of gitbutler/workspace is not a workspace commit, \
            most likely because `git commit` added a commit on top of it.",
        )
        .hint(
            "Run `but teardown`. It undoes commits on top of the workspace commit and keeps \
            their changes as uncommitted. It then leaves workspace mode on one applied branch; \
            the others stay unapplied until you run `but apply <branch>`.",
        )
        .into());
    }

    Ok(())
}

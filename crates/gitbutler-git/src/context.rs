use std::{path::Path, time::UNIX_EPOCH};

use anyhow::{Context as _, Result, anyhow};
use but_askpass as askpass;
use but_core::{extract_remote_name_and_short_name, ref_metadata::StackId};
use but_ctx::Context;
use but_error::Code;
use serde::Serialize;

#[derive(Debug, PartialEq, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PushResult {
    /// The name of the remote the push defaulted to.
    ///
    /// A branch may track a different remote, so read the remote off each entry's
    /// refname in [`Self::branch_to_remote`] rather than this one when acting on a branch.
    pub remote: String,
    /// The list of pushed branches with their remote refnames and the branch name on the remote.
    ///
    /// Format: `(branch_name, remote_refname, remote_branch_name)`. The last element is the
    /// refname with `refs/remotes/<remote>/` already stripped, so callers never have to
    /// know where the remote name ends.
    #[serde(serialize_with = "serialize_branch_to_remote")]
    pub branch_to_remote: Vec<(String, gix::refs::FullName, String)>,
    /// The list of branches with their before/after commit SHAs.
    ///
    /// Format: `(branch_name, before_sha, after_sha)`.
    pub branch_sha_updates: Vec<(String, String, String)>,
}

/// Higher-level fetch and push helpers implemented for [`Context`].
#[expect(clippy::too_many_arguments)]
pub trait GitContextExt {
    /// Fetch from the given remote using its configured fetch refspecs.
    fn fetch(&self, remote_name: &str, askpass: Option<String>) -> Result<()>;

    /// Returns the stderr output of the Git executable if used.
    fn push<B>(
        &self,
        head: gix::ObjectId,
        branch: B,
        with_force: bool,
        force_push_protection: bool,
        refspec: Option<String>,
        askpass_broker: Option<Option<StackId>>,
        push_opts: Vec<String>,
    ) -> Result<String>
    where
        B: TryInto<gix::refs::FullName>,
        B::Error: Into<anyhow::Error>;

    /// Push a temporary branch to the remote and immediately delete it again.
    fn git_test_push(
        &self,
        remote_name: &str,
        branch_name: &str,
        askpass: Option<Option<StackId>>,
    ) -> Result<()>;
}

impl GitContextExt for Context {
    fn fetch(&self, remote_name: &str, askpass: Option<String>) -> Result<()> {
        fetch_with_askpass(self.workdir_or_gitdir()?, remote_name, askpass)
    }

    fn push<B>(
        &self,
        head: gix::ObjectId,
        branch: B,
        with_force: bool,
        force_push_protection: bool,
        refspec: Option<String>,
        askpass_broker: Option<Option<StackId>>,
        push_opts: Vec<String>,
    ) -> Result<String>
    where
        B: TryInto<gix::refs::FullName>,
        B::Error: Into<anyhow::Error>,
    {
        push_with_askpass(
            &*self.repo.get()?,
            head,
            branch,
            with_force,
            force_push_protection,
            None,
            refspec,
            askpass_broker,
            push_opts,
        )
    }

    fn git_test_push(
        &self,
        remote_name: &str,
        branch_name: &str,
        askpass: Option<Option<StackId>>,
    ) -> Result<()> {
        let target_branch_refname: gix::refs::FullName =
            format!("refs/remotes/{remote_name}/{branch_name}").try_into()?;
        let repo = self.repo.get()?;
        let mut branch = repo
            .try_find_reference(&target_branch_refname.to_string())?
            .ok_or(anyhow!("failed to find branch {target_branch_refname}"))?;

        let commit_id = branch.peel_to_commit()?.id;
        let branch_name = format!("test-push-{}", now_ms());
        let refname: gix::refs::FullName =
            format!("refs/remotes/{remote_name}/{branch_name}").try_into()?;

        self.push(
            commit_id,
            refname.clone(),
            false,
            false,
            None,
            askpass,
            vec![],
        )
        .map_err(|err| anyhow!(err.to_string()))?;

        let empty_refspec = Some(format!(":refs/heads/{branch_name}"));
        self.push(
            commit_id,
            refname,
            false,
            false,
            empty_refspec,
            askpass,
            vec![],
        )
        .map_err(|err| anyhow!(err.to_string()))?;

        Ok(())
    }
}

/// Fetch from `remote_name`, forwarding credential prompts through the application askpass broker
/// when it is enabled.
///
/// The fetch runs on its own thread and runtime so synchronous API callers don't block the runtime
/// responsible for delivering askpass responses.
pub fn fetch_with_askpass(
    repo_path: impl AsRef<Path>,
    remote_name: &str,
    action: Option<String>,
) -> Result<()> {
    with_askpass(repo_path, remote_name, action, RemoteCall::Fetch(None))
}

/// Fetch what a push to the remote-tracking branch `branch` would replace, and return its commit if
/// it is there. `branch` stays as it is, as the clone may not fetch it, or fetch it from elsewhere.
pub fn fetch_push_destination_with_askpass(
    repo: &gix::Repository,
    branch: &gix::refs::FullNameRef,
) -> Result<Option<gix::ObjectId>> {
    use gix::remote::Direction;
    // Another push can run at the same time.
    let fetched = format!("refs/gitbutler/push-destination-{}", std::process::id());
    let (mut from, name) = remote_tracking_branch_parts(repo, branch)?;
    let remote = repo.find_remote(from.as_str())?;
    // A remote can push to another place than it fetches from, like a fork.
    if let Some(url) = remote.url(Direction::Push)
        && Some(url) != remote.url(Direction::Fetch)
    {
        from = url.to_bstring().to_string();
    }
    let refspec = format!("+refs/heads/{name}:{fetched}");
    let call = RemoteCall::Fetch(Some(refspec));
    if let Err(err) = with_askpass(repo.git_dir(), &from, Some("push".into()), call) {
        return match err.downcast_ref::<GitError>() {
            Some(crate::Error::RefNotFound(_)) => Ok(None),
            _ => Err(err),
        };
    }
    // Otherwise `repo` can take a second to see objects that arrived in a pack.
    repo.objects.store_ref().mark_disk_state_stale();
    let mut fetched = repo.find_reference(&fetched)?;
    let commit = fetched.peel_to_commit()?.id;
    fetched.delete()?;
    Ok(Some(commit))
}

/// Prune the remote-tracking refs of `remote_name` whose branches are gone from it, as
/// [`fetch_with_askpass()`] fetches.
pub fn prune_with_askpass(
    repo_path: impl AsRef<Path>,
    remote_name: &str,
    action: Option<String>,
) -> Result<()> {
    with_askpass(repo_path, remote_name, action, RemoteCall::Prune)
}

/// Fetch `object_ids` from `remote_name`, the objects a partial clone is missing, as
/// [`fetch_with_askpass()`] fetches refs.
pub fn fetch_objects_with_askpass(
    repo_path: impl AsRef<Path>,
    remote_name: &str,
    object_ids: &[gix::ObjectId],
    action: Option<String>,
) -> Result<()> {
    let call = RemoteCall::FetchObjects(object_ids.to_vec());
    with_askpass(repo_path, remote_name, action, call)
}

enum RemoteCall {
    /// With a refspec to use instead of the configured ones.
    Fetch(Option<String>),
    FetchObjects(Vec<gix::ObjectId>),
    Prune,
}

impl RemoteCall {
    fn git_command(&self) -> &'static str {
        match self {
            RemoteCall::Fetch(_) | RemoteCall::FetchObjects(_) => "git fetch",
            RemoteCall::Prune => "git remote prune",
        }
    }
}

fn with_askpass(
    repo_path: impl AsRef<Path>,
    remote_name: &str,
    action: Option<String>,
    call: RemoteCall,
) -> Result<()> {
    let on_prompt = if askpass::get_broker().is_some() {
        Some(move |prompt: String| handle_git_prompt_fetch(prompt, action.clone()))
    } else {
        None
    };

    let repo_path = repo_path.as_ref().to_owned();
    let remote = remote_name.to_owned();
    let command = call.git_command();
    let result = std::thread::spawn(move || -> Result<_> {
        let runtime = tokio::runtime::Runtime::new().context(
            but_error::Context::new(format!("failed to initialize async runtime for {command}"))
                .with_code(Code::Unknown),
        )?;
        let run = || {
            runtime.block_on(async {
                let (executor, on_prompt) =
                    (crate::tokio::TokioExecutor::default(), on_prompt.clone());
                match &call {
                    RemoteCall::Fetch(refspec) => {
                        crate::fetch(&repo_path, executor, &remote, refspec.as_deref(), on_prompt)
                            .await
                    }
                    RemoteCall::FetchObjects(object_ids) => {
                        crate::fetch_objects(&repo_path, executor, &remote, object_ids, on_prompt)
                            .await
                    }
                    RemoteCall::Prune => {
                        crate::prune(&repo_path, executor, &remote, on_prompt).await
                    }
                }
            })
        };
        Ok(match run() {
            // Another process fetching this repository at once, as an agent's `but` or `git`,
            // moved a ref this one meant to move. Once that's done, running again works.
            Err(err) if lost_ref_race(&err) => {
                std::thread::sleep(std::time::Duration::from_secs(1));
                run()
            }
            done => done,
        })
    })
    .join()
    .map_err(|panic| {
        let reason = if let Some(message) = panic.downcast_ref::<String>() {
            message.clone()
        } else if let Some(message) = panic.downcast_ref::<&'static str>() {
            (*message).to_owned()
        } else {
            "unknown panic payload".to_owned()
        };

        anyhow!("{command} worker thread panicked: {reason}").context(
            but_error::Context::new(format!("{command} failed unexpectedly"))
                .with_code(Code::Unknown),
        )
    })??;
    result.map_err(map_needs_authorization)
}

/// The concrete error type produced by fetch/push through the tokio executor.
type GitError = crate::Error<crate::repository::Error<crate::tokio::TokioExecutor>>;

/// Whether Git refused to move a ref because another process moved it meanwhile, as it says
/// with "cannot lock ref '…': is at … but expected …".
fn lost_ref_race(err: &GitError) -> bool {
    matches!(
        err,
        crate::Error::Backend(crate::repository::RepositoryError::Failed { stderr, .. })
            if stderr.lines().any(|line| line.contains("cannot lock ref") && line.contains("but expected"))
    )
}

/// Convert the error into an anyhow error, giving `NeedsAuthorization` failures a message that
/// tells the user what to do about it (see [`needs_authorization_message`]); every other error
/// converts as-is.
fn map_needs_authorization(err: GitError) -> anyhow::Error {
    let crate::Error::Backend(crate::repository::RepositoryError::NeedsAuthorization(ref prompt)) =
        err
    else {
        return err.into();
    };
    let context =
        but_error::Context::new_static(Code::ProjectGitAuth, needs_authorization_message(prompt));
    anyhow::Error::from(err).context(context)
}

/// Git's exit code and what it wrote to stderr, if `err` is a clone, fetch or push that failed
/// for a reason without an [`Error`](crate::Error) variant of its own.
pub fn git_failure(err: &anyhow::Error) -> Option<(usize, &str)> {
    use crate::repository::RepositoryError::Failed;
    match err.downcast_ref::<GitError>()? {
        crate::Error::Backend(Failed { status, stderr, .. })
        | crate::Error::AuthorizationFailed(Failed { status, stderr, .. }) => {
            Some((*status, stderr))
        }
        _ => None,
    }
}

/// What Git said if `err` is a fetch or push that Git gave up on with exit code 128, the code of
/// its `die()`. That nearly always means it couldn't talk to the remote: the URL is wrong, the
/// host can't be reached, the credentials are refused or the connection dropped. Git also dies
/// when it can't write the objects it received. That is rare and isn't told apart here, as a
/// dropped connection ends with the same words.
///
/// Every other failure returns `None`, like refs that can't be written locally or a push that
/// the remote refused.
pub fn remote_failure_reason(err: &anyhow::Error) -> Option<&str> {
    git_failure(err)
        .filter(|(status, _)| *status == 128)
        .map(|(_, stderr)| stderr)
}

/// Whether `err` is a push that the remote itself turned down. The [`but_error::Context`] above it
/// says what the remote reported.
pub fn is_remote_rejection(err: &anyhow::Error) -> bool {
    matches!(
        err.downcast_ref::<GitError>(),
        Some(crate::Error::RemoteRejected(_))
    )
}

/// Pick the message the app shows for a `NeedsAuthorization` failure based on the raw askpass
/// prompt. Without this, the user sees the prompt Git wanted answered
/// (e.g. `Username for 'https://github.com': `) with no hint at the actual problem: nothing could
/// answer the prompt, most commonly because no credential helper is configured.
///
/// The message is static on purpose so it reads the same for every remote and prompt. The prompt
/// itself stays in the error chain for local diagnosis.
fn needs_authorization_message(prompt: &str) -> &'static str {
    if prompt.starts_with("Username for ") || prompt.starts_with("Password for ") {
        "Git couldn't obtain credentials for the remote. Configure a git credential helper (for example Git Credential Manager), or switch the remote to SSH."
    } else if prompt.starts_with("Enter passphrase") {
        "Git asked for an SSH key passphrase and none could be provided. Add the key to your ssh-agent and try again."
    } else {
        "Git asked for input that GitButler couldn't provide."
    }
}

/// Returns the stderr output of the Git executable if used. With force, the remote branch has to be
/// at `expected_tip`, if there is one.
#[allow(clippy::too_many_arguments)]
pub fn push_with_askpass<B>(
    repo: &gix::Repository,
    head: gix::ObjectId,
    branch: B,
    with_force: bool,
    force_push_protection: bool,
    expected_tip: Option<gix::ObjectId>,
    refspec: Option<String>,
    askpass_broker: Option<Option<but_core::Id<'S'>>>,
    push_opts: Vec<String>,
) -> Result<String>
where
    B: TryInto<gix::refs::FullName>,
    B::Error: Into<anyhow::Error>,
{
    let branch: gix::refs::FullName = branch.try_into().map_err(Into::into)?;
    let (remote, branch_name) = remote_tracking_branch_parts(repo, branch.as_ref())?;
    let refspec = refspec.unwrap_or_else(|| format!("{head}:refs/heads/{branch_name}"));

    let on_prompt = if askpass::get_broker().is_some() {
        Some(move |prompt: String| handle_git_prompt_push(prompt, askpass_broker))
    } else {
        None
    };

    let repo_path = repo.git_dir().to_owned();
    let result = std::thread::spawn(move || -> Result<_> {
        let runtime = tokio::runtime::Runtime::new().context(
            but_error::Context::new("failed to initialize async runtime for git push")
                .with_code(Code::Unknown),
        )?;
        let refspec = crate::RefSpec::parse(&refspec).context(
            but_error::Context::new(format!("failed to parse git push refspec `{refspec}`"))
                .with_code(Code::Validation),
        )?;
        Ok(runtime.block_on(crate::push(
            repo_path,
            crate::tokio::TokioExecutor::default(),
            &remote,
            refspec,
            with_force,
            force_push_protection,
            expected_tip,
            on_prompt,
            push_opts,
        )))
    })
    .join()
    .map_err(|panic| {
        let reason = if let Some(message) = panic.downcast_ref::<String>() {
            message.clone()
        } else if let Some(message) = panic.downcast_ref::<&'static str>() {
            (*message).to_owned()
        } else {
            "unknown panic payload".to_owned()
        };

        anyhow!("git push worker thread panicked: {reason}").context(
            but_error::Context::new("git push failed unexpectedly").with_code(Code::Unknown),
        )
    })??;
    match result {
            Ok(stderr) => Ok(stderr),
            Err(err) => match err {
                crate::Error::ForcePushProtection(e) => Err(anyhow!(
                    "The force push was blocked because the remote branch contains commits that would be overwritten.\n\n{e}"
                )
                .context(Code::GitForcePushProtection)),
                crate::Error::GerritNoNewChanges(_) => {
                    // Treat "no new changes" as success for Gerrit.
                    Ok(String::new())
                }
                crate::Error::NonFastForward(_) => Err(err).context(Code::GitNonFastForward),
                crate::Error::RemoteRejected(_) => {
                    let refusal = but_error::Context::new(err.to_string())
                        .with_code(Code::PreconditionFailed);
                    Err(err).context(refusal)
                }
                _ => Err(map_needs_authorization(err)),
            },
        }
}

fn serialize_branch_to_remote<S>(
    branch_to_remote: &[(String, gix::refs::FullName, String)],
    serializer: S,
) -> std::result::Result<S::Ok, S::Error>
where
    S: serde::Serializer,
{
    branch_to_remote
        .iter()
        .map(|(branch_name, refname, remote_branch_name)| {
            (branch_name, refname.to_string(), remote_branch_name)
        })
        .collect::<Vec<_>>()
        .serialize(serializer)
}

fn remote_tracking_branch_parts(
    repo: &gix::Repository,
    branch: &gix::refs::FullNameRef,
) -> Result<(String, String)> {
    let (remote, short_name) = extract_remote_name_and_short_name(branch, &repo.remote_names())
        .ok_or_else(|| anyhow!("failed to determine remote and branch name for `{branch}`"))?;
    let short_name = std::str::from_utf8(short_name.as_ref())
        .context(format!("branch name for `{branch}` is not valid UTF-8"))?
        .to_owned();
    Ok((remote, short_name))
}

fn now_ms() -> u128 {
    UNIX_EPOCH
        .elapsed()
        .expect("system time is set before the Unix epoch")
        .as_millis()
}

async fn handle_git_prompt_push(
    prompt: String,
    askpass: Option<Option<StackId>>,
) -> Option<String> {
    if let Some(branch_id) = askpass {
        tracing::info!("received prompt for branch push {branch_id:?}: {prompt:?}");
        askpass::get_broker()
            .expect("askpass broker must be initialized")
            .submit_prompt(prompt, askpass::Context::Push { branch_id })
            .await
    } else {
        tracing::warn!("received askpass push prompt but no broker was supplied; returning None");
        None
    }
}

async fn handle_git_prompt_fetch(prompt: String, askpass: Option<String>) -> Option<String> {
    if let Some(action) = askpass {
        tracing::info!("received prompt for fetch with action {action:?}: {prompt:?}");
        askpass::get_broker()
            .expect("askpass broker must be initialized")
            .submit_prompt(prompt, askpass::Context::Fetch { action })
            .await
    } else {
        tracing::warn!("received askpass fetch prompt but no broker was supplied; returning None");
        None
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use but_error::{AnyhowContextExt, Code};
    use but_testsupport::{gix_testtools, open_repo};

    use super::{lost_ref_race, map_needs_authorization, remote_tracking_branch_parts};

    fn repo_with_registered_remotes() -> anyhow::Result<gix::Repository> {
        let fixture_path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../but-core/tests/fixtures/scenario/multiple-remotes-with-tracking-branches.sh");
        let root = gix_testtools::scripted_fixture_read_only(fixture_path)
            .map_err(anyhow::Error::from_boxed)?;
        Ok(open_repo(&root)?.with_object_memory())
    }

    #[test]
    fn only_a_ref_another_process_moved_is_fetched_again() {
        let failed = |stderr: &str| {
            crate::Error::Backend(crate::repository::RepositoryError::Failed {
                status: 1,
                args: vec![],
                stdout: String::new(),
                stderr: stderr.to_owned(),
            })
        };
        assert!(
            lost_ref_race(&failed(
                "error: cannot lock ref 'refs/remotes/origin/main': is at 1111111 but expected 2222222"
            )),
            "another fetch moved it, so the next one works"
        );
        assert!(
            !lost_ref_race(&failed(
                "error: cannot lock ref 'refs/remotes/origin/topic/sub': 'refs/remotes/origin/topic' \
                 exists; cannot create 'refs/remotes/origin/topic/sub'"
            )),
            "a ref in the way stays in the way, so fetching again can't help"
        );
    }

    #[test]
    fn needs_authorization_message_is_static() {
        // Prompts vary by remote, account, and key; the message must not.
        for (prompt, expected_start) in [
            (
                "Username for 'https://github.com': ",
                "Git couldn't obtain credentials for the remote.",
            ),
            (
                "Password for 'https://octocat@github.com/acme/private': ",
                "Git couldn't obtain credentials for the remote.",
            ),
            (
                "Enter passphrase for key '/home/octocat/.ssh/id_ed25519': ",
                "Git asked for an SSH key passphrase",
            ),
            (
                "Token for octocat at git.acme.internal: ",
                "Git asked for input that GitButler couldn't provide.",
            ),
        ] {
            let err = map_needs_authorization(crate::Error::Backend(
                crate::repository::RepositoryError::NeedsAuthorization(prompt.to_owned()),
            ));
            let context = err.custom_context().expect("code and message are attached");
            let message = context.message.expect("a message is always set");

            assert_eq!(
                context.code,
                Code::ProjectGitAuth,
                "every prompt kind keeps the code the app's error handling is keyed on"
            );
            assert!(
                message.starts_with(expected_start),
                "{prompt:?} should produce {expected_start:?}, got {message:?}"
            );
            for detail in ["octocat", "github.com", "acme", "id_ed25519"] {
                assert!(
                    !message.contains(detail),
                    "{detail:?} from {prompt:?} ended up in the message: {message:?}"
                );
            }
            assert!(
                format!("{err:#}").contains(prompt.trim()),
                "the raw prompt stays in the error chain"
            );
        }
    }

    #[test]
    fn remote_tracking_branch_parts_handles_registered_remote_with_slashes() -> anyhow::Result<()> {
        let repo = repo_with_registered_remotes()?;
        let branch: &gix::refs::FullNameRef = "refs/remotes/nested/remote/feature/a".try_into()?;

        let (remote, short_name) = remote_tracking_branch_parts(&repo, branch)?;

        assert_eq!(remote, "nested/remote");
        assert_eq!(short_name, "feature/a");
        Ok(())
    }

    #[test]
    fn remote_tracking_branch_parts_rejects_ambiguous_unregistered_remote() -> anyhow::Result<()> {
        let repo = repo_with_registered_remotes()?;
        let branch: &gix::refs::FullNameRef =
            "refs/remotes/nested/non-existing/feature".try_into()?;

        let err = remote_tracking_branch_parts(&repo, branch).unwrap_err();

        assert_eq!(
            err.to_string(),
            "failed to determine remote and branch name for `refs/remotes/nested/non-existing/feature`"
        );
        Ok(())
    }
}

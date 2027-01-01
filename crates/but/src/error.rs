use std::borrow::Cow;
use std::ffi::OsString;
use std::fmt::Display;
use std::panic::Location;

use gix::bstr::ByteSlice as _;

use crate::{
    theme::{self, Paint},
    utils::rejection::shell_quote,
};

/// Signifies that a command could not complete its intended action due to the user providing input
/// that is somehow invalid.
///
/// Think of this as the `but` equivalent of a 4xx HTTP response.
#[derive(Debug)]
pub struct BadInput {
    /// A message to print verbatim to the user
    message: String,
    arg_name: Option<String>,
    arg_value: Option<String>,
    hint: Option<String>,
    /// A stable code that telemetry can filter on
    code: Option<Cow<'static, str>>,
    /// Where the bad input was raised, which tells failures apart in telemetry
    location: &'static Location<'static>,
}

impl BadInput {
    #[track_caller]
    pub fn new<S: AsRef<str>>(message: S) -> Self {
        Self {
            message: message.as_ref().to_string(),
            arg_name: None,
            arg_value: None,
            hint: None,
            code: None,
            location: Location::caller(),
        }
    }

    pub fn arg_name<S: AsRef<str>>(mut self, name: S) -> Self {
        self.arg_name = Some(name.as_ref().to_string());
        self
    }

    pub fn arg_value<S: AsRef<str>>(mut self, value: S) -> Self {
        self.arg_value = Some(value.as_ref().to_string());
        self
    }

    pub fn hint<S: AsRef<str>>(mut self, hint: S) -> Self {
        self.hint = Some(hint.as_ref().to_string());
        self
    }

    /// Add a stable code that telemetry can filter on.
    pub fn code(mut self, code: impl Into<Cow<'static, str>>) -> Self {
        self.code = Some(code.into());
        self
    }

    pub(crate) fn argument_name(&self) -> Option<&str> {
        self.arg_name.as_deref()
    }

    pub(crate) fn error_code(&self) -> Option<&str> {
        self.code.as_deref()
    }

    pub(crate) fn has_hint(&self) -> bool {
        self.hint.is_some()
    }
}

/// The hint for when restoring a snapshot would have to move a branch checked out in a worktree.
pub(crate) const REVERSE_OPERATION_HINT: &str = "Reverse the operation with its inverse instead, \
    such as `but move <commit> --branch <branch>`, `but reword <commit>` or `but uncommit <commit>`";

/// The hint for a remote-tracking target that no local branch tracks.
pub(crate) fn track_remote_target_hint(
    unresolved: &but_core::ref_metadata::UnresolvedLegacyTargetRefError,
) -> String {
    match &unresolved.track_command {
        Some(command) => format!(
            "Make a local branch track {} with `{command}`, \
            or choose a local target branch with `but config target <branch>`",
            unresolved.target_ref.shorten()
        ),
        None => "Choose a local target branch with `but config target <branch>`".to_owned(),
    }
}

#[track_caller]
pub(crate) fn bad_input<S: AsRef<str>>(message: S) -> BadInput {
    BadInput::new(message)
}

// The `Error: ` prefix is added by the consumer: `print_and_exit_non_zero`
// for directly printed errors, and anyhow's termination handler for errors
// converted via `into_internal`. Embedding it here would double it up.
impl Display for BadInput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let t = theme::get();

        match (&self.arg_name, &self.arg_value) {
            (Some(name), Some(value)) => {
                writeln!(
                    f,
                    "Bad input '{}' for '{}'",
                    t.attention.paint(value),
                    t.attention.paint(name),
                )?;
                writeln!(f)?;
            }
            (Some(name), None) => {
                writeln!(f, "Bad input for '{}'", t.attention.paint(name),)?;
                writeln!(f)?;
            }
            (None, Some(value)) => {
                writeln!(f, "Bad input '{}'", t.attention.paint(value))?;
                writeln!(f)?;
            }
            _ => (),
        }

        writeln!(f, "{}", self.message)?;

        if let Some(hint) = &self.hint {
            writeln!(f)?;
            writeln!(f, "{}", t.hint.paint(format!("Hint: {hint}")))?;
        }

        Ok(())
    }
}

#[derive(Debug)]
pub enum CliError {
    BadInput(BadInput),
    /// We tried to execute the subcommand as an external command, but that command was not found.
    ExternalCommandNotFound(OsString),
    ExternalCommandFailed(i32),
    /// Something went wrong internally, at the location that made it a `CliError`.
    Internal(anyhow::Error, &'static Location<'static>),
    /// The command failed before its handler started, at the location that made it a `CliError`.
    Initialization(anyhow::Error, &'static Location<'static>),
    /// The CLI output was a "rejection". See [`CliOutputHuman::is_rejection`] for more details.
    CommandRejection,
}

impl From<BadInput> for CliError {
    fn from(value: BadInput) -> Self {
        Self::BadInput(value)
    }
}

impl<E> From<E> for CliError
where
    E: Into<anyhow::Error>,
{
    /// Errors record the location of this call, so convert with `?`, `.into()` or a direct
    /// call. Passing `CliError::from` or `Into::into` to `map_err` records a line in `core`.
    #[track_caller]
    fn from(value: E) -> Self {
        let error = match value.into().downcast::<Carried>() {
            Ok(Carried(error)) => return error,
            Err(error) => error,
        };
        if error.downcast_ref::<but_error::Code>()
            == Some(&but_error::Code::ConflictedCommitCheckout)
        {
            return CliError::BadInput(bad_input("Cannot check out a conflicted commit.").hint(
                "Run `but switch --workspace` and start conflict resolution with `but resolve`",
            ));
        }
        if error.downcast_ref::<but_error::Code>() == Some(&but_error::Code::AuthorMissing) {
            return CliError::BadInput(
                bad_input("Git doesn't know who the author is.")
                    .code("AuthorMissing")
                    .hint(
                        "Set your name and email with `git config --global user.name \"<name>\"` \
                        and `git config --global user.email \"<email>\"`, then retry (an agent has \
                        to ask the user for them)",
                    ),
            );
        }
        if error.is::<but_core::worktree::checkout::UncommittedChangesInTheWay>()
            && let Some(refusal) = error.downcast_ref::<but_error::Context>()
        {
            return CliError::BadInput(
                bad_input(refusal.to_string())
                    .code("PreconditionFailed")
                    .hint("Run `but commit -b <branch> <file>` to keep those files or `but discard <file>` to drop them, then retry"),
            );
        }
        if let Some(denied) = error.downcast_ref::<but_core::git_config::WriteDenied>() {
            return CliError::BadInput(
                bad_input(denied.to_string())
                    .code("GitConfigWriteDenied")
                    .hint(
                        "If a sandbox protects that file, run this command outside of it (an agent \
                        may have to ask the user to). GitButler has to write it when first used in \
                        a repository and for `but pull`, while most other commands work without",
                    ),
            );
        }
        if let Some(refusal) = error.downcast_ref::<gitbutler_oplog::BranchInOtherWorktree>() {
            return CliError::BadInput(bad_input(refusal.to_string()).hint(REVERSE_OPERATION_HINT));
        }
        if let Some(refusal) = error.downcast_ref::<gitbutler_oplog::OtherWorktreeSwitched>() {
            return CliError::BadInput(bad_input(refusal.to_string()).hint(format!(
                "Run `git -C {} switch {}`, then retry",
                crate::utils::rejection::shell_quote(&refusal.dir.to_string_lossy()),
                crate::utils::rejection::shell_quote(&refusal.before.shorten().to_string())
            )));
        }
        if error.is::<but_workspace::legacy::push::PrePushHookFailed>()
            && let Some(refusal) = error.downcast_ref::<but_error::Context>()
        {
            return CliError::BadInput(
                bad_input(refusal.to_string())
                    .code("PrePushHookFailed")
                    .hint(
                        "Fix what the hook reports, then retry, or skip the hook with `--no-hooks`",
                    ),
            );
        }
        if gitbutler_git::is_remote_rejection(&error)
            && let Some(refusal) = error.downcast_ref::<but_error::Context>()
        {
            return CliError::BadInput(bad_input(refusal.to_string()).code("RemoteRejected").hint(
                "Fix what the remote reports, then retry. After a race with another push or \
                        a server error, retrying may be enough",
            ));
        }
        if let Some(reason) = gitbutler_git::remote_failure_reason(&error) {
            return CliError::BadInput(bad_input(reason).code("RemoteUnavailable").hint(
                "Check the remote's URL with `git remote -v`, your network connection and your \
                credentials, then retry",
            ));
        }
        if let Some(missing) = error.downcast_ref::<but_workspace::init::MissingUpstreamError>() {
            let hint = match &missing.replacement {
                Some(branch) => format!(
                    "The remote may have renamed that branch. Run `but config target {}` to use the \
                     one it has now",
                    shell_quote(&branch.shorten().to_str_lossy())
                ),
                None => "If the remote renamed that branch, run `but config target <remote>/<branch>` \
                         with the `HEAD branch` that `git remote show <remote>` prints. If it never \
                         had the branch, publish yours with `git push`"
                    .to_owned(),
            };
            return CliError::BadInput(bad_input(missing.to_string()).hint(hint));
        }
        if let Some(unresolved) =
            error.downcast_ref::<but_core::ref_metadata::UnresolvedLegacyTargetRefError>()
        {
            use but_core::ref_metadata::UnresolvedLegacyTargetReason;
            let target_ref = unresolved.target_ref.shorten();
            let (message, hint) = match unresolved.reason {
                // Making a branch track the legacy target keeps pulls coming from it, while
                // choosing a branch that tracks something else changes where pulls come from.
                UnresolvedLegacyTargetReason::NoTrackingBranch => (
                    format!(
                        "GitButler now requires the target to be a local branch, \
                        but no local branch tracks your current target, {target_ref}"
                    ),
                    track_remote_target_hint(unresolved),
                ),
                UnresolvedLegacyTargetReason::MultipleTrackingBranches => (
                    format!("Multiple local branches track {target_ref}"),
                    "Choose a local target branch with `but config target <branch>`".to_owned(),
                ),
            };
            return CliError::BadInput(bad_input(message).hint(hint));
        }
        // GitHub turned these credentials down, by an organization's policy or for lack of access.
        // The message says why, and the hint how to connect other credentials here.
        if let Some(refusal) = error.downcast_ref::<but_error::Context>()
            && matches!(
                refusal.code,
                but_error::Code::GitHubOrgOAuthRestricted
                    | but_error::Code::GitHubOrgSamlRestricted
                    | but_error::Code::GitHubTokenLifetimeRestricted
                    | but_error::Code::GitHubInsufficientPermissions
            )
        {
            return CliError::BadInput(
                bad_input(refusal.to_string())
                    .code(refusal.code.to_string())
                    .hint("To connect different GitHub credentials, run `but config forge auth` in a terminal, then retry. It prompts for input, so an agent has to ask the user to run it"),
            );
        }
        // A precondition says why the request can't be done right now. The context around it
        // names refs and hashes the user didn't type, so only its own message is shown.
        if let Some(refusal) = error.downcast_ref::<but_error::Context>()
            && refusal.code == but_error::Code::PreconditionFailed
        {
            return CliError::BadInput(bad_input(refusal.to_string()).code("PreconditionFailed"));
        }
        CliError::Internal(error, Location::caller())
    }
}

/// A [`CliError`] inside an [`anyhow::Error`], see [`CliError::carry()`].
#[derive(Debug)]
struct Carried(CliError);

impl Display for Carried {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

impl std::error::Error for Carried {}

impl CliError {
    /// Pass this through a callback that has to return [`anyhow::Error`], such as a transaction's.
    ///
    /// Converting the callback's error into a `CliError` returns this one, with its location.
    pub(crate) fn carry(self) -> anyhow::Error {
        anyhow::Error::new(Carried(self))
    }

    /// The `file:line` that raised this, with `/` separators on every platform, if it's known.
    ///
    /// Lines move between builds, so sites only compare within one version. A failure that
    /// must be found across versions needs a [code](BadInput::code).
    pub(crate) fn site(&self) -> Option<String> {
        let location = match self {
            Self::BadInput(value) => value.location,
            Self::Internal(_, location) | Self::Initialization(_, location) => location,
            Self::ExternalCommandNotFound(_)
            | Self::ExternalCommandFailed(_)
            | Self::CommandRejection => return None,
        };
        Some(format!(
            "{}:{}",
            location.file().replace('\\', "/"),
            location.line()
        ))
    }

    /// Add context to internal errors while preserving user-facing bad input messages.
    pub fn context<C>(self, context: C) -> Self
    where
        C: Display + Send + Sync + 'static,
    {
        match self {
            Self::BadInput(value) => Self::BadInput(value),
            Self::ExternalCommandNotFound(command_name) => {
                Self::ExternalCommandNotFound(command_name)
            }
            Self::ExternalCommandFailed(code) => Self::ExternalCommandFailed(code),
            Self::CommandRejection => Self::CommandRejection,
            Self::Internal(value, location) => Self::Internal(value.context(context), location),
            Self::Initialization(value, location) => {
                Self::Initialization(value.context(context), location)
            }
        }
    }

    /// Add a hint if the error is a [`Self::BadInput`]
    pub fn hint<S: AsRef<str>>(self, hint: S) -> Self {
        match self {
            Self::BadInput(value) => Self::BadInput(value.hint(hint)),
            Self::ExternalCommandNotFound(command_name) => {
                Self::ExternalCommandNotFound(command_name)
            }
            Self::ExternalCommandFailed(code) => Self::ExternalCommandFailed(code),
            Self::Internal(value, location) => Self::Internal(value, location),
            Self::Initialization(value, location) => Self::Initialization(value, location),
            Self::CommandRejection => Self::CommandRejection,
        }
    }

    /// Add a lazily computed hint if the result is a [`CliError::BadInput`].
    fn with_hint<S: AsRef<str>>(self, make_hint: impl FnOnce() -> S) -> Self {
        match self {
            Self::BadInput(value) => Self::BadInput(value.hint(make_hint())),
            Self::ExternalCommandNotFound(command_name) => {
                Self::ExternalCommandNotFound(command_name)
            }
            Self::ExternalCommandFailed(code) => Self::ExternalCommandFailed(code),
            Self::Internal(value, location) => Self::Internal(value, location),
            Self::Initialization(value, location) => Self::Initialization(value, location),
            Self::CommandRejection => Self::CommandRejection,
        }
    }

    pub fn into_internal(self) -> anyhow::Error {
        match self {
            Self::BadInput(mut err) => {
                // the hints are unlikely to be useful for internal errors so lets just discard
                // them
                err.hint = None;

                anyhow::anyhow!("{err}")
            }
            Self::ExternalCommandNotFound(..)
            | Self::ExternalCommandFailed(..)
            | Self::CommandRejection => {
                anyhow::anyhow!("{self}")
            }
            Self::Internal(error, _) | Self::Initialization(error, _) => error,
        }
    }
}

impl Display for CliError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::BadInput(value) => value.fmt(f),
            Self::ExternalCommandNotFound(command_name) => {
                writeln!(
                    f,
                    "{}",
                    bad_input("Unrecognized subcommand").arg_value(command_name.to_string_lossy())
                )
            }
            Self::ExternalCommandFailed(code) => {
                write!(f, "External command exited with status {code}")
            }
            Self::Internal(value, _) | Self::Initialization(value, _) => value.fmt(f),
            Self::CommandRejection => {
                // The output is printed elsewhere such as by [`OutputChannel::print_cli_output`].
                f.write_str("Command rejected")
            }
        }
    }
}

pub type CliResult<T> = Result<T, CliError>;

pub trait CliResultExt<T> {
    /// Add a hint if the result is a [`CliError::BadInput`].
    fn hint<S: AsRef<str>>(self, hint: S) -> Self;

    /// Add a lazily computed hint if the result is a [`CliError::BadInput`].
    fn with_hint<S: AsRef<str>>(self, make_hint: impl FnOnce() -> S) -> Self;

    fn into_internal_error(self) -> anyhow::Result<T>;
}

impl<T> CliResultExt<T> for CliResult<T> {
    fn hint<S: AsRef<str>>(self, hint: S) -> Self {
        match self {
            Ok(_) => self,
            Err(err) => Err(err.hint(hint)),
        }
    }

    fn with_hint<S: AsRef<str>>(self, make_hint: impl FnOnce() -> S) -> Self {
        match self {
            Ok(_) => self,
            Err(err) => Err(err.with_hint(make_hint)),
        }
    }

    fn into_internal_error(self) -> anyhow::Result<T> {
        self.map_err(|err| err.into_internal())
    }
}

#[cfg(test)]
mod tests {
    use super::CliError;

    #[test]
    fn github_credential_refusals_are_bad_input_with_their_message() {
        use but_error::Code;
        for code in [
            Code::GitHubOrgOAuthRestricted,
            Code::GitHubOrgSamlRestricted,
            Code::GitHubTokenLifetimeRestricted,
            Code::GitHubInsufficientPermissions,
        ] {
            let error = anyhow::anyhow!("403 Forbidden")
                .context(but_error::Context::new_static(
                    code,
                    "Ask an organization owner",
                ))
                .context("Failed to list pull requests");
            let CliError::BadInput(refusal) = CliError::from(error) else {
                panic!("{code} is the user's to fix, not an internal error");
            };
            assert_eq!(
                (
                    refusal.message.as_str(),
                    refusal.error_code(),
                    refusal.has_hint()
                ),
                (
                    "Ask an organization owner",
                    Some(code.to_string().as_str()),
                    true
                ),
                "{code} shows GitHub's message, keeps its code and says how to switch credentials"
            );
        }
    }
}

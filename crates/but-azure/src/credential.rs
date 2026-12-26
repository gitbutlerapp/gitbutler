//! Where the token for an Azure DevOps account comes from.
//!
//! A personal access token is kept in GitButler's secret store. Git Credential Manager and the
//! Azure CLI keep their own sign-in, so for those accounts a short-lived token is requested
//! whenever one is needed, and nothing is stored.

use std::collections::HashMap;
use std::io::Write as _;
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context as _, Result, bail};
use but_secret::Sensitive;
use serde::{Deserialize, Serialize};

/// The application ID of Azure DevOps, the resource Microsoft Entra tokens are requested for.
const AZURE_DEVOPS_RESOURCE: &str = "499b84ac-1321-427f-aa17-267ca6975798";
/// Git Credential Manager doesn't say when its tokens expire. Entra tokens last at least an
/// hour, and Git Credential Manager renews them, so asking again after this is always safe.
const GCM_TOKEN_REUSE: Duration = Duration::from_secs(5 * 60);
/// Stop using a token this long before it expires, so a request doesn't race the expiry.
const EXPIRY_MARGIN: Duration = Duration::from_secs(2 * 60);

/// How a token is presented to Azure DevOps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthScheme {
    /// Personal access tokens go over HTTP Basic, with an empty username.
    Basic,
    /// Microsoft Entra access tokens go as a Bearer token.
    Bearer,
}

/// A token, and how to present it.
#[derive(Debug, Clone)]
pub struct AzureCredential {
    pub token: Sensitive<String>,
    pub scheme: AuthScheme,
}

impl AzureCredential {
    pub fn pat(token: Sensitive<String>) -> Self {
        Self {
            token,
            scheme: AuthScheme::Basic,
        }
    }

    /// A token from a Git credential helper may be an Entra access token, which Git Credential
    /// Manager uses for Azure Repos by default, or a personal access token stored there.
    fn from_git_password(token: Sensitive<String>) -> Self {
        let scheme = if looks_like_jwt(&token.0) {
            AuthScheme::Bearer
        } else {
            AuthScheme::Basic
        };
        Self { token, scheme }
    }
}

fn looks_like_jwt(token: &str) -> bool {
    token.starts_with("eyJ") && token.split('.').count() == 3
}

/// Which of the external sign-in methods can be used on this machine.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[cfg_attr(feature = "export-schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct AzureAuthMethods {
    /// Git Credential Manager is Git's credential helper for Azure DevOps.
    pub git_credential_manager: bool,
    /// The Azure CLI is installed.
    pub azure_cli: bool,
}
#[cfg(feature = "export-schema")]
but_schemars::register_sdk_type!(AzureAuthMethods);

/// Find out which external sign-in methods are available.
pub fn available_auth_methods() -> AzureAuthMethods {
    AzureAuthMethods {
        git_credential_manager: git_credential_manager_is_configured(),
        azure_cli: azure_cli()
            .arg("--version")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success()),
    }
}

fn git() -> Command {
    let mut cmd = Command::new(gix::path::env::exe_invocation());
    cmd.env("GIT_TERMINAL_PROMPT", "0");
    cmd
}

fn git_credential_manager_is_configured() -> bool {
    let Ok(output) = git()
        .args([
            "config",
            "--get-urlmatch",
            "credential.helper",
            "https://dev.azure.com/",
        ])
        .output()
    else {
        return false;
    };
    output.status.success() && String::from_utf8_lossy(&output.stdout).contains("manager")
}

/// Ask Git's credential helpers for the credentials of `organization`.
///
/// With `interactive`, Git Credential Manager may show its sign-in window; otherwise it must
/// answer from what it already has. Returns `None` when no credentials are available.
pub(crate) fn git_credential_fill(
    organization: &str,
    interactive: bool,
) -> Result<Option<(String, AzureCredential)>> {
    let mut cmd = git();
    cmd.args(["credential", "fill"]);
    if !interactive {
        cmd.env("GCM_INTERACTIVE", "never");
    }
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("Failed to run git credential")?;
    // `path` only reaches helpers that use it, as Git Credential Manager does for Azure Repos,
    // where it selects the organization.
    let input = format!("protocol=https\nhost=dev.azure.com\npath={organization}\n\n");
    child
        .stdin
        .take()
        .context("git credential has no input")?
        .write_all(input.as_bytes())?;
    let output = child.wait_with_output()?;
    if !output.status.success() {
        // Git fails when no helper has credentials and it may not prompt.
        tracing::debug!(
            organization,
            stderr = %String::from_utf8_lossy(&output.stderr).trim(),
            "git credential fill found no Azure DevOps credentials"
        );
        return Ok(None);
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let field = |name: &str| {
        stdout.lines().find_map(|line| {
            line.strip_prefix(name)
                .and_then(|rest| rest.strip_prefix('='))
                .map(str::to_owned)
        })
    };
    let Some(password) = field("password").filter(|p| !p.is_empty()) else {
        return Ok(None);
    };
    let username = field("username").unwrap_or_default();
    Ok(Some((
        username,
        AzureCredential::from_git_password(Sensitive(password)),
    )))
}

fn azure_cli() -> Command {
    // The Azure CLI is a batch script on Windows, which only runs when named with its extension.
    let mut cmd = Command::new(if cfg!(windows) { "az.cmd" } else { "az" });
    cmd.stdin(Stdio::null());
    cmd
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CliAccessToken {
    access_token: String,
    /// Seconds since the Unix epoch; older versions of the CLI don't report it.
    #[serde(default, rename = "expires_on")]
    expires_on: Option<u64>,
}

/// Request an Azure DevOps token from the Azure CLI's current sign-in.
pub(crate) fn azure_cli_token() -> Result<(AzureCredential, Option<Instant>)> {
    let output = match azure_cli()
        .args([
            "account",
            "get-access-token",
            "--resource",
            AZURE_DEVOPS_RESOURCE,
            "--output",
            "json",
        ])
        .output()
    {
        Ok(output) => output,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            bail!("The Azure CLI isn't installed, or `az` isn't on the PATH.")
        }
        Err(err) => return Err(err).context("Failed to run the Azure CLI"),
    };
    if !output.status.success() {
        bail!(
            "The Azure CLI couldn't provide a token. Run `az login`, then try again.\n{}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    let token: CliAccessToken = serde_json::from_slice(&output.stdout)
        .context("The Azure CLI answered with something other than a token")?;
    let expires_at = token.expires_on.and_then(|expires_on| {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
        Some(Instant::now() + Duration::from_secs(expires_on.saturating_sub(now)))
    });
    Ok((
        AzureCredential {
            token: Sensitive(token.access_token),
            scheme: AuthScheme::Bearer,
        },
        expires_at,
    ))
}

/// Tokens from external sign-ins, so that each request doesn't start a process.
static TOKEN_CACHE: Mutex<Option<HashMap<String, (AzureCredential, Instant)>>> = Mutex::new(None);

/// Return the cached token for `key`, or fetch one, caching it until it's close to expiring.
pub(crate) fn cached_token(
    key: &str,
    fetch: impl FnOnce() -> Result<Option<(AzureCredential, Option<Instant>)>>,
) -> Result<Option<AzureCredential>> {
    let now = Instant::now();
    if let Some((credential, valid_until)) = TOKEN_CACHE
        .lock()
        .unwrap()
        .as_ref()
        .and_then(|cache| cache.get(key))
        && *valid_until > now
    {
        return Ok(Some(credential.clone()));
    }
    let Some((credential, expires_at)) = fetch()? else {
        forget_cached_token(key);
        return Ok(None);
    };
    let valid_until = match expires_at {
        Some(expires_at) => expires_at.checked_sub(EXPIRY_MARGIN).unwrap_or(now),
        None => now + GCM_TOKEN_REUSE,
    };
    TOKEN_CACHE
        .lock()
        .unwrap()
        .get_or_insert_default()
        .insert(key.to_owned(), (credential.clone(), valid_until));
    Ok(Some(credential))
}

pub(crate) fn forget_cached_token(key: &str) {
    if let Some(cache) = TOKEN_CACHE.lock().unwrap().as_mut() {
        cache.remove(key);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_from_git_are_presented_by_their_kind() {
        let entra = "eyJ0eXAiOiJKV1QifQ.eyJhdWQiOiJ4In0.c2ln";
        assert_eq!(
            AzureCredential::from_git_password(Sensitive(entra.into())).scheme,
            AuthScheme::Bearer
        );
        assert_eq!(
            AzureCredential::from_git_password(Sensitive("52charpersonalaccesstoken".into()))
                .scheme,
            AuthScheme::Basic
        );
    }

    #[test]
    fn cached_tokens_are_reused_until_they_expire() {
        let key = "test_cached_tokens_are_reused";
        let fetch = |token: &str, expires_in: Duration| {
            let credential = AzureCredential {
                token: Sensitive(token.to_owned()),
                scheme: AuthScheme::Bearer,
            };
            move || Ok(Some((credential, Some(Instant::now() + expires_in))))
        };
        let token = |c: Option<AzureCredential>| c.unwrap().token.0;

        let first = cached_token(key, fetch("first", Duration::from_secs(3600))).unwrap();
        assert_eq!(token(first), "first");
        let reused = cached_token(key, fetch("second", Duration::from_secs(3600))).unwrap();
        assert_eq!(token(reused), "first", "a fresh token is reused");

        forget_cached_token(key);
        let nearly_expired = cached_token(key, fetch("third", Duration::from_secs(30))).unwrap();
        assert_eq!(token(nearly_expired), "third");
        let refetched = cached_token(key, fetch("fourth", Duration::from_secs(3600))).unwrap();
        assert_eq!(
            token(refetched),
            "fourth",
            "a token about to expire is replaced"
        );
        forget_cached_token(key);
    }
}

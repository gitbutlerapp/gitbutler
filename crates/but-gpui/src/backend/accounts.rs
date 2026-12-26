//! The accounts GitButler talks to forges and its own service with. They're shared with
//! GitButler's other apps: what's added here works there and the other way round.

use anyhow::{Result, bail};
use but_azure::AzureAccountIdentifier as Azure;
use but_bitbucket::BitbucketAccountIdentifier as Bitbucket;
use but_github::GithubAccountIdentifier as GitHub;
use but_gitlab::GitlabAccountIdentifier as GitLab;
use but_secret::Sensitive;

use super::{Forge, runtime};

#[derive(Debug, Clone)]
pub enum AccountId {
    GitHub(GitHub),
    GitLab(GitLab),
    Bitbucket(Bitbucket),
    Azure(Azure),
}

/// A stored forge account, as "octocat", with how it signed in when that tells two apart.
#[derive(Debug, Clone)]
pub struct Account {
    pub forge: Forge,
    pub label: String,
    /// Who it is, as Integrations names it: the username, on its server when it has one.
    pub name: String,
    /// How it signed in, as "GitHub · token".
    pub how: &'static str,
    pub id: AccountId,
}

impl Account {
    /// Signed in with the browser, rather than with a token.
    pub fn browser(&self) -> bool {
        matches!(self.id, AccountId::GitHub(GitHub::OAuthUsername { .. }))
    }
}

pub fn accounts() -> Vec<Account> {
    let github = but_api::github::list_known_github_accounts().unwrap_or_default();
    let gitlab = but_api::gitlab::list_known_gitlab_accounts().unwrap_or_default();
    let bitbucket = but_api::bitbucket::list_known_bitbucket_accounts().unwrap_or_default();
    let azure = but_api::azure::list_known_azure_accounts().unwrap_or_default();
    let github = github.into_iter().map(|id| {
        let (label, name, how) = match &id {
            GitHub::OAuthUsername { username } => (
                username.clone(),
                username.clone(),
                "GitHub · browser sign-in",
            ),
            GitHub::PatUsername { username } => (
                format!("{username} (token)"),
                username.clone(),
                "GitHub · token",
            ),
            GitHub::Enterprise { username, host } => {
                let name = format!("{username} on {host}");
                (name.clone(), name, "GitHub Enterprise · token")
            }
        };
        Account {
            forge: Forge::GitHub,
            label,
            name,
            how,
            id: AccountId::GitHub(id),
        }
    });
    let gitlab = gitlab.into_iter().map(|id| {
        let (label, how) = match &id {
            GitLab::PatUsername { username } => (username.clone(), "GitLab · token"),
            GitLab::SelfHosted { username, host } => (
                format!("{username} on {host}"),
                "Self-hosted GitLab · token",
            ),
        };
        Account {
            forge: Forge::GitLab,
            name: label.clone(),
            how,
            label,
            id: AccountId::GitLab(id),
        }
    });
    let bitbucket = bitbucket.into_iter().map(|id| {
        let Bitbucket::ApiToken { email } = &id;
        Account {
            forge: Forge::Bitbucket,
            label: email.clone(),
            name: email.clone(),
            how: "Bitbucket · API token",
            id: AccountId::Bitbucket(id),
        }
    });
    let azure = azure.into_iter().map(|id| {
        let name = format!("{} in {}", id.username(), id.organization());
        let how = match &id {
            Azure::Pat { .. } => "Azure DevOps · token",
            Azure::GitCredentialManager { .. } => "Azure DevOps · Git Credential Manager",
            Azure::AzureCli { .. } => "Azure DevOps · Azure CLI",
        };
        Account {
            forge: Forge::Azure,
            label: name.clone(),
            name,
            how,
            id: AccountId::Azure(id),
        }
    });
    github.chain(gitlab).chain(bitbucket).chain(azure).collect()
}

pub fn forget(account: AccountId) -> Result<()> {
    match account {
        AccountId::GitHub(id) => but_api::github::forget_github_account(id),
        AccountId::GitLab(id) => but_api::gitlab::forget_gitlab_account(id),
        AccountId::Bitbucket(id) => but_api::bitbucket::forget_bitbucket_account(id),
        AccountId::Azure(id) => but_api::azure::forget_azure_account(id),
    }
}

/// Check `token` with the forge and store it. Bitbucket also needs the account's email, and
/// Azure DevOps the organization, as `other`, which the form asks for first. Returns who it
/// signed in as.
pub fn add_token(forge: Forge, token: String, other: String) -> Result<String> {
    let token = Sensitive(token.trim().to_owned());
    let handle = runtime().handle();
    Ok(match forge {
        Forge::GitHub => {
            handle
                .block_on(but_api::github::store_github_pat(token))
                .map_err(|err| rejected(forge, err))?
                .login
        }
        Forge::GitLab => {
            handle
                .block_on(but_api::gitlab::store_gitlab_pat(token))
                .map_err(|err| rejected(forge, err))?
                .username
        }
        Forge::Bitbucket => {
            let email = other.trim().to_owned();
            handle
                .block_on(but_api::bitbucket::store_bitbucket_api_token(
                    email.clone(),
                    token,
                ))
                .map_err(|err| rejected(forge, err))?;
            email
        }
        Forge::Azure => {
            let organization = other.trim().to_owned();
            handle
                .block_on(but_api::azure::store_azure_pat(organization, token))?
                .username
        }
        Forge::GitButler => {
            bail!("GitButler can't sign in to {} here yet", forge.name())
        }
    })
}

/// Check `token` with the GitHub Enterprise or self-hosted GitLab server whose API is at `url`
/// and store it. Returns who it signed in as.
pub fn add_self_hosted_token(forge: Forge, url: String, token: String) -> Result<String> {
    let (url, token) = (url.trim().to_owned(), Sensitive(token.trim().to_owned()));
    let handle = runtime().handle();
    Ok(match forge {
        Forge::GitHub => {
            handle
                .block_on(but_api::github::store_github_enterprise_pat(token, url))
                .map_err(|err| rejected(forge, err))?
                .login
        }
        Forge::GitLab => {
            handle
                .block_on(but_api::gitlab::store_gitlab_selfhosted_pat(token, url))
                .map_err(|err| rejected(forge, err))?
                .username
        }
        Forge::Bitbucket | Forge::Azure | Forge::GitButler => {
            bail!(
                "GitButler can't sign in to a self-hosted {} yet",
                forge.name()
            )
        }
    })
}

/// `err` as a refusal when `forge` turned the token down, which pasting the right one fixes.
fn rejected(forge: Forge, err: anyhow::Error) -> anyhow::Error {
    let status = match forge {
        Forge::GitHub => {
            (err.downcast_ref::<but_github::HttpStatusError>()).map(|said| said.status)
        }
        Forge::GitLab => {
            (err.downcast_ref::<but_gitlab::HttpStatusError>()).map(|said| said.status)
        }
        Forge::Bitbucket => {
            (err.downcast_ref::<but_bitbucket::HttpStatusError>()).map(|said| said.status)
        }
        Forge::Azure | Forge::GitButler => None,
    };
    if status != Some(reqwest::StatusCode::UNAUTHORIZED) {
        return err;
    }
    let fix = match forge {
        Forge::Bitbucket => "Bitbucket didn't accept that email and API token. Check both, and \
                             that the token hasn't expired."
            .to_owned(),
        _ => format!(
            "{} didn't accept that token. Check it's copied whole and hasn't expired.",
            forge.name()
        ),
    };
    err.context(but_error::Context::new(fix).with_code(but_error::Code::PreconditionFailed))
}

/// Start signing in to GitHub in the browser. Returns the code to enter there, and the
/// device code to wait for the sign-in with.
pub fn start_github_sign_in() -> Result<(String, String)> {
    let verification = runtime()
        .handle()
        .block_on(but_api::github::init_github_device_oauth())?;
    Ok((verification.user_code, verification.device_code))
}

/// Who signed in, once the browser sign-in for `device_code` has finished; it stores the
/// account then. `None` while GitHub is still waiting, an error when it never will.
pub fn github_signed_in(device_code: &str) -> Result<Option<String>> {
    match runtime()
        .handle()
        .block_on(but_api::github::check_github_auth_status(
            device_code.to_owned(),
        )) {
        Ok(status) => Ok(Some(status.login)),
        // Expired, denied and rejected sign-ins carry a code; waiting, or a network blip,
        // doesn't, and is asked about again.
        Err(err) if err.downcast_ref::<but_error::Context>().is_some() => Err(err),
        Err(_) => Ok(None),
    }
}

/// Whether `err`, from [`github_signed_in`], says the code expired, as GitHub's do after
/// fifteen minutes. Another can be started.
pub fn github_code_expired(err: &anyhow::Error) -> bool {
    (err.downcast_ref::<but_error::Context>())
        .is_some_and(|said| said.code == but_error::Code::GitHubDeviceCodeExpired)
}

#[derive(Debug, Clone, PartialEq)]
pub struct GitButlerUser {
    /// Their name, else their login, else their email.
    pub name: String,
    pub login: Option<String>,
    pub email: Option<String>,
    /// Where their picture is, if they have one.
    pub picture: Option<String>,
}

impl From<but_api::legacy::users::UserProfile> for GitButlerUser {
    fn from(profile: but_api::legacy::users::UserProfile) -> Self {
        let name = (profile.name.clone())
            .or_else(|| profile.login.clone())
            .or_else(|| profile.email.clone())
            .unwrap_or_else(|| "your account".into());
        Self {
            name,
            login: profile.login,
            email: profile.email,
            picture: Some(profile.picture).filter(|url| !url.is_empty()),
        }
    }
}

/// Who is signed in to GitButler, if anyone. Reads the profile on disk only: no network,
/// no keychain.
pub fn gitbutler_user() -> Option<GitButlerUser> {
    Some(
        but_api::legacy::users::get_user_profile_local()
            .ok()??
            .into(),
    )
}

/// The picture at `url`, as an image to draw. A network that never answers gives up after
/// ten seconds rather than holding a thread.
pub fn avatar(url: &str) -> Result<std::sync::Arc<gpui::Image>> {
    picture(fetch(url)?)
}

/// What `url` serves, with [`avatar`]'s ten seconds to answer.
pub fn fetch(url: &str) -> Result<Vec<u8>> {
    // One client, reusing its connections, for every picture and check.
    static CLIENT: std::sync::LazyLock<reqwest::Result<reqwest::Client>> =
        std::sync::LazyLock::new(|| but_http::client_builder()?.build());
    let client = CLIENT
        .as_ref()
        .map_err(|err| anyhow::anyhow!("Couldn't set up fetching images: {err}"))?;
    runtime().handle().block_on(async {
        let request = client.get(url);
        let response = request.timeout(std::time::Duration::from_secs(10)).send();
        anyhow::Ok(response.await?.error_for_status()?.bytes().await?.to_vec())
    })
}

/// `bytes` as an image to draw, when they're a picture in a format GitButler draws.
pub fn picture(bytes: Vec<u8>) -> Result<std::sync::Arc<gpui::Image>> {
    use gpui::ImageFormat as F;
    let format = match bytes.as_slice() {
        [0x89, b'P', b'N', b'G', ..] => F::Png,
        [0xFF, 0xD8, ..] => F::Jpeg,
        [b'G', b'I', b'F', ..] => F::Gif,
        b if b.starts_with(b"RIFF") && b.get(8..12) == Some(b"WEBP".as_slice()) => F::Webp,
        _ => anyhow::bail!("Not a picture GitButler can draw"),
    };
    Ok(std::sync::Arc::new(gpui::Image::from_bytes(format, bytes)))
}

/// The page to sign in to GitButler on. It shows a token to paste back here.
pub fn gitbutler_login_url() -> Result<String> {
    Ok(but_api::legacy::users::get_login_token()?.url)
}

pub fn gitbutler_log_in(token: &str) -> Result<GitButlerUser> {
    let user = but_api::legacy::users::login_and_persist(token.trim().to_owned())?;
    super::metrics::signed_in(&user);
    Ok(user.into())
}

pub fn gitbutler_log_out() -> Result<()> {
    but_api::legacy::users::delete_user()?;
    super::metrics::signed_out();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use but_error::{AnyhowContextExt as _, Code};

    #[test]
    fn a_token_a_forge_turns_down_is_a_refusal_naming_it() {
        let turned_down = |status| {
            anyhow::Error::from(but_gitlab::HttpStatusError { status })
                .context("Failed to get authenticated user")
        };
        let err = rejected(
            Forge::GitLab,
            turned_down(reqwest::StatusCode::UNAUTHORIZED),
        );
        assert_eq!(
            err.custom_context().map(|said| said.code),
            Some(Code::PreconditionFailed),
            "pasting the right token fixes it: {err:#}"
        );
        assert!(
            crate::backend::failure_detail(&err).starts_with("GitLab didn't accept that token"),
            "it says which forge turned it down: {err:#}"
        );
        let down = rejected(Forge::GitLab, turned_down(reqwest::StatusCode::BAD_GATEWAY));
        assert_eq!(
            down.custom_context().map(|said| said.code),
            None,
            "a forge that's down isn't the token's fault"
        );
    }
}

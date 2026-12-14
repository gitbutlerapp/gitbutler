use anyhow::{Context as _, Result};
use but_secret::Sensitive;
use serde::Serialize;

mod client;
pub mod pr;
mod token;
pub use client::{
    AzureCheck, AzureCheckState, AzureClient, AzurePullRequest, AzureRepoRef, AzureRepository,
    AzureUser, CreatePullRequestParams, FOOTER_BOUNDARY_BOTTOM, FOOTER_BOUNDARY_TOP,
    HttpStatusError, MAX_DESCRIPTION_CHARS, MergeStrategy, PullRequestStatus,
    UpdatePullRequestParams,
};
pub use token::AzureAccountIdentifier;

#[derive(Debug, Clone)]
pub struct AuthStatusResponse {
    pub username: String,
    pub name: Option<String>,
    pub organization: String,
}

/// Turn what a user may paste as their organization - a bare name, or a URL
/// such as `https://dev.azure.com/org/project` - into the organization name.
///
/// Organization names are case-insensitive, so they are lowercased to keep one
/// account per organization.
pub fn normalize_organization(input: &str) -> Option<String> {
    let input = input.trim().trim_end_matches('/');
    let path = match input.split_once("://") {
        Some((_, rest)) => {
            let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
            let host = host.rsplit_once('@').map_or(host, |(_, host)| host);
            // Legacy `{organization}.visualstudio.com` URLs carry it in the host.
            if let Some(org) = host.to_ascii_lowercase().strip_suffix(".visualstudio.com") {
                return (!org.is_empty()).then(|| org.to_owned());
            }
            path
        }
        None => input.strip_prefix("dev.azure.com/").unwrap_or(input),
    };
    let org = path.split('/').next().unwrap_or_default().trim();
    (!org.is_empty()).then(|| org.to_ascii_lowercase())
}

/// Verify a personal access token against `organization`, then store it.
pub async fn store_pat(
    organization: &str,
    access_token: &Sensitive<String>,
    storage: &but_forge_storage::Controller,
) -> Result<AuthStatusResponse> {
    let organization = normalize_organization(organization)
        .context("Enter the Azure DevOps organization the token belongs to")?;
    let client = AzureClient::new(access_token).context("Failed to create Azure DevOps client")?;
    let user = client
        .get_authenticated(&organization)
        .await
        .with_context(|| {
            format!("Failed to sign in to the Azure DevOps organization '{organization}'")
        })?;
    let account_id = AzureAccountIdentifier::pat(&organization, &user.unique_name);
    token::persist_azure_access_token(&account_id, access_token, storage)
        .context("Failed to persist access token")?;
    cache_user_profile(&account_id, &user, storage);
    Ok(AuthStatusResponse {
        username: user.unique_name,
        name: user.display_name,
        organization,
    })
}

/// Cache the user profile so it's available offline.
fn cache_user_profile(
    account: &AzureAccountIdentifier,
    user: &client::AuthenticatedUser,
    storage: &but_forge_storage::Controller,
) {
    let profile = but_forge_storage::settings::CachedProfile {
        // Azure DevOps avatars require authentication, so there is no URL to share.
        avatar_url: None,
        name: user.display_name.clone(),
        email: user
            .unique_name
            .contains('@')
            .then(|| user.unique_name.clone()),
    };
    let key = account.cache_key();
    let existing = storage.cached_profile(&key).ok().flatten();
    if existing.as_ref() == Some(&profile) {
        return;
    }
    if let Err(err) = storage.set_cached_profile(&key, Some(profile)) {
        tracing::warn!(
            ?account,
            "Failed to update cached Azure DevOps profile: {err}"
        );
    }
}

pub fn forget_azure_access_token(
    account: &AzureAccountIdentifier,
    storage: &but_forge_storage::Controller,
) -> Result<()> {
    token::delete_azure_access_token(account, storage).context("Failed to delete access token")
}

#[derive(Debug, Clone)]
pub struct AuthenticatedUser {
    pub access_token: Sensitive<String>,
    pub username: String,
    pub name: Option<String>,
    pub email: Option<String>,
    pub organization: String,
}

pub async fn get_azure_user(
    account: &AzureAccountIdentifier,
    storage: &but_forge_storage::Controller,
) -> Result<Option<AuthenticatedUser>> {
    let Some(access_token) = token::get_azure_access_token(account, storage)? else {
        return Ok(None);
    };
    let client = account
        .client(&access_token)
        .context("Failed to create Azure DevOps client")?;
    match client.get_authenticated(account.organization()).await {
        Ok(user) => {
            cache_user_profile(account, &user, storage);
            Ok(Some(AuthenticatedUser {
                access_token,
                email: user
                    .unique_name
                    .contains('@')
                    .then(|| user.unique_name.clone()),
                username: user.unique_name,
                name: user.display_name,
                organization: account.organization().to_owned(),
            }))
        }
        Err(client_err) => {
            let cache_key = account.cache_key();
            if let Some(reqwest_err) = client_err.downcast_ref::<reqwest::Error>()
                && is_network_error(reqwest_err)
            {
                match storage.cached_profile(&cache_key) {
                    Ok(Some(cached)) => {
                        return Ok(Some(AuthenticatedUser {
                            access_token,
                            username: account.username().to_owned(),
                            name: cached.name,
                            email: cached.email,
                            organization: account.organization().to_owned(),
                        }));
                    }
                    Ok(None) => {}
                    Err(err) => {
                        tracing::warn!("Failed to read cached Azure DevOps profile: {err}");
                    }
                }
                return Err(client_err.context(but_error::Context::new_static(
                    but_error::Code::NetworkError,
                    "Unable to connect to Azure DevOps.",
                )));
            }
            if let Some(http_err) = client_err.downcast_ref::<HttpStatusError>()
                && matches!(
                    http_err.status,
                    reqwest::StatusCode::UNAUTHORIZED | reqwest::StatusCode::FORBIDDEN
                )
                && let Err(err) = storage.set_cached_profile(&cache_key, None)
            {
                tracing::warn!("Failed to clear cached Azure DevOps profile: {err}");
            }
            Err(client_err.context("Failed to get authenticated user"))
        }
    }
}

/// This includes DNS resolution failures, connection timeouts, connection
/// refused, and connections dropped while the response body was being read.
/// reqwest wraps both body I/O failures and malformed payloads as the same
/// decode kind, so the source chain decides: a serde cause means the payload
/// was malformed, anything else means the transport failed mid-response.
pub(crate) fn is_network_error(err: &reqwest::Error) -> bool {
    if err.is_timeout() || err.is_connect() || err.is_request() {
        return true;
    }
    if !err.is_decode() {
        return false;
    }
    let mut source = std::error::Error::source(err);
    while let Some(cause) = source {
        if cause.downcast_ref::<serde_json::Error>().is_some() {
            return false;
        }
        source = cause.source();
    }
    true
}

/// Stable 64-bit hash (FNV-1a) for synthesizing numeric ids from the GUIDs and
/// names Azure DevOps uses as identifiers.
pub fn stable_id_hash(input: &str) -> i64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for byte in input.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x00000100000001B3);
    }
    hash as i64
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub enum CredentialCheckResult {
    Valid,
    Invalid,
    NoCredentials,
}

pub async fn check_credentials(
    account: &AzureAccountIdentifier,
    storage: &but_forge_storage::Controller,
) -> Result<CredentialCheckResult> {
    let Some(access_token) = token::get_azure_access_token(account, storage)? else {
        return Ok(CredentialCheckResult::NoCredentials);
    };
    let client = account
        .client(&access_token)
        .context("Failed to create Azure DevOps client")?;
    match client.get_authenticated(account.organization()).await {
        Ok(_) => Ok(CredentialCheckResult::Valid),
        Err(_) => Ok(CredentialCheckResult::Invalid),
    }
}

pub fn list_known_azure_accounts(
    storage: &but_forge_storage::Controller,
) -> Result<Vec<AzureAccountIdentifier>> {
    token::list_known_azure_accounts(storage).context("Failed to list known Azure DevOps accounts")
}

pub fn clear_all_azure_tokens(storage: &but_forge_storage::Controller) -> Result<()> {
    token::clear_all_azure_accounts(storage).context("Failed to clear all Azure DevOps tokens")
}

/// JSON serialization types for Azure DevOps API responses.
pub mod json {
    use serde::Serialize;

    use crate::{AuthStatusResponse, AuthenticatedUser};

    /// Serializable version of [`AuthStatusResponse`]. The token is stored by the
    /// backend as part of the call, so the caller is only told who authenticated.
    #[derive(Debug, Serialize)]
    #[cfg_attr(feature = "export-schema", derive(schemars::JsonSchema))]
    #[serde(rename_all = "camelCase")]
    pub struct AzureAuthStatusResponse {
        pub username: String,
        pub name: Option<String>,
        pub organization: String,
    }

    impl From<AuthStatusResponse> for AzureAuthStatusResponse {
        fn from(
            AuthStatusResponse {
                username,
                name,
                organization,
            }: AuthStatusResponse,
        ) -> Self {
            AzureAuthStatusResponse {
                username,
                name,
                organization,
            }
        }
    }

    #[cfg(feature = "export-schema")]
    but_schemars::register_sdk_type!(AzureAuthStatusResponse);

    /// Serializable version of [`AuthenticatedUser`] with exposed access token.
    #[derive(Debug, Serialize)]
    #[cfg_attr(feature = "export-schema", derive(schemars::JsonSchema))]
    #[serde(rename_all = "camelCase")]
    pub struct AzureAuthenticatedUserSensitive {
        /// The Azure DevOps personal access token as a plain string (sensitive data).
        pub access_token: String,
        /// The sign-in name of the token's owner.
        pub username: String,
        /// Always `None`: Azure DevOps avatars can't be loaded without credentials.
        pub avatar_url: Option<String>,
        /// The user's display name, if available.
        pub name: Option<String>,
        /// The user's email, if the sign-in name is one.
        pub email: Option<String>,
        /// The organization the token is used with.
        pub organization: String,
    }

    impl From<AuthenticatedUser> for AzureAuthenticatedUserSensitive {
        fn from(
            AuthenticatedUser {
                access_token,
                username,
                name,
                email,
                organization,
            }: AuthenticatedUser,
        ) -> Self {
            AzureAuthenticatedUserSensitive {
                access_token: access_token.0,
                username,
                avatar_url: None,
                name,
                email,
                organization,
            }
        }
    }

    #[cfg(feature = "export-schema")]
    but_schemars::register_sdk_type!(AzureAuthenticatedUserSensitive);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn organizations_are_extracted_from_what_users_paste() {
        for (input, expected) in [
            ("contoso", Some("contoso")),
            (" contoso/ ", Some("contoso")),
            ("dev.azure.com/contoso", Some("contoso")),
            ("https://dev.azure.com/contoso", Some("contoso")),
            (
                "https://dev.azure.com/contoso/Project/_git/repo",
                Some("contoso"),
            ),
            (
                "https://user@dev.azure.com/contoso/Project",
                Some("contoso"),
            ),
            ("https://contoso.visualstudio.com/Project", Some("contoso")),
            ("Contoso", Some("contoso")),
            ("https://dev.azure.com/Contoso", Some("contoso")),
            ("", None),
            ("https://dev.azure.com/", None),
        ] {
            assert_eq!(
                normalize_organization(input).as_deref(),
                expected,
                "{input:?}"
            );
        }
    }
}

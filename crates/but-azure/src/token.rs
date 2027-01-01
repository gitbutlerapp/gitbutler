use std::sync::Mutex;

use anyhow::Result;
use but_secret::{Sensitive, secret};
use serde::{Deserialize, Serialize};

use crate::credential::{self, AzureCredential};

/// Store a personal access token, and the account it belongs to.
pub fn persist_azure_access_token(
    account_id: &AzureAccountIdentifier,
    access_token: &Sensitive<String>,
    storage: &but_forge_storage::Controller,
) -> Result<()> {
    let account = account_id.to_storage();
    storage.add_azure_account(&account)?;
    let Some(secret_key) = account.access_token_key() else {
        return Ok(());
    };
    static FAIR_QUEUE: Mutex<()> = Mutex::new(());
    let _one_at_a_time_to_prevent_races = FAIR_QUEUE.lock().unwrap();
    secret::persist(secret_key, access_token, secret::Namespace::BuildKind)
}

/// Store an account whose credentials are kept by Git Credential Manager or the Azure CLI.
pub(crate) fn persist_external_azure_account(
    account_id: &AzureAccountIdentifier,
    storage: &but_forge_storage::Controller,
) -> Result<()> {
    storage.add_azure_account(&account_id.to_storage())
}

pub fn delete_azure_access_token(
    account_id: &AzureAccountIdentifier,
    storage: &but_forge_storage::Controller,
) -> Result<()> {
    credential::forget_cached_token(&account_id.cache_key());
    // The token itself may be unreadable here (stored by another build kind, or a keychain
    // that refuses the read); the account entry has to go regardless.
    let Some(account) = find_stored_azure_account(account_id, storage)? else {
        return Ok(());
    };
    storage.remove_azure_account(&account)?;
    // Credentials kept by Git Credential Manager or the Azure CLI are left alone: Git and other
    // tools use them too.
    let Some(secret_key) = account.access_token_key() else {
        return Ok(());
    };

    static FAIR_QUEUE: Mutex<()> = Mutex::new(());
    let _one_at_a_time_to_prevent_races = FAIR_QUEUE.lock().unwrap();
    secret::delete(secret_key, secret::Namespace::BuildKind)
}

/// The credential to use for `account_id`, or `None` if it isn't known or has none.
///
/// For Git Credential Manager and Azure CLI accounts this may start a process; the token is
/// then cached until shortly before it expires.
pub fn get_azure_credential(
    account_id: &AzureAccountIdentifier,
    storage: &but_forge_storage::Controller,
) -> Result<Option<AzureCredential>> {
    let Some(account) = find_stored_azure_account(account_id, storage)? else {
        return Ok(None);
    };
    match account_id {
        AzureAccountIdentifier::Pat { .. } => {
            let Some(secret_key) = account.access_token_key() else {
                return Ok(None);
            };
            static FAIR_QUEUE: Mutex<()> = Mutex::new(());
            let _one_at_a_time_to_prevent_races = FAIR_QUEUE.lock().unwrap();
            Ok(secret::retrieve(secret_key, secret::Namespace::BuildKind)?
                .map(AzureCredential::pat))
        }
        AzureAccountIdentifier::GitCredentialManager { organization, .. } => {
            credential::cached_token(&account_id.cache_key(), || {
                Ok(credential::git_credential_fill(organization, false)?
                    .map(|(_, credential)| (credential, None)))
            })
        }
        AzureAccountIdentifier::AzureCli { .. } => {
            credential::cached_token(&account_id.cache_key(), || {
                credential::azure_cli_token().map(Some)
            })
        }
    }
}

pub fn list_known_azure_accounts(
    storage: &but_forge_storage::Controller,
) -> Result<Vec<AzureAccountIdentifier>> {
    Ok(storage
        .azure_accounts()?
        .iter()
        .map(|account| account.into())
        .collect::<Vec<_>>())
}

pub fn clear_all_azure_accounts(storage: &but_forge_storage::Controller) -> Result<()> {
    for account in storage.azure_accounts()? {
        credential::forget_cached_token(&AzureAccountIdentifier::from(&account).cache_key());
    }
    let keys_to_delete = storage.clear_all_azure_accounts()?;
    static FAIR_QUEUE: Mutex<()> = Mutex::new(());
    let _one_at_a_time_to_prevent_races = FAIR_QUEUE.lock().unwrap();
    for key in keys_to_delete {
        secret::delete(&key, secret::Namespace::BuildKind)?;
    }
    Ok(())
}

/// An Azure DevOps account. Identities are per organization, so accounts are too.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "export-schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase", tag = "type", content = "info")]
pub enum AzureAccountIdentifier {
    /// A personal access token for one Azure DevOps organization.
    Pat {
        /// The organization the token was verified against (`dev.azure.com/{organization}`).
        organization: String,
        /// The sign-in name of the token's owner, usually an email address.
        username: String,
    },
    /// Signed in through Git Credential Manager, which keeps the credentials.
    GitCredentialManager {
        /// The organization signed in to (`dev.azure.com/{organization}`).
        organization: String,
        /// The sign-in name of the user, usually an email address.
        username: String,
    },
    /// Signed in through the Azure CLI (`az login`), which keeps the credentials.
    AzureCli {
        /// The organization signed in to (`dev.azure.com/{organization}`).
        organization: String,
        /// The sign-in name of the user, usually an email address.
        username: String,
    },
}
#[cfg(feature = "export-schema")]
but_schemars::register_sdk_type!(AzureAccountIdentifier);

impl AzureAccountIdentifier {
    // Organizations are case-insensitive; one casing keeps accounts and their tokens unique.
    pub fn pat(organization: &str, username: &str) -> Self {
        AzureAccountIdentifier::Pat {
            organization: organization.to_ascii_lowercase(),
            username: username.to_owned(),
        }
    }

    pub fn git_credential_manager(organization: &str, username: &str) -> Self {
        AzureAccountIdentifier::GitCredentialManager {
            organization: organization.to_ascii_lowercase(),
            username: username.to_owned(),
        }
    }

    pub fn azure_cli(organization: &str, username: &str) -> Self {
        AzureAccountIdentifier::AzureCli {
            organization: organization.to_ascii_lowercase(),
            username: username.to_owned(),
        }
    }

    pub fn organization(&self) -> &str {
        match self {
            AzureAccountIdentifier::Pat { organization, .. }
            | AzureAccountIdentifier::GitCredentialManager { organization, .. }
            | AzureAccountIdentifier::AzureCli { organization, .. } => organization,
        }
    }

    pub fn username(&self) -> &str {
        match self {
            AzureAccountIdentifier::Pat { username, .. }
            | AzureAccountIdentifier::GitCredentialManager { username, .. }
            | AzureAccountIdentifier::AzureCli { username, .. } => username,
        }
    }

    /// The key used to store and look up the token and cached profile for this account.
    pub fn cache_key(&self) -> String {
        let kind = match self {
            AzureAccountIdentifier::Pat { .. } => "pat",
            AzureAccountIdentifier::GitCredentialManager { .. } => "gcm",
            AzureAccountIdentifier::AzureCli { .. } => "cli",
        };
        format!(
            "azure_{kind}_{}_{}",
            self.organization().to_ascii_lowercase(),
            self.username()
        )
    }

    /// Azure DevOps Services lives at a fixed host, so this is always `None`;
    /// kept for symmetry with the other forge integrations.
    pub fn custom_host(&self) -> Option<String> {
        None
    }

    fn to_storage(&self) -> but_forge_storage::settings::AzureAccount {
        use but_forge_storage::settings::AzureAccount;
        let organization = self.organization().to_owned();
        let username = self.username().to_owned();
        match self {
            AzureAccountIdentifier::Pat { .. } => AzureAccount::Pat {
                organization,
                username,
                access_token_key: self.cache_key(),
            },
            AzureAccountIdentifier::GitCredentialManager { .. } => {
                AzureAccount::GitCredentialManager {
                    organization,
                    username,
                    profile_key: self.cache_key(),
                }
            }
            AzureAccountIdentifier::AzureCli { .. } => AzureAccount::AzureCli {
                organization,
                username,
                profile_key: self.cache_key(),
            },
        }
    }
}

impl std::fmt::Display for AzureAccountIdentifier {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let kind = match self {
            AzureAccountIdentifier::Pat { .. } => "PAT",
            AzureAccountIdentifier::GitCredentialManager { .. } => "Git Credential Manager",
            AzureAccountIdentifier::AzureCli { .. } => "Azure CLI",
        };
        write!(f, "{kind}: {} ({})", self.username(), self.organization())
    }
}

impl From<&but_forge_storage::settings::AzureAccount> for AzureAccountIdentifier {
    fn from(account: &but_forge_storage::settings::AzureAccount) -> Self {
        use but_forge_storage::settings::AzureAccount;
        let (organization, username) = (account.organization(), account.username());
        match account {
            AzureAccount::Pat { .. } => AzureAccountIdentifier::pat(organization, username),
            AzureAccount::GitCredentialManager { .. } => {
                AzureAccountIdentifier::git_credential_manager(organization, username)
            }
            AzureAccount::AzureCli { .. } => {
                AzureAccountIdentifier::azure_cli(organization, username)
            }
        }
    }
}

fn find_stored_azure_account(
    account_id: &AzureAccountIdentifier,
    storage: &but_forge_storage::Controller,
) -> Result<Option<but_forge_storage::settings::AzureAccount>> {
    Ok(storage
        .azure_accounts()?
        .into_iter()
        .find(|account| AzureAccountIdentifier::from(account) == *account_id))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accounts_of_each_kind_survive_storage() {
        for id in [
            AzureAccountIdentifier::pat("Contoso", "a@contoso.com"),
            AzureAccountIdentifier::git_credential_manager("Contoso", "a@contoso.com"),
            AzureAccountIdentifier::azure_cli("Contoso", "a@contoso.com"),
        ] {
            let stored = id.to_storage();
            assert_eq!(AzureAccountIdentifier::from(&stored), id);
            assert_eq!(
                stored.access_token_key().is_some(),
                matches!(id, AzureAccountIdentifier::Pat { .. }),
                "only personal access tokens are kept by GitButler"
            );
        }
        assert_ne!(
            AzureAccountIdentifier::pat("contoso", "a").cache_key(),
            AzureAccountIdentifier::azure_cli("contoso", "a").cache_key(),
        );
    }
}

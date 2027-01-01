use std::sync::Mutex;

use anyhow::Result;
use but_secret::{Sensitive, secret};
use serde::{Deserialize, Serialize};

use crate::client::AzureClient;

pub fn persist_azure_access_token(
    account_id: &AzureAccountIdentifier,
    access_token: &Sensitive<String>,
    storage: &but_forge_storage::Controller,
) -> Result<()> {
    let account = AzureAccount::new(account_id, access_token.clone());
    persist_azure_account(&account, storage)
}

pub fn delete_azure_access_token(
    account_id: &AzureAccountIdentifier,
    storage: &but_forge_storage::Controller,
) -> Result<()> {
    // The token itself may be unreadable here (stored by another build kind, or a keychain
    // that refuses the read); the account entry has to go regardless.
    let Some(account) = find_stored_azure_account(account_id, storage)? else {
        return Ok(());
    };
    storage.remove_azure_account(&account)?;

    static FAIR_QUEUE: Mutex<()> = Mutex::new(());
    let _one_at_a_time_to_prevent_races = FAIR_QUEUE.lock().unwrap();
    secret::delete(account.access_token_key(), secret::Namespace::BuildKind)
}

pub fn get_azure_access_token(
    account_id: &AzureAccountIdentifier,
    storage: &but_forge_storage::Controller,
) -> Result<Option<Sensitive<String>>> {
    let Some(account) = find_stored_azure_account(account_id, storage)? else {
        return Ok(None);
    };
    static FAIR_QUEUE: Mutex<()> = Mutex::new(());
    let _one_at_a_time_to_prevent_races = FAIR_QUEUE.lock().unwrap();
    secret::retrieve(account.access_token_key(), secret::Namespace::BuildKind)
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
    let keys_to_delete = storage.clear_all_azure_accounts()?;
    static FAIR_QUEUE: Mutex<()> = Mutex::new(());
    let _one_at_a_time_to_prevent_races = FAIR_QUEUE.lock().unwrap();
    for key in keys_to_delete {
        secret::delete(&key, secret::Namespace::BuildKind)?;
    }
    Ok(())
}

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
}
#[cfg(feature = "export-schema")]
but_schemars::register_sdk_type!(AzureAccountIdentifier);

impl AzureAccountIdentifier {
    pub fn pat(organization: &str, username: &str) -> Self {
        AzureAccountIdentifier::Pat {
            // Organizations are case-insensitive; one casing keeps accounts and their tokens unique.
            organization: organization.to_ascii_lowercase(),
            username: username.to_owned(),
        }
    }

    pub fn organization(&self) -> &str {
        match self {
            AzureAccountIdentifier::Pat { organization, .. } => organization,
        }
    }

    pub fn username(&self) -> &str {
        match self {
            AzureAccountIdentifier::Pat { username, .. } => username,
        }
    }

    /// The key used to store and look up the token and cached profile for this account.
    pub fn cache_key(&self) -> String {
        match self {
            AzureAccountIdentifier::Pat {
                organization,
                username,
            } => format!("azure_pat_{}_{username}", organization.to_ascii_lowercase()),
        }
    }

    pub fn client(&self, access_token: &Sensitive<String>) -> Result<AzureClient> {
        AzureClient::new(access_token)
    }

    /// Azure DevOps Services lives at a fixed host, so this is always `None`;
    /// kept for symmetry with the other forge integrations.
    pub fn custom_host(&self) -> Option<String> {
        None
    }
}

impl std::fmt::Display for AzureAccountIdentifier {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AzureAccountIdentifier::Pat {
                organization,
                username,
            } => write!(f, "PAT: {username} ({organization})"),
        }
    }
}

pub struct AzureAccount {
    id: AzureAccountIdentifier,
    access_token: Sensitive<String>,
}

impl From<&AzureAccount> for but_forge_storage::settings::AzureAccount {
    fn from(account: &AzureAccount) -> Self {
        match &account.id {
            AzureAccountIdentifier::Pat {
                organization,
                username,
            } => but_forge_storage::settings::AzureAccount::Pat {
                organization: organization.to_owned(),
                username: username.to_owned(),
                access_token_key: account.id.cache_key(),
            },
        }
    }
}

impl From<&but_forge_storage::settings::AzureAccount> for AzureAccountIdentifier {
    fn from(account: &but_forge_storage::settings::AzureAccount) -> Self {
        match account {
            but_forge_storage::settings::AzureAccount::Pat {
                organization,
                username,
                ..
            } => AzureAccountIdentifier::pat(organization, username),
        }
    }
}

impl AzureAccount {
    pub fn new(account_id: &AzureAccountIdentifier, access_token: Sensitive<String>) -> Self {
        AzureAccount {
            id: account_id.clone(),
            access_token,
        }
    }
}

fn persist_azure_account(
    account: &AzureAccount,
    storage: &but_forge_storage::Controller,
) -> Result<()> {
    let secret_key = account.id.cache_key();
    storage.add_azure_account(&account.into())?;

    static FAIR_QUEUE: Mutex<()> = Mutex::new(());
    let _one_at_a_time_to_prevent_races = FAIR_QUEUE.lock().unwrap();
    secret::persist(
        &secret_key,
        &account.access_token,
        secret::Namespace::BuildKind,
    )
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

use std::collections::HashMap;

use serde::{Deserialize, Deserializer, Serialize, de::DeserializeOwned};

/// Cached user profile data fetched from the forge API.
///
/// Stored separately from account credentials so the cache can evolve
/// independently and be easily swapped for a different storage backend.
#[derive(Clone, Debug, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CachedProfile {
    pub avatar_url: Option<String>,
    pub name: Option<String>,
    pub email: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ForgeSettings {
    pub github: GitHubSettings,
    #[serde(default)]
    pub gitlab: GitLabSettings,
    #[serde(default)]
    pub bitbucket: BitbucketSettings,
    #[serde(default)]
    pub azure: AzureSettings,
    #[serde(default)]
    pub gitbutler_code: GitbutlerCodeSettings,
    /// Cached user profiles, keyed by account `access_token_key`.
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub cached_profiles: HashMap<String, CachedProfile>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct GitHubSettings {
    #[serde(default, deserialize_with = "deserialize_lenient_vec")]
    pub known_accounts: Vec<GitHubAccount>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type")]
pub enum GitHubAccount {
    OAuth {
        username: String,
        // Key to retrieve the access token from secure storage.
        access_token_key: String,
    },
    Pat {
        username: String,
        // Key to retrieve the access token from secure storage.
        access_token_key: String,
    },
    Enterprise {
        // Hostname of the GitHub Enterprise instance.
        host: String,
        username: String,
        // Key to retrieve the access token from secure storage.
        access_token_key: String,
    },
}

impl GitHubAccount {
    pub fn access_token_key(&self) -> &str {
        match self {
            GitHubAccount::OAuth {
                access_token_key, ..
            } => access_token_key,
            GitHubAccount::Pat {
                access_token_key, ..
            } => access_token_key,
            GitHubAccount::Enterprise {
                access_token_key, ..
            } => access_token_key,
        }
    }

    pub fn username(&self) -> &str {
        match self {
            GitHubAccount::OAuth { username, .. } => username,
            GitHubAccount::Pat { username, .. } => username,
            GitHubAccount::Enterprise { username, .. } => username,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct GitLabSettings {
    #[serde(default, deserialize_with = "deserialize_lenient_vec")]
    pub known_accounts: Vec<GitLabAccount>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type")]
pub enum GitLabAccount {
    Pat {
        username: String,
        // Key to retrieve the access token from secure storage.
        access_token_key: String,
    },
    SelfHosted {
        // Hostname of the self-hosted GitLab instance.
        host: String,
        username: String,
        // Key to retrieve the access token from secure storage.
        access_token_key: String,
    },
}

impl GitLabAccount {
    pub fn access_token_key(&self) -> &str {
        match self {
            GitLabAccount::Pat {
                access_token_key, ..
            } => access_token_key,
            GitLabAccount::SelfHosted {
                access_token_key, ..
            } => access_token_key,
        }
    }

    pub fn username(&self) -> &str {
        match self {
            GitLabAccount::Pat { username, .. } => username,
            GitLabAccount::SelfHosted { username, .. } => username,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct BitbucketSettings {
    #[serde(default, deserialize_with = "deserialize_lenient_vec")]
    pub known_accounts: Vec<BitbucketAccount>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type")]
pub enum BitbucketAccount {
    /// An Atlassian API token (with scopes), authenticated over HTTP Basic.
    ApiToken {
        // Atlassian account email - the account identity and HTTP Basic username.
        email: String,
        // Key to retrieve the access token from secure storage.
        access_token_key: String,
    },
}

impl BitbucketAccount {
    pub fn access_token_key(&self) -> &str {
        match self {
            BitbucketAccount::ApiToken {
                access_token_key, ..
            } => access_token_key,
        }
    }

    pub fn email(&self) -> &str {
        match self {
            BitbucketAccount::ApiToken { email, .. } => email,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct AzureSettings {
    #[serde(default, deserialize_with = "deserialize_lenient_vec")]
    pub known_accounts: Vec<AzureAccount>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type")]
pub enum AzureAccount {
    /// An Azure DevOps personal access token. Identities are per organization,
    /// so the account is too.
    Pat {
        // The organization the token was verified against.
        organization: String,
        // The sign-in name of the token's owner.
        username: String,
        // Key to retrieve the access token from secure storage.
        access_token_key: String,
    },
    /// Signed in through Git Credential Manager, which keeps the credentials;
    /// GitButler asks it for a token whenever one is needed.
    GitCredentialManager {
        organization: String,
        username: String,
        // Key of the cached profile.
        profile_key: String,
    },
    /// Signed in through the Azure CLI (`az login`), which keeps the credentials;
    /// GitButler asks it for a token whenever one is needed.
    AzureCli {
        organization: String,
        username: String,
        // Key of the cached profile.
        profile_key: String,
    },
}

impl AzureAccount {
    /// The key of the secret GitButler stores for this account, if it stores one.
    pub fn access_token_key(&self) -> Option<&str> {
        match self {
            AzureAccount::Pat {
                access_token_key, ..
            } => Some(access_token_key),
            AzureAccount::GitCredentialManager { .. } | AzureAccount::AzureCli { .. } => None,
        }
    }

    /// The key of this account's cached profile.
    pub fn profile_key(&self) -> &str {
        match self {
            AzureAccount::Pat {
                access_token_key: key,
                ..
            }
            | AzureAccount::GitCredentialManager {
                profile_key: key, ..
            }
            | AzureAccount::AzureCli {
                profile_key: key, ..
            } => key,
        }
    }

    pub fn username(&self) -> &str {
        match self {
            AzureAccount::Pat { username, .. }
            | AzureAccount::GitCredentialManager { username, .. }
            | AzureAccount::AzureCli { username, .. } => username,
        }
    }

    pub fn organization(&self) -> &str {
        match self {
            AzureAccount::Pat { organization, .. }
            | AzureAccount::GitCredentialManager { organization, .. }
            | AzureAccount::AzureCli { organization, .. } => organization,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct GitbutlerCodeSettings {
    #[serde(default, deserialize_with = "deserialize_lenient_vec")]
    pub known_accounts: Vec<GitbutlerCodeAccount>,
}

/// An account on GitButler Code (`code.gitbutler.com`), signed in through its device login.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type")]
pub enum GitbutlerCodeAccount {
    DeviceLogin {
        username: String,
        // Key to retrieve the access token from secure storage.
        access_token_key: String,
    },
}

impl GitbutlerCodeAccount {
    pub fn access_token_key(&self) -> &str {
        match self {
            GitbutlerCodeAccount::DeviceLogin {
                access_token_key, ..
            } => access_token_key,
        }
    }

    pub fn username(&self) -> &str {
        match self {
            GitbutlerCodeAccount::DeviceLogin { username, .. } => username,
        }
    }
}

/// Deserialize a list of values, silently discarding entries that cannot be
/// deserialized (e.g. legacy bare-string usernames from an older storage format).
fn deserialize_lenient_vec<'de, D, T>(deserializer: D) -> Result<Vec<T>, D::Error>
where
    D: Deserializer<'de>,
    T: DeserializeOwned,
{
    let raw = serde_json::Value::deserialize(deserializer)?;
    let items = match raw {
        serde_json::Value::Null => return Ok(Vec::new()),
        serde_json::Value::Array(items) => items,
        other => {
            tracing::warn!("expected account list to be an array, discarding: {other}");
            return Ok(Vec::new());
        }
    };
    Ok(items
        .into_iter()
        .filter_map(|v| match serde_json::from_value::<T>(v.clone()) {
            Ok(account) => Some(account),
            Err(_) if v.is_string() => None, // known legacy bare-string format
            Err(err) => {
                tracing::warn!("discarding unrecognised account entry: {err}");
                None
            }
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bare_string_accounts_are_discarded() {
        let json = r#"{
            "github": { "knownAccounts": ["someuser"] },
            "gitlab": { "knownAccounts": ["johnsonjs2", "anotheruser"] }
        }"#;
        let settings: ForgeSettings = serde_json::from_str(json).unwrap();
        assert!(settings.github.known_accounts.is_empty());
        assert!(settings.gitlab.known_accounts.is_empty());
    }

    #[test]
    fn mixed_legacy_and_valid_accounts() {
        let json = r#"{
            "github": { "knownAccounts": [] },
            "gitlab": {
                "knownAccounts": [
                    "legacyuser",
                    { "type": "Pat", "username": "validuser", "access_token_key": "gitlab_pat_validuser" },
                    "anotherlegacy"
                ]
            }
        }"#;
        let settings: ForgeSettings = serde_json::from_str(json).unwrap();
        assert_eq!(settings.gitlab.known_accounts.len(), 1);
        assert_eq!(settings.gitlab.known_accounts[0].username(), "validuser");
    }

    #[test]
    fn roundtrip_serialization_preserves_accounts() {
        let settings = ForgeSettings {
            github: GitHubSettings {
                known_accounts: vec![GitHubAccount::Pat {
                    username: "testuser".into(),
                    access_token_key: "github_pat_testuser".into(),
                }],
            },
            gitlab: GitLabSettings {
                known_accounts: vec![GitLabAccount::Pat {
                    username: "gltest".into(),
                    access_token_key: "gitlab_pat_gltest".into(),
                }],
            },
            bitbucket: BitbucketSettings {
                known_accounts: vec![BitbucketAccount::ApiToken {
                    email: "bb@test.com".into(),
                    access_token_key: "bitbucket_apitoken_bb@test.com".into(),
                }],
            },
            azure: AzureSettings {
                known_accounts: vec![AzureAccount::Pat {
                    organization: "contoso".into(),
                    username: "az@test.com".into(),
                    access_token_key: "azure_pat_contoso_az@test.com".into(),
                }],
            },
            gitbutler_code: GitbutlerCodeSettings {
                known_accounts: vec![GitbutlerCodeAccount::DeviceLogin {
                    username: "codeuser".into(),
                    access_token_key: "gitbutler_code_codeuser".into(),
                }],
            },
            cached_profiles: HashMap::new(),
        };
        let json = serde_json::to_string(&settings).unwrap();
        let roundtripped: ForgeSettings = serde_json::from_str(&json).unwrap();
        assert_eq!(roundtripped.github.known_accounts.len(), 1);
        assert_eq!(roundtripped.gitlab.known_accounts.len(), 1);
        assert_eq!(roundtripped.bitbucket.known_accounts.len(), 1);
        assert_eq!(roundtripped.azure.known_accounts.len(), 1);
        assert_eq!(roundtripped.gitbutler_code.known_accounts.len(), 1);
    }

    #[test]
    fn null_known_accounts_treated_as_empty() {
        let json = r#"{
            "github": { "knownAccounts": null },
            "gitlab": { "knownAccounts": null }
        }"#;
        let settings: ForgeSettings = serde_json::from_str(json).unwrap();
        assert!(settings.github.known_accounts.is_empty());
        assert!(settings.gitlab.known_accounts.is_empty());
    }
}

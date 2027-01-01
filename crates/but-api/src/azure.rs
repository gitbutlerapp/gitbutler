use anyhow::Result;
use but_api_macros::but_api;
use but_azure::{AuthStatusResponse, AuthenticatedUser, json};
use but_secret::Sensitive;
use tracing::instrument;

/// Stores an Azure DevOps personal access token for an organization.
///
/// Azure DevOps authenticates over HTTP Basic with an empty username and the PAT
/// as the password. Validates and stores the provided token, then returns the
/// authenticated user.
///
/// # Arguments
///
/// * `organization` - The Azure DevOps organization, as a name or URL
/// * `access_token` - The personal access token to store (wrapped in Sensitive)
///
/// # Returns
///
/// * `Ok(_)` - The token is valid and stored
/// * `Err(_)` - If the token is invalid or storage fails
#[but_api(json::AzureAuthStatusResponse)]
#[instrument(err(Debug))]
pub async fn store_azure_pat(
    organization: String,
    access_token: Sensitive<String>,
) -> Result<AuthStatusResponse> {
    let storage = but_forge_storage::Controller::from_path(but_path::app_data_dir()?);
    but_azure::store_pat(&organization, &access_token, &storage).await
}

/// Reports which external Azure DevOps sign-in methods are available on this machine.
///
/// # Returns
///
/// * `Ok(AzureAuthMethods)` - Whether Git Credential Manager and the Azure CLI can be used
#[but_api]
#[instrument(err(Debug))]
pub fn azure_auth_methods() -> Result<but_azure::AzureAuthMethods> {
    Ok(but_azure::available_auth_methods())
}

/// Signs in to an Azure DevOps organization through Git Credential Manager.
///
/// Git Credential Manager keeps the credentials and may show its own sign-in window; only the
/// account is stored.
///
/// # Arguments
///
/// * `organization` - The Azure DevOps organization, as a name or URL
///
/// # Returns
///
/// * `Ok(_)` - The signed-in user
/// * `Err(_)` - If Git Credential Manager has no credentials or they're rejected
#[but_api(json::AzureAuthStatusResponse)]
#[instrument(err(Debug))]
pub async fn sign_in_azure_with_git_credential_manager(
    organization: String,
) -> Result<AuthStatusResponse> {
    let storage = but_forge_storage::Controller::from_path(but_path::app_data_dir()?);
    but_azure::sign_in_with_git_credential_manager(&organization, &storage).await
}

/// Signs in to an Azure DevOps organization with the Azure CLI's current sign-in (`az login`).
///
/// The Azure CLI keeps the credentials; only the account is stored.
///
/// # Arguments
///
/// * `organization` - The Azure DevOps organization, as a name or URL
///
/// # Returns
///
/// * `Ok(_)` - The signed-in user
/// * `Err(_)` - If the Azure CLI isn't signed in or the user can't access the organization
#[but_api(json::AzureAuthStatusResponse)]
#[instrument(err(Debug))]
pub async fn sign_in_azure_with_cli(organization: String) -> Result<AuthStatusResponse> {
    let storage = but_forge_storage::Controller::from_path(but_path::app_data_dir()?);
    but_azure::sign_in_with_azure_cli(&organization, &storage).await
}

/// Removes stored credentials for a specific Azure DevOps account.
///
/// # Arguments
///
/// * `account` - Identifier for the Azure DevOps account
///
/// # Returns
///
/// * `Ok(())` - Always succeeds, even if no token was found
#[but_api]
#[instrument(err(Debug))]
pub fn forget_azure_account(account: but_azure::AzureAccountIdentifier) -> Result<()> {
    let storage = but_forge_storage::Controller::from_path(but_path::app_data_dir()?);
    but_azure::forget_azure_access_token(&account, &storage).ok();
    Ok(())
}

/// Removes all stored Azure DevOps credentials.
///
/// # Returns
///
/// * `Ok(())` - All tokens successfully cleared
/// * `Err(_)` - If storage cleanup fails
#[but_api]
#[instrument(err(Debug))]
pub fn clear_all_azure_tokens() -> Result<()> {
    let storage = but_forge_storage::Controller::from_path(but_path::app_data_dir()?);
    but_azure::clear_all_azure_tokens(&storage)
}

/// Retrieves the authenticated user information for an Azure DevOps account.
///
/// # Arguments
///
/// * `account` - Identifier for the Azure DevOps account to query
///
/// # Returns
///
/// * `Ok(Some(AuthenticatedUser))` - User information
/// * `Ok(None)` - No credentials stored for this account
/// * `Err(_)` - If the API request fails or credentials are invalid
#[but_api(json::AzureAuthenticatedUserSensitive)]
#[instrument(err(Debug))]
pub async fn get_azure_user(
    account: but_azure::AzureAccountIdentifier,
) -> Result<Option<AuthenticatedUser>> {
    let storage = but_forge_storage::Controller::from_path(but_path::app_data_dir()?);
    but_azure::get_azure_user(&account, &storage).await
}

/// Lists all Azure DevOps accounts with stored credentials.
///
/// # Returns
///
/// * `Ok(Vec<AzureAccountIdentifier>)` - List of all known accounts
/// * `Err(_)` - If storage access fails
#[but_api]
#[instrument(err(Debug))]
pub fn list_known_azure_accounts() -> Result<Vec<but_azure::AzureAccountIdentifier>> {
    let storage = but_forge_storage::Controller::from_path(but_path::app_data_dir()?);
    but_azure::list_known_azure_accounts(&storage)
}

/// Validates stored Azure DevOps credentials.
///
/// # Arguments
///
/// * `account` - Identifier for the Azure DevOps account to validate
///
/// # Returns
///
/// * `Ok(CredentialCheckResult)` - Result indicating if credentials are valid
/// * `Err(_)` - If the validation request fails
#[but_api]
#[instrument(err(Debug))]
pub async fn check_azure_credentials(
    account: but_azure::AzureAccountIdentifier,
) -> Result<but_azure::CredentialCheckResult> {
    let storage = but_forge_storage::Controller::from_path(but_path::app_data_dir()?);
    but_azure::check_credentials(&account, &storage).await
}

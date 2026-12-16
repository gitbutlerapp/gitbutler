use anyhow::{Context as _, Result};

use crate::{
    AzureAccountIdentifier, AzureCheck, AzurePullRequest, AzureRepoRef, AzureRepository,
    MergeStrategy, client::AzureClient,
};

fn client(
    preferred_account: Option<&AzureAccountIdentifier>,
    storage: &but_forge_storage::Controller,
) -> Result<AzureClient> {
    AzureClient::from_storage(storage, preferred_account)
}

/// Tag transport failures with `but_error::Code::NetworkError` so the desktop
/// can present them appropriately (silent for offline) and cached readers can
/// keep serving the last known data. Only applied to read paths — mutations
/// should still surface failures.
pub(crate) fn classify_forge_error(err: anyhow::Error) -> anyhow::Error {
    if err
        .downcast_ref::<reqwest::Error>()
        .is_some_and(crate::is_network_error)
    {
        return err.context(but_error::Context::new_static(
            but_error::Code::NetworkError,
            "Unable to connect to Azure DevOps.",
        ));
    }
    err
}

fn pr_id(id: usize) -> Result<i64> {
    id.try_into().context("PR number is too large")
}

pub async fn list(
    preferred_account: Option<&AzureAccountIdentifier>,
    repo: &AzureRepoRef,
    storage: &but_forge_storage::Controller,
) -> Result<Vec<AzurePullRequest>> {
    client(preferred_account, storage)?
        .list_open_prs(repo)
        .await
        .map_err(classify_forge_error)
        .context("Failed to list open pull requests")
}

pub async fn list_recently_closed(
    preferred_account: Option<&AzureAccountIdentifier>,
    repo: &AzureRepoRef,
    storage: &but_forge_storage::Controller,
) -> Result<Vec<AzurePullRequest>> {
    client(preferred_account, storage)?
        .list_recently_closed_prs(repo)
        .await
        .map_err(classify_forge_error)
        .context("Failed to list recently closed pull requests")
}

pub async fn get(
    preferred_account: Option<&AzureAccountIdentifier>,
    repo: &AzureRepoRef,
    id: usize,
    storage: &but_forge_storage::Controller,
) -> Result<AzurePullRequest> {
    client(preferred_account, storage)?
        .get_pull_request(repo, pr_id(id)?)
        .await
        .map_err(classify_forge_error)
        .context("Failed to get pull request")
}

/// The pull request together with the number of conversation threads on it.
pub async fn get_with_comment_count(
    preferred_account: Option<&AzureAccountIdentifier>,
    repo: &AzureRepoRef,
    id: usize,
    storage: &but_forge_storage::Controller,
) -> Result<(AzurePullRequest, i64)> {
    let id = pr_id(id)?;
    let client = client(preferred_account, storage)?;
    let pr = client
        .get_pull_request(repo, id)
        .await
        .map_err(classify_forge_error)
        .context("Failed to get pull request")?;
    let comments = client
        .count_comment_threads(repo, id)
        .await
        .map_err(classify_forge_error)
        .context("Failed to count pull request comments")?;
    Ok((pr, comments))
}

pub async fn create(
    preferred_account: Option<&AzureAccountIdentifier>,
    params: crate::CreatePullRequestParams<'_>,
    storage: &but_forge_storage::Controller,
) -> Result<AzurePullRequest> {
    client(preferred_account, storage)?
        .create_pull_request(&params)
        .await
        .context("Failed to create pull request")
}

pub async fn update(
    preferred_account: Option<&AzureAccountIdentifier>,
    params: crate::UpdatePullRequestParams<'_>,
    storage: &but_forge_storage::Controller,
) -> Result<AzurePullRequest> {
    client(preferred_account, storage)?
        .update_pull_request(&params)
        .await
        .context("Failed to update pull request")
}

pub async fn complete(
    preferred_account: Option<&AzureAccountIdentifier>,
    repo: &AzureRepoRef,
    id: usize,
    strategy: Option<MergeStrategy>,
    storage: &but_forge_storage::Controller,
) -> Result<()> {
    client(preferred_account, storage)?
        .complete_pull_request(repo, pr_id(id)?, strategy)
        .await
        .context("Failed to complete pull request")
}

pub async fn set_auto_complete(
    preferred_account: Option<&AzureAccountIdentifier>,
    repo: &AzureRepoRef,
    id: usize,
    enable: bool,
    strategy: Option<MergeStrategy>,
    storage: &but_forge_storage::Controller,
) -> Result<()> {
    client(preferred_account, storage)?
        .set_auto_complete(repo, pr_id(id)?, enable, strategy)
        .await
        .context("Failed to set pull request auto-complete")
}

pub async fn set_draft_state(
    preferred_account: Option<&AzureAccountIdentifier>,
    repo: &AzureRepoRef,
    id: usize,
    is_draft: bool,
    storage: &but_forge_storage::Controller,
) -> Result<()> {
    client(preferred_account, storage)?
        .set_pull_request_draft_state(repo, pr_id(id)?, is_draft)
        .await
        .context("Failed to set pull request draft state")
}

pub async fn fetch_repo(
    preferred_account: Option<&AzureAccountIdentifier>,
    repo: &AzureRepoRef,
    storage: &but_forge_storage::Controller,
) -> Result<AzureRepository> {
    client(preferred_account, storage)?
        .get_repository(repo)
        .await
        .map_err(classify_forge_error)
        .context("Failed to fetch Azure DevOps repository")
}

/// Fetch builds and statuses for a ref, classifying transport failures as
/// `NetworkError` like the other read paths.
///
/// Returns `None` when the branch doesn't exist (e.g. it was deleted), an
/// expected "no checks" state the caller must not cache.
pub async fn list_checks_for_ref(
    preferred_account: Option<&AzureAccountIdentifier>,
    repo: &AzureRepoRef,
    reference: &str,
    review_number: Option<i64>,
    storage: &but_forge_storage::Controller,
) -> Result<Option<Vec<AzureCheck>>> {
    client(preferred_account, storage)?
        .list_checks_for_ref(repo, reference, review_number)
        .await
        .map_err(classify_forge_error)
        .context("Failed to list checks for ref")
}

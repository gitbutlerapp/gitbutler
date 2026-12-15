use std::{borrow::Cow, collections::HashMap, time::Duration};

use anyhow::{Context as _, Result, bail};
use base64::Engine as _;
use reqwest::header::{ACCEPT, AUTHORIZATION, HeaderMap, HeaderValue, USER_AGENT};
use serde::{Deserialize, Serialize, de::DeserializeOwned};

use crate::credential::{AuthScheme, AzureCredential};

const AZURE_DEVOPS_BASE_URL: &str = "https://dev.azure.com";
const API_VERSION: &str = "7.1";
const AZURE_REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const PAGE_SIZE: usize = 100;
/// Safety cap on pagination so a misbehaving server can't make us loop forever.
const MAX_PAGES: usize = 25;
/// The type id of Azure DevOps' "Require a merge strategy" branch policy.
const MERGE_STRATEGY_POLICY_TYPE: &str = "fa4e907d-c16b-4a4c-9dfa-4916e5d171ab";
/// How many settled pull requests of each kind the fate sweep looks at.
const RECENTLY_CLOSED_PAGE_SIZE: usize = 50;
/// Azure DevOps rejects pull request descriptions longer than this many characters.
pub const MAX_DESCRIPTION_CHARS: usize = 4000;
/// Pull request listings truncate descriptions to this many characters.
const LISTED_DESCRIPTION_CHARS: usize = 400;
/// Setting `autoCompleteSetBy` to the empty identity turns auto-complete off.
const EMPTY_IDENTITY: &str = "00000000-0000-0000-0000-000000000000";

/// An HTTP error with a status code, returned when the API responds with a non-success status.
///
/// This can be downcasted from `anyhow::Error` to distinguish auth failures (401/403) from other errors.
#[derive(Debug, thiserror::Error)]
#[error("HTTP {status}")]
pub struct HttpStatusError {
    pub status: reqwest::StatusCode,
}

/// The coordinates of an Azure Repos repository.
///
/// `but_forge` represents Azure repositories with an `owner` of `{organization}/{project}`
/// and `repo` as the repository name; [`AzureRepoRef::from_owner_and_repo`] splits them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AzureRepoRef {
    pub organization: String,
    pub project: String,
    pub repository: String,
}

impl AzureRepoRef {
    pub fn from_owner_and_repo(owner: &str, repo: &str) -> Result<Self> {
        let Some((organization, project)) = owner.split_once('/') else {
            bail!("Azure DevOps repository owner '{owner}' must be '<organization>/<project>'");
        };
        if organization.is_empty() || project.is_empty() || repo.is_empty() {
            bail!("Azure DevOps repository '{owner}/{repo}' is incomplete");
        }
        Ok(Self {
            organization: organization.to_owned(),
            project: project.to_owned(),
            repository: repo.to_owned(),
        })
    }

    fn owner(&self) -> String {
        format!("{}/{}", self.organization, self.project)
    }
}

pub struct AzureClient {
    pub(crate) client: reqwest::Client,
    pub(crate) base_url: String,
}

impl AzureClient {
    /// Build a client authenticating with `credential`.
    pub fn new(credential: &AzureCredential) -> Result<Self> {
        Self::with_base_url(credential, AZURE_DEVOPS_BASE_URL)
    }

    pub(crate) fn with_base_url(credential: &AzureCredential, base_url: &str) -> Result<Self> {
        let mut headers = HeaderMap::new();
        headers.insert(USER_AGENT, HeaderValue::from_static("gb-azure-integration"));
        headers.insert(ACCEPT, HeaderValue::from_static("application/json"));
        let auth = match credential.scheme {
            // Azure DevOps ignores the Basic-auth username for PATs, so it is left empty.
            AuthScheme::Basic => format!(
                "Basic {}",
                base64::engine::general_purpose::STANDARD
                    .encode(format!(":{}", credential.token.0))
            ),
            AuthScheme::Bearer => format!("Bearer {}", credential.token.0),
        };
        let mut auth_value = HeaderValue::from_str(&auth)?;
        auth_value.set_sensitive(true);
        headers.insert(AUTHORIZATION, auth_value);
        // Without this, Azure DevOps answers bad credentials with a 203 and a sign-in page.
        headers.insert(
            "X-TFS-FedAuthRedirect",
            HeaderValue::from_static("Suppress"),
        );

        let client = but_http::client_builder()?
            .default_headers(headers)
            .timeout(AZURE_REQUEST_TIMEOUT)
            .build()?;

        Ok(Self {
            client,
            base_url: base_url.trim_end_matches('/').to_string(),
        })
    }

    pub fn from_storage(
        storage: &but_forge_storage::Controller,
        preferred_account: Option<&crate::AzureAccountIdentifier>,
    ) -> Result<Self> {
        let account_id = resolve_account(preferred_account, storage)?;
        if let Some(credential) = crate::token::get_azure_credential(&account_id, storage)? {
            Self::new(&credential)
        } else {
            Err(anyhow::anyhow!(
                "No Azure DevOps credentials found for account '{account_id}'.\nRun 'but config forge auth' to re-authenticate."
            )
            .context(NOT_AUTHENTICATED))
        }
    }

    fn org_url(&self, organization: &str) -> String {
        format!("{}/{}", self.base_url, urlencoding::encode(organization))
    }

    fn project_url(&self, repo: &AzureRepoRef) -> String {
        format!(
            "{}/{}",
            self.org_url(&repo.organization),
            urlencoding::encode(&repo.project)
        )
    }

    fn git_url(&self, repo: &AzureRepoRef, suffix: &str) -> String {
        format!(
            "{}/_apis/git/repositories/{}{suffix}",
            self.project_url(repo),
            urlencoding::encode(&repo.repository),
        )
    }

    /// The browser URL of the repository, used to link to pull requests.
    fn web_url(&self, repo: &AzureRepoRef) -> String {
        format!(
            "{}/_git/{}",
            self.project_url(repo),
            urlencoding::encode(&repo.repository)
        )
    }

    async fn get_json<T: DeserializeOwned>(
        &self,
        url: &str,
        query: &[(&str, &str)],
        action: &str,
    ) -> Result<T> {
        Ok(self.get_response(url, query, action).await?.json().await?)
    }

    async fn get_response(
        &self,
        url: &str,
        query: &[(&str, &str)],
        action: &str,
    ) -> Result<reqwest::Response> {
        let response = self
            .client
            .get(url)
            .query(&[("api-version", API_VERSION)])
            .query(query)
            .send()
            .await?;
        ensure_success(response, action).await
    }

    async fn patch_json<B: Serialize, T: DeserializeOwned>(
        &self,
        url: &str,
        body: &B,
        action: &str,
    ) -> Result<T> {
        let response = self
            .client
            .patch(url)
            .query(&[("api-version", API_VERSION)])
            .json(body)
            .send()
            .await?;
        Ok(ensure_success(response, action).await?.json().await?)
    }

    /// The preferred strategy that every blocking "Require a merge strategy"
    /// policy on `target_branch` permits, or a merge commit if none apply.
    ///
    /// Reading policies needs more than code access, so a refusal falls back
    /// to a merge commit and lets Azure DevOps report any policy violation.
    async fn default_merge_strategy(
        &self,
        repo: &AzureRepoRef,
        target_branch: &str,
    ) -> Result<MergeStrategy> {
        let repository_id = self.get_repository(repo).await?.id;
        let url = format!("{}/_apis/policy/configurations", self.project_url(repo));
        let target_ref = branch_ref(target_branch);
        let query = [
            ("repositoryId", repository_id.as_str()),
            ("refName", target_ref.as_str()),
            ("policyType", MERGE_STRATEGY_POLICY_TYPE),
        ];
        let result = self
            .get_json::<ListResponse<ApiPolicyConfiguration>>(
                &url,
                &query,
                "Failed to read branch policies",
            )
            .await;
        match result {
            Ok(list) => Ok(permitted_merge_strategy(&list.value)),
            Err(err)
                if err.downcast_ref::<HttpStatusError>().is_some_and(|e| {
                    matches!(
                        e.status,
                        reqwest::StatusCode::UNAUTHORIZED | reqwest::StatusCode::FORBIDDEN
                    )
                }) =>
            {
                Ok(MergeStrategy::NoFastForward)
            }
            Err(err) => Err(err),
        }
    }

    /// Identify the owner of the token within `organization`.
    pub async fn get_authenticated(&self, organization: &str) -> Result<AuthenticatedUser> {
        let url = format!("{}/_apis/connectionData", self.org_url(organization));
        let response = self.client.get(&url).send().await?;
        let data: ConnectionData = ensure_success(response, "Failed to identify the user")
            .await?
            .json()
            .await?;
        let user = data.authenticated_user;
        let unique_name = user
            .properties
            .and_then(|p| p.account)
            .and_then(|a| a.value)
            .filter(|name| !name.is_empty());
        // Unauthenticated requests are answered as an anonymous identity without an account.
        let Some(unique_name) = unique_name else {
            return Err(anyhow::Error::new(HttpStatusError {
                status: reqwest::StatusCode::UNAUTHORIZED,
            })
            .context("Azure DevOps did not accept the token"));
        };
        Ok(AuthenticatedUser {
            id: user.id,
            unique_name,
            display_name: user.custom_display_name.or(user.provider_display_name),
        })
    }

    /// Fetch every `value` entry of a `$top`/`$skip` paginated collection.
    async fn get_paginated<T: DeserializeOwned>(
        &self,
        url: &str,
        query: &[(&str, &str)],
        action: &str,
    ) -> Result<Vec<T>> {
        let mut items = Vec::new();
        let top = PAGE_SIZE.to_string();
        for page in 0..MAX_PAGES {
            let skip = (page * PAGE_SIZE).to_string();
            let mut page_query = query.to_vec();
            page_query.push(("$top", &top));
            page_query.push(("$skip", &skip));
            let response: ListResponse<T> = self.get_json(url, &page_query, action).await?;
            let len = response.value.len();
            items.extend(response.value);
            if len < PAGE_SIZE {
                return Ok(items);
            }
        }
        bail!("Azure DevOps pagination exceeded the {MAX_PAGES}-page safety cap")
    }

    async fn list_prs_with_status(
        &self,
        repo: &AzureRepoRef,
        status: &str,
    ) -> Result<Vec<AzurePullRequest>> {
        let prs: Vec<ApiPullRequest> = self
            .get_paginated(
                &self.git_url(repo, "/pullrequests"),
                &[("searchCriteria.status", status)],
                "Failed to list pull requests",
            )
            .await?;
        let prs = self.with_full_descriptions(repo, prs).await?;
        Ok(prs
            .into_iter()
            .map(|pr| self.convert_pr(repo, pr))
            .collect())
    }

    /// Pull request listings cut descriptions short, so refetch those that may
    /// have been cut to keep cached descriptions complete.
    async fn with_full_descriptions(
        &self,
        repo: &AzureRepoRef,
        mut prs: Vec<ApiPullRequest>,
    ) -> Result<Vec<ApiPullRequest>> {
        for pr in &mut prs {
            let maybe_truncated = pr
                .description
                .as_deref()
                .is_some_and(|d| d.chars().count() >= LISTED_DESCRIPTION_CHARS);
            if maybe_truncated {
                *pr = self.get_api_pull_request(repo, pr.pull_request_id).await?;
            }
        }
        Ok(prs)
    }

    async fn get_api_pull_request(&self, repo: &AzureRepoRef, id: i64) -> Result<ApiPullRequest> {
        self.get_json(
            &self.git_url(repo, &format!("/pullrequests/{id}")),
            &[],
            "Failed to get pull request",
        )
        .await
    }

    pub async fn list_open_prs(&self, repo: &AzureRepoRef) -> Result<Vec<AzurePullRequest>> {
        self.list_prs_with_status(repo, "active").await
    }

    /// Fetch the most recent completed and abandoned pull requests.
    ///
    /// This is the fate sweep for the review cache: anything that left the open
    /// listing since the last sync shows up here unless more than a page of
    /// pull requests settled in between.
    pub async fn list_recently_closed_prs(
        &self,
        repo: &AzureRepoRef,
    ) -> Result<Vec<AzurePullRequest>> {
        let url = self.git_url(repo, "/pullrequests");
        let top = RECENTLY_CLOSED_PAGE_SIZE.to_string();
        let mut prs = Vec::new();
        for status in ["completed", "abandoned"] {
            let page: ListResponse<ApiPullRequest> = self
                .get_json(
                    &url,
                    &[("searchCriteria.status", status), ("$top", &top)],
                    "Failed to list recently closed pull requests",
                )
                .await?;
            let page = self.with_full_descriptions(repo, page.value).await?;
            prs.extend(page.into_iter().map(|pr| self.convert_pr(repo, pr)));
        }
        Ok(prs)
    }

    pub async fn get_pull_request(&self, repo: &AzureRepoRef, id: i64) -> Result<AzurePullRequest> {
        let pr = self.get_api_pull_request(repo, id).await?;
        Ok(self.convert_pr(repo, pr))
    }

    pub async fn create_pull_request(
        &self,
        params: &CreatePullRequestParams<'_>,
    ) -> Result<AzurePullRequest> {
        let fork_source = match params.source_repo {
            Some(source) if source != params.repo => {
                let source_repo = self.get_repository(source).await.with_context(|| {
                    format!(
                        "Failed to look up the source repository '{}/{}'",
                        source.owner(),
                        source.repository
                    )
                })?;
                Some(ForkSourceBody {
                    repository: RepositoryIdBody { id: source_repo.id },
                })
            }
            _ => None,
        };
        let body = CreatePullRequestBody {
            source_ref_name: branch_ref(params.source_branch),
            target_ref_name: branch_ref(params.target_branch),
            title: params.title,
            description: clamp_description(params.body),
            is_draft: params.draft,
            fork_source,
        };
        let response = self
            .client
            .post(self.git_url(params.repo, "/pullrequests"))
            .query(&[("api-version", API_VERSION)])
            .json(&body)
            .send()
            .await?;
        let pr: ApiPullRequest = ensure_success(response, "Failed to create pull request")
            .await?
            .json()
            .await?;
        Ok(self.convert_pr(params.repo, pr))
    }

    pub async fn update_pull_request(
        &self,
        params: &UpdatePullRequestParams<'_>,
    ) -> Result<AzurePullRequest> {
        let body = UpdatePullRequestBody {
            title: params.title,
            description: params.description.map(clamp_description),
            target_ref_name: params.target_branch.map(branch_ref),
            status: params.status.map(PullRequestStatus::as_str),
            ..Default::default()
        };
        let pr: ApiPullRequest = self
            .patch_json(
                &self.git_url(params.repo, &format!("/pullrequests/{}", params.id)),
                &body,
                "Failed to update pull request",
            )
            .await?;
        Ok(self.convert_pr(params.repo, pr))
    }

    pub async fn set_pull_request_draft_state(
        &self,
        repo: &AzureRepoRef,
        id: i64,
        is_draft: bool,
    ) -> Result<()> {
        let body = UpdatePullRequestBody {
            is_draft: Some(is_draft),
            ..Default::default()
        };
        let _: serde_json::Value = self
            .patch_json(
                &self.git_url(repo, &format!("/pullrequests/{id}")),
                &body,
                "Failed to set pull request draft state",
            )
            .await?;
        Ok(())
    }

    /// Complete (merge) a pull request at its current source commit.
    /// Without a `strategy`, use one the target branch's policies permit.
    pub async fn complete_pull_request(
        &self,
        repo: &AzureRepoRef,
        id: i64,
        strategy: Option<MergeStrategy>,
    ) -> Result<()> {
        let pr = self.get_pull_request(repo, id).await?;
        if pr.source_commit.is_empty() {
            bail!("Pull request {id} has no source commit to complete");
        }
        let strategy = match strategy {
            Some(strategy) => strategy,
            None => self.default_merge_strategy(repo, &pr.target_branch).await?,
        };
        let body = UpdatePullRequestBody {
            status: Some(PullRequestStatus::Completed.as_str()),
            last_merge_source_commit: Some(CommitIdBody {
                commit_id: &pr.source_commit,
            }),
            completion_options: Some(CompletionOptionsBody {
                merge_strategy: strategy.as_str(),
            }),
            ..Default::default()
        };
        let _: serde_json::Value = self
            .patch_json(
                &self.git_url(repo, &format!("/pullrequests/{id}")),
                &body,
                "Failed to complete pull request",
            )
            .await?;
        Ok(())
    }

    /// Turn auto-complete on (as the token's owner) or off.
    /// Without a `strategy`, use one the target branch's policies permit.
    pub async fn set_auto_complete(
        &self,
        repo: &AzureRepoRef,
        id: i64,
        enable: bool,
        strategy: Option<MergeStrategy>,
    ) -> Result<()> {
        let (set_by, strategy) = if enable {
            let strategy = match strategy {
                Some(strategy) => strategy,
                None => {
                    let pr = self.get_pull_request(repo, id).await?;
                    self.default_merge_strategy(repo, &pr.target_branch).await?
                }
            };
            (
                self.get_authenticated(&repo.organization).await?.id,
                strategy,
            )
        } else {
            (EMPTY_IDENTITY.to_owned(), MergeStrategy::NoFastForward)
        };
        let body = UpdatePullRequestBody {
            auto_complete_set_by: Some(IdentityIdBody { id: &set_by }),
            completion_options: enable.then(|| CompletionOptionsBody {
                merge_strategy: strategy.as_str(),
            }),
            ..Default::default()
        };
        let _: serde_json::Value = self
            .patch_json(
                &self.git_url(repo, &format!("/pullrequests/{id}")),
                &body,
                "Failed to set pull request auto-complete",
            )
            .await?;
        Ok(())
    }

    /// Count the conversation threads people started on a pull request, leaving
    /// out the ones Azure DevOps writes itself (votes, pushes, policy updates).
    pub async fn count_comment_threads(&self, repo: &AzureRepoRef, id: i64) -> Result<i64> {
        let threads: ListResponse<ApiThread> = self
            .get_json(
                &self.git_url(repo, &format!("/pullRequests/{id}/threads")),
                &[],
                "Failed to list pull request threads",
            )
            .await?;
        Ok(threads
            .value
            .iter()
            .filter(|thread| {
                !thread.is_deleted
                    && thread
                        .comments
                        .first()
                        .is_some_and(|c| c.comment_type.as_deref() != Some("system"))
            })
            .count() as i64)
    }

    pub async fn get_repository(&self, repo: &AzureRepoRef) -> Result<AzureRepository> {
        let api: ApiRepository = self
            .get_json(&self.git_url(repo, ""), &[], "Failed to fetch repository")
            .await?;
        Ok(AzureRepository {
            id: api.id,
            is_fork: api.is_fork,
            is_private: api
                .project
                .and_then(|p| p.visibility)
                .map(|visibility| !visibility.eq_ignore_ascii_case("public")),
        })
    }

    /// List Azure Pipelines builds and commit/pull request statuses for the
    /// head of `reference`.
    ///
    /// `None` means the repository is accessible but the branch does not exist.
    pub async fn list_checks_for_ref(
        &self,
        repo: &AzureRepoRef,
        reference: &str,
        review_number: Option<i64>,
    ) -> Result<Option<Vec<AzureCheck>>> {
        let review_number = review_number.or_else(|| validation_pr(reference));
        let repository_id = self.get_repository(repo).await?.id;
        let (head, active_pr, source_branch) = if let Some(number) = review_number {
            let pr = self.get_pull_request(repo, number).await?;
            if !pr.is_open() || pr.source_commit.is_empty() {
                return Ok(None);
            }
            // Only same-repository PRs have branch builds and commit statuses here.
            let source = (!pr.head_repo_is_fork).then(|| branch_ref(&pr.source_branch));
            (pr.source_commit, Some(number), source)
        } else {
            let branch = branch_ref(reference);
            let Some(head) = self.resolve_ref(repo, &branch).await? else {
                return Ok(None);
            };

            // Fork pull requests can share the branch name, so pin the source repository.
            let candidates = self
                .get_json::<ListResponse<ApiPullRequest>>(
                    &self.git_url(repo, "/pullrequests"),
                    &[
                        ("searchCriteria.status", "active"),
                        ("searchCriteria.sourceRefName", &branch),
                        ("searchCriteria.sourceRepositoryId", &repository_id),
                        ("$top", "2"),
                    ],
                    "Failed to find the pull request for the branch",
                )
                .await?
                .value;
            (head, unique_pr(&candidates), Some(branch))
        };
        let iterations = if let Some(pr) = active_pr {
            let iterations: ListResponse<ApiIteration> = self
                .get_json(
                    &self.git_url(repo, &format!("/pullRequests/{pr}/iterations")),
                    &[],
                    "Failed to list pull request iterations",
                )
                .await?;
            iterations.value
        } else {
            Vec::new()
        };
        // Use server timestamps, not the author or committer clock. A branch build
        // can predate its PR, while a fork only has validation builds here.
        let since = if source_branch.is_some() {
            self.get_json::<CommitDetails>(
                &self.git_url(repo, &format!("/commits/{head}")),
                &[],
                "Failed to get the head push date",
            )
            .await
            .ok()
            .and_then(|commit| commit.push?.date)
        } else {
            iterations
                .iter()
                .filter(|it| {
                    it.source_ref_commit
                        .as_ref()
                        .is_some_and(|c| c.commit_id.eq_ignore_ascii_case(&head))
                })
                .min_by_key(|it| it.id)
                .and_then(|it| it.created_date.clone())
        };
        let mut checks = self
            .builds_for_head(
                repo,
                &repository_id,
                source_branch.as_deref(),
                &head,
                active_pr,
                since.as_deref(),
            )
            .await?;

        if source_branch.is_some() {
            let commit_statuses: ListResponse<ApiStatus> = self
                .get_json(
                    &self.git_url(repo, &format!("/commits/{head}/statuses")),
                    &[("latestOnly", "true")],
                    "Failed to list commit statuses",
                )
                .await?;
            checks.extend(
                latest_statuses(commit_statuses.value)
                    .into_iter()
                    .map(|status| AzureCheck::from_status(status, &head, "status")),
            );
        }
        if let Some(pr) = active_pr {
            let current_iteration = iterations.iter().map(|it| it.id).max();
            let pr_statuses: ListResponse<ApiStatus> = self
                .get_json(
                    &self.git_url(repo, &format!("/pullRequests/{pr}/statuses")),
                    &[],
                    "Failed to list pull request statuses",
                )
                .await?;
            // Statuses posted for an earlier push are stale; those without an
            // iteration apply to the pull request as a whole.
            let current = pr_statuses.value.into_iter().filter(|status| {
                status.iteration_id.is_none() || status.iteration_id == current_iteration
            });
            let scope = format!("pr/{pr}/status");
            checks.extend(
                latest_statuses(current.collect())
                    .into_iter()
                    .map(|status| AzureCheck::from_status(status, &head, &scope)),
            );
        }
        Ok(Some(checks))
    }

    async fn resolve_ref(&self, repo: &AzureRepoRef, full_ref: &str) -> Result<Option<String>> {
        let filter = full_ref.strip_prefix("refs/").unwrap_or(full_ref);
        let refs: ListResponse<ApiRef> = self
            .get_json(
                &self.git_url(repo, "/refs"),
                &[("filter", filter)],
                "Failed to resolve branch",
            )
            .await?;
        // `filter` is a prefix match, so `feature` would also return `feature-2`.
        Ok(refs
            .value
            .into_iter()
            .find(|r| r.name == full_ref)
            .map(|r| r.object_id))
    }

    /// The latest build of each pipeline that ran for `head`, either on the
    /// branch itself or as pull request validation of `active_pr`.
    ///
    /// Reading builds needs the "Build (Read)" scope. Tokens without it still
    /// get commit statuses, so a refusal here yields no builds instead of an error.
    async fn builds_for_head(
        &self,
        repo: &AzureRepoRef,
        repository_id: &str,
        branch: Option<&str>,
        head: &str,
        active_pr: Option<i64>,
        since: Option<&str>,
    ) -> Result<Vec<AzureCheck>> {
        let url = format!("{}/_apis/build/builds", self.project_url(repo));
        let branches = build_refs(branch, active_pr);
        let mut latest = Vec::new();
        let mut incomplete = false;
        for branch_name in &branches {
            // Pages are newest first. Keep the first matching run per pipeline
            // across pages, but treat branch and PR validation as separate checks.
            let mut seen = std::collections::HashSet::new();
            let mut continuation = None::<String>;
            let page_size = PAGE_SIZE.to_string();
            for page in 0..MAX_PAGES {
                let mut query = vec![
                    ("repositoryId", repository_id),
                    ("repositoryType", "TfsGit"),
                    ("branchName", branch_name.as_str()),
                    ("queryOrder", "queueTimeDescending"),
                    ("$top", page_size.as_str()),
                ];
                if let Some(date) = since {
                    query.push(("minTime", date));
                }
                if let Some(token) = &continuation {
                    query.push(("continuationToken", token));
                }
                let result = self
                    .get_response(&url, &query, "Failed to list builds")
                    .await;
                let response = match result {
                    Ok(response) => response,
                    Err(err)
                        if err.downcast_ref::<HttpStatusError>().is_some_and(|e| {
                            matches!(
                                e.status,
                                reqwest::StatusCode::UNAUTHORIZED | reqwest::StatusCode::FORBIDDEN
                            )
                        }) =>
                    {
                        tracing::debug!("Skipping Azure Pipelines builds: {err:#}");
                        return Ok(Vec::new());
                    }
                    Err(err) => return Err(err),
                };
                let next = response
                    .headers()
                    .get("x-ms-continuationtoken")
                    .map(|value| value.to_str())
                    .transpose()?
                    .filter(|token| !token.is_empty())
                    .map(str::to_owned);
                let builds = response.json::<ListResponse<ApiBuild>>().await?;
                latest.extend(builds.value.into_iter().filter(|build| {
                    build.built_head(head) && seen.insert(build.definition.as_ref().map(|d| d.id))
                }));
                if next.is_none() {
                    break;
                }
                if next == continuation || page + 1 == MAX_PAGES {
                    // Preserve other pipelines and statuses without implying success.
                    incomplete = true;
                    break;
                }
                continuation = next;
            }
        }
        let mut checks: Vec<_> = latest
            .into_iter()
            .map(|build| AzureCheck::from_build(build, head))
            .collect();
        if incomplete {
            checks.push(AzureCheck {
                key: "build/incomplete".into(),
                name: "Azure Pipelines".into(),
                description: Some("Azure returned more builds than could be checked.".into()),
                state: AzureCheckState::Unknown,
                commit_hash: head.to_owned(),
                url: None,
                started_at: None,
                completed_at: None,
            });
        }
        Ok(checks)
    }

    fn convert_pr(&self, repo: &AzureRepoRef, pr: ApiPullRequest) -> AzurePullRequest {
        let web_url = pr
            .repository
            .as_ref()
            .and_then(|r| r.web_url.clone())
            .unwrap_or_else(|| self.web_url(repo));
        let fork_repository = pr.fork_source.and_then(|fork| fork.repository);
        let head_repo_url = match &fork_repository {
            Some(fork) => fork.web_url.clone(),
            None => Some(web_url.clone()),
        };
        let repo_owner = Some(
            fork_repository
                .as_ref()
                .and_then(|fork| fork.project.as_ref())
                .and_then(|project| project.name.as_deref())
                .map(|project| format!("{}/{project}", repo.organization))
                .unwrap_or_else(|| repo.owner()),
        );
        AzurePullRequest {
            html_url: format!("{web_url}/pullrequest/{}", pr.pull_request_id),
            id: pr.pull_request_id,
            title: pr.title,
            description: pr.description,
            status: pr.status,
            draft: pr.is_draft,
            source_branch: short_branch(&pr.source_ref_name).to_owned(),
            target_branch: short_branch(&pr.target_ref_name).to_owned(),
            source_commit: pr
                .last_merge_source_commit
                .map(|c| c.commit_id)
                .unwrap_or_default(),
            merge_commit: pr.last_merge_commit.map(|c| c.commit_id),
            created_at: pr.creation_date,
            closed_at: pr.closed_date,
            author: pr.created_by.map(Into::into),
            reviewers: pr.reviewers.into_iter().map(Into::into).collect(),
            labels: pr
                .labels
                .into_iter()
                .filter(|label| label.active)
                .map(|label| label.name)
                .collect(),
            auto_complete_enabled: pr.auto_complete_set_by.is_some(),
            merge_status: pr.merge_status,
            head_repo_is_fork: fork_repository.is_some(),
            head_repo_url,
            repo_owner,
        }
    }
}

/// Check a response for success, keeping the status code downcastable.
async fn ensure_success(response: reqwest::Response, action: &str) -> Result<reqwest::Response> {
    let status = response.status();
    // Azure DevOps may still answer bad credentials with a sign-in page.
    if status == reqwest::StatusCode::NON_AUTHORITATIVE_INFORMATION {
        return Err(anyhow::Error::new(HttpStatusError {
            status: reqwest::StatusCode::UNAUTHORIZED,
        })
        .context(format!("{action}: Azure DevOps did not accept the token")));
    }
    if status.is_success() {
        return Ok(response);
    }
    let text = response.text().await.unwrap_or_default();
    let message = serde_json::from_str::<ApiErrorBody>(&text)
        .ok()
        .and_then(|body| body.message)
        .unwrap_or(text);
    Err(anyhow::Error::new(HttpStatusError { status })
        .context(format!("{action}: {status} - {message}")))
}

/// Marks credential lookups that came up empty, so consumers can tell "the
/// user is not authenticated" apart from a failing forge and e.g. keep
/// serving cached data instead of surfacing an error.
pub(crate) const NOT_AUTHENTICATED: but_error::Context = but_error::Context::new_static(
    but_error::Code::ForgeNotAuthenticated,
    "Not authenticated with Azure DevOps. Connect your account under Settings → Integrations.",
);

pub(crate) fn resolve_account(
    preferred_account: Option<&crate::AzureAccountIdentifier>,
    storage: &but_forge_storage::Controller,
) -> Result<crate::AzureAccountIdentifier, anyhow::Error> {
    let known_accounts = crate::token::list_known_azure_accounts(storage)?;
    let Some(default_account) = known_accounts.first() else {
        return Err(anyhow::anyhow!(
            "No authenticated Azure DevOps users found.\nRun 'but config forge auth' to authenticate with Azure DevOps."
        )
        .context(NOT_AUTHENTICATED));
    };
    let account = if let Some(account) = preferred_account {
        if known_accounts.contains(account) {
            account
        } else {
            return Err(anyhow::anyhow!(
                "Preferred Azure DevOps account '{account}' has not authenticated yet.\nRun 'but config forge auth' to authenticate, or choose another account."
            )
            .context(NOT_AUTHENTICATED));
        }
    } else {
        default_account
    };
    Ok(account.to_owned())
}

fn validation_pr(reference: &str) -> Option<i64> {
    reference
        .strip_prefix("refs/pull/")?
        .strip_suffix("/merge")?
        .parse()
        .ok()
}

// Without a recorded PR number, only include validation if the branch is unambiguous.
fn unique_pr(candidates: &[ApiPullRequest]) -> Option<i64> {
    match candidates {
        [pr] => Some(pr.pull_request_id),
        _ => None,
    }
}

/// The target repo has a validation ref for a fork PR, but no source branch.
fn build_refs(source_branch: Option<&str>, active_pr: Option<i64>) -> Vec<String> {
    source_branch
        .into_iter()
        .map(str::to_owned)
        .chain(active_pr.map(|pr| format!("refs/pull/{pr}/merge")))
        .collect()
}

/// The full ref name of a branch, accepting either a short or a full name.
fn branch_ref(branch: &str) -> String {
    if branch.starts_with("refs/") {
        branch.to_owned()
    } else {
        format!("refs/heads/{branch}")
    }
}

fn short_branch(full_ref: &str) -> &str {
    full_ref.strip_prefix("refs/heads/").unwrap_or(full_ref)
}

/// Mirror `but_forge::review::STACKING_FOOTER_BOUNDARY_*`, which `but-forge`
/// asserts. The managed footer must survive clamping, or later syncs can no
/// longer find and update it.
pub const FOOTER_BOUNDARY_TOP: &str = "<!-- GitButler Footer Boundary Top -->";
pub const FOOTER_BOUNDARY_BOTTOM: &str = "<!-- GitButler Footer Boundary Bottom -->";

/// Azure DevOps refuses longer descriptions outright, so cut them short instead,
/// shortening only the user's text around a GitButler stack footer.
fn clamp_description(description: &str) -> Cow<'_, str> {
    if description.chars().count() <= MAX_DESCRIPTION_CHARS {
        return Cow::Borrowed(description);
    }
    if let Some(top) = description.find(FOOTER_BOUNDARY_TOP)
        && let Some(bottom) = description[top..].find(FOOTER_BOUNDARY_BOTTOM)
    {
        let footer_end = top + bottom + FOOTER_BOUNDARY_BOTTOM.len();
        let (before, rest) = description.split_at(top);
        let (footer, after) = rest.split_at(footer_end - top);
        let footer_len = footer.chars().count();
        if footer_len < MAX_DESCRIPTION_CHARS {
            let budget = MAX_DESCRIPTION_CHARS - footer_len;
            let before_keep = before.chars().count().min(budget);
            let after_keep = budget - before_keep;
            let mut clamped = truncate_chars(before, before_keep).into_owned();
            clamped.push_str(footer);
            clamped.push_str(&truncate_chars(after, after_keep));
            return Cow::Owned(clamped);
        }
    }
    truncate_chars(description, MAX_DESCRIPTION_CHARS)
}

/// Keep at most `max` characters of `text`, marking a cut with an ellipsis.
fn truncate_chars(text: &str, max: usize) -> Cow<'_, str> {
    if text.chars().count() <= max {
        return Cow::Borrowed(text);
    }
    let mut truncated: String = text.chars().take(max.saturating_sub(1)).collect();
    if max > 0 {
        truncated.push('…');
    }
    Cow::Owned(truncated)
}

/// Keep only the newest status per context; pull request statuses repeat per iteration.
fn latest_statuses(statuses: Vec<ApiStatus>) -> Vec<ApiStatus> {
    let mut latest: HashMap<(Option<String>, String), ApiStatus> = HashMap::new();
    for status in statuses {
        let key = (status.context.genre.clone(), status.context.name.clone());
        match latest.get(&key) {
            Some(existing) if existing.id >= status.id => {}
            _ => {
                latest.insert(key, status);
            }
        }
    }
    let mut statuses: Vec<_> = latest.into_values().collect();
    statuses.sort_by_key(|status| status.id);
    statuses
}

#[derive(Debug, Clone)]
pub struct AuthenticatedUser {
    /// The identity's GUID.
    pub id: String,
    /// The sign-in name, usually an email address.
    pub unique_name: String,
    pub display_name: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ConnectionData {
    authenticated_user: ConnectionIdentity,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ConnectionIdentity {
    id: String,
    #[serde(default)]
    provider_display_name: Option<String>,
    #[serde(default)]
    custom_display_name: Option<String>,
    #[serde(default)]
    properties: Option<IdentityProperties>,
}

#[derive(Deserialize)]
struct IdentityProperties {
    #[serde(default, rename = "Account")]
    account: Option<PropertyValue>,
}

#[derive(Deserialize)]
struct PropertyValue {
    #[serde(default, rename = "$value")]
    value: Option<String>,
}

#[derive(Deserialize)]
struct ApiErrorBody {
    #[serde(default)]
    message: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ApiPolicyConfiguration {
    #[serde(default)]
    is_enabled: bool,
    #[serde(default)]
    is_blocking: bool,
    #[serde(default)]
    is_deleted: bool,
    #[serde(default)]
    settings: ApiMergeStrategySettings,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ApiMergeStrategySettings {
    allow_no_fast_forward: Option<bool>,
    allow_squash: Option<bool>,
    allow_rebase: Option<bool>,
    allow_rebase_merge: Option<bool>,
    /// The policy's older form, which chose between squash and a merge commit.
    use_squash_merge: Option<bool>,
}

impl ApiMergeStrategySettings {
    fn permits(&self, strategy: MergeStrategy) -> bool {
        let explicit = [
            self.allow_no_fast_forward,
            self.allow_squash,
            self.allow_rebase,
            self.allow_rebase_merge,
        ];
        if explicit.iter().all(Option::is_none) {
            let squash_only = self.use_squash_merge.unwrap_or(false);
            return match strategy {
                MergeStrategy::Squash => squash_only,
                MergeStrategy::NoFastForward => !squash_only,
                MergeStrategy::Rebase | MergeStrategy::RebaseMerge => false,
            };
        }
        let allowed = match strategy {
            MergeStrategy::NoFastForward => self.allow_no_fast_forward,
            MergeStrategy::Squash => self.allow_squash,
            MergeStrategy::Rebase => self.allow_rebase,
            MergeStrategy::RebaseMerge => self.allow_rebase_merge,
        };
        allowed.unwrap_or(false)
    }
}

/// The first of merge commit, squash, rebase and semi-linear merge that every
/// enforced policy permits. With no enforced policy, or policies that permit
/// nothing in common, use a merge commit and leave rejection to Azure DevOps.
fn permitted_merge_strategy(policies: &[ApiPolicyConfiguration]) -> MergeStrategy {
    let enforced: Vec<_> = policies
        .iter()
        .filter(|policy| policy.is_enabled && policy.is_blocking && !policy.is_deleted)
        .collect();
    [
        MergeStrategy::NoFastForward,
        MergeStrategy::Squash,
        MergeStrategy::Rebase,
        MergeStrategy::RebaseMerge,
    ]
    .into_iter()
    .find(|&strategy| {
        enforced
            .iter()
            .all(|policy| policy.settings.permits(strategy))
    })
    .unwrap_or(MergeStrategy::NoFastForward)
}

#[derive(Debug, Deserialize)]
struct ListResponse<T> {
    #[serde(default = "Vec::new")]
    value: Vec<T>,
}

/// An Azure DevOps identity mapped to the shape `but_forge` expects for review participants.
#[derive(Debug)]
pub struct AzureUser {
    /// Azure identities have GUIDs; this is a stable hash of it so consumers
    /// that key by a numeric id don't collapse distinct users.
    pub id: i64,
    pub username: String,
    pub name: Option<String>,
    pub email: Option<String>,
    /// Whether this is a group (e.g. a team added as reviewer) rather than a person.
    pub is_group: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ApiIdentityRef {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    display_name: Option<String>,
    #[serde(default)]
    unique_name: Option<String>,
    #[serde(default)]
    is_container: bool,
}

impl From<ApiIdentityRef> for AzureUser {
    fn from(identity: ApiIdentityRef) -> Self {
        let username = identity
            .unique_name
            .clone()
            .or_else(|| identity.display_name.clone())
            .or_else(|| identity.id.clone())
            .unwrap_or_default();
        let id_seed = identity.id.clone().unwrap_or_else(|| username.clone());
        let email = identity
            .unique_name
            .filter(|name| name.contains('@') && !name.contains('\\'));
        AzureUser {
            id: crate::stable_id_hash(&id_seed),
            username,
            name: identity.display_name,
            email,
            is_group: identity.is_container,
        }
    }
}

/// An Azure Repos pull request, normalised to the fields `but_forge` needs.
#[derive(Debug)]
pub struct AzurePullRequest {
    pub html_url: String,
    pub id: i64,
    pub title: String,
    pub description: Option<String>,
    /// One of `active`, `completed`, `abandoned`.
    pub status: String,
    pub draft: bool,
    pub source_branch: String,
    pub target_branch: String,
    pub source_commit: String,
    /// The commit that landed on the target branch, once completed.
    pub merge_commit: Option<String>,
    pub created_at: Option<String>,
    pub closed_at: Option<String>,
    pub author: Option<AzureUser>,
    pub reviewers: Vec<AzureUser>,
    pub labels: Vec<String>,
    pub auto_complete_enabled: bool,
    /// One of `notSet`, `queued`, `conflicts`, `succeeded`, `rejectedByPolicy`, `failure`.
    pub merge_status: Option<String>,
    pub head_repo_is_fork: bool,
    /// The web URL of the repository the source branch lives in, e.g. a fork.
    pub head_repo_url: Option<String>,
    pub repo_owner: Option<String>,
}

impl AzurePullRequest {
    pub fn is_open(&self) -> bool {
        self.status == "active"
    }

    pub fn merged_at(&self) -> Option<String> {
        (self.status == "completed")
            .then(|| self.closed_at.clone())
            .flatten()
    }

    pub fn abandoned_at(&self) -> Option<String> {
        (self.status == "abandoned")
            .then(|| self.closed_at.clone())
            .flatten()
    }

    /// Whether Azure DevOps would let this pull request be completed right now,
    /// as far as its own merge check goes. Branch policies are still enforced
    /// when completing. Until the merge check has succeeded, it isn't.
    pub fn is_mergeable(&self) -> bool {
        self.is_open() && !self.draft && self.merge_status.as_deref() == Some("succeeded")
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ApiPullRequest {
    pull_request_id: i64,
    title: String,
    #[serde(default)]
    description: Option<String>,
    status: String,
    #[serde(default)]
    is_draft: bool,
    #[serde(default)]
    creation_date: Option<String>,
    #[serde(default)]
    closed_date: Option<String>,
    #[serde(default)]
    created_by: Option<ApiIdentityRef>,
    #[serde(default)]
    reviewers: Vec<ApiIdentityRef>,
    source_ref_name: String,
    target_ref_name: String,
    #[serde(default)]
    last_merge_source_commit: Option<ApiCommitRef>,
    #[serde(default)]
    last_merge_commit: Option<ApiCommitRef>,
    #[serde(default)]
    merge_status: Option<String>,
    #[serde(default)]
    auto_complete_set_by: Option<serde::de::IgnoredAny>,
    #[serde(default)]
    labels: Vec<ApiLabel>,
    #[serde(default)]
    fork_source: Option<ApiForkSource>,
    #[serde(default)]
    repository: Option<ApiRepositoryRef>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ApiCommitRef {
    commit_id: String,
}

#[derive(Debug, Deserialize)]
struct ApiLabel {
    name: String,
    #[serde(default = "default_true")]
    active: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Deserialize)]
struct ApiForkSource {
    #[serde(default)]
    repository: Option<ApiRepositoryRef>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ApiRepositoryRef {
    #[serde(default)]
    project: Option<ApiProjectRef>,
    #[serde(default)]
    web_url: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ApiProjectRef {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    visibility: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ApiRepository {
    id: String,
    #[serde(default)]
    is_fork: bool,
    #[serde(default)]
    project: Option<ApiProjectRef>,
}

/// Repository metadata used to populate `but_forge`'s `RepoInfo`.
#[derive(Debug)]
pub struct AzureRepository {
    pub id: String,
    pub is_fork: bool,
    /// `None` when the project's visibility isn't reported.
    pub is_private: Option<bool>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ApiThread {
    #[serde(default)]
    is_deleted: bool,
    #[serde(default)]
    comments: Vec<ApiThreadComment>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ApiThreadComment {
    #[serde(default)]
    comment_type: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ApiRef {
    name: String,
    object_id: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ApiBuild {
    id: i64,
    #[serde(default)]
    build_number: Option<String>,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    result: Option<String>,
    #[serde(default)]
    start_time: Option<String>,
    #[serde(default)]
    finish_time: Option<String>,
    #[serde(default)]
    source_version: Option<String>,
    #[serde(default)]
    definition: Option<ApiBuildDefinition>,
    #[serde(default)]
    trigger_info: HashMap<String, String>,
    #[serde(default, rename = "_links")]
    links: Option<ApiBuildLinks>,
}

impl ApiBuild {
    /// Pull request validation builds run on a merge commit and record the
    /// source commit separately; branch builds run on the commit itself.
    fn built_head(&self, head: &str) -> bool {
        self.trigger_info
            .get("pr.sourceSha")
            .or(self.source_version.as_ref())
            .is_some_and(|sha| sha.eq_ignore_ascii_case(head))
    }
}

#[derive(Debug, Deserialize)]
struct ApiBuildDefinition {
    id: i64,
    #[serde(default)]
    name: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ApiBuildLinks {
    #[serde(default)]
    web: Option<ApiLink>,
}

#[derive(Debug, Deserialize)]
struct ApiLink {
    #[serde(default)]
    href: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ApiStatus {
    id: i64,
    #[serde(default)]
    state: Option<String>,
    #[serde(default)]
    description: Option<String>,
    context: ApiStatusContext,
    #[serde(default)]
    target_url: Option<String>,
    #[serde(default)]
    creation_date: Option<String>,
    #[serde(default)]
    updated_date: Option<String>,
    /// Set on pull request statuses that belong to one iteration (push).
    #[serde(default)]
    iteration_id: Option<i64>,
}

#[derive(Debug, Deserialize)]
struct CommitDetails {
    push: Option<CommitPush>,
}

#[derive(Debug, Deserialize)]
struct CommitPush {
    date: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ApiIteration {
    id: i64,
    created_date: Option<String>,
    source_ref_commit: Option<ApiCommitRef>,
}

#[derive(Debug, Deserialize)]
struct ApiStatusContext {
    name: String,
    #[serde(default)]
    genre: Option<String>,
}

/// Where a check stands, normalised across builds and statuses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AzureCheckState {
    Queued,
    InProgress,
    Succeeded,
    PartiallySucceeded,
    Failed,
    Cancelled,
    NotApplicable,
    Unknown,
}

/// An Azure Pipelines build, or a status some other service posted.
#[derive(Debug)]
pub struct AzureCheck {
    /// Unique among the checks of a commit.
    pub key: String,
    pub name: String,
    pub description: Option<String>,
    pub state: AzureCheckState,
    pub url: Option<String>,
    pub commit_hash: String,
    pub started_at: Option<String>,
    pub completed_at: Option<String>,
}

impl AzureCheck {
    fn from_build(build: ApiBuild, head: &str) -> Self {
        let state = match (build.status.as_deref(), build.result.as_deref()) {
            (Some("completed"), Some("succeeded")) => AzureCheckState::Succeeded,
            (Some("completed"), Some("partiallySucceeded")) => AzureCheckState::PartiallySucceeded,
            (Some("completed"), Some("failed")) => AzureCheckState::Failed,
            (Some("completed"), Some("canceled")) => AzureCheckState::Cancelled,
            (Some("inProgress" | "cancelling"), _) => AzureCheckState::InProgress,
            (Some("notStarted" | "postponed"), _) => AzureCheckState::Queued,
            _ => AzureCheckState::Unknown,
        };
        let name = build
            .definition
            .as_ref()
            .and_then(|d| d.name.clone())
            .unwrap_or_else(|| format!("Build {}", build.id));
        AzureCheck {
            key: format!("build/{}", build.id),
            name,
            description: build.build_number,
            state,
            url: build.links.and_then(|l| l.web).and_then(|w| w.href),
            commit_hash: head.to_owned(),
            started_at: build.start_time,
            completed_at: build.finish_time,
        }
    }

    fn from_status(status: ApiStatus, head: &str, scope: &str) -> Self {
        let state = match status.state.as_deref() {
            Some("pending") => AzureCheckState::InProgress,
            Some("succeeded") => AzureCheckState::Succeeded,
            Some("failed" | "error") => AzureCheckState::Failed,
            Some("notApplicable") => AzureCheckState::NotApplicable,
            _ => AzureCheckState::Unknown,
        };
        let name = match &status.context.genre {
            Some(genre) if !genre.is_empty() => format!("{genre}/{}", status.context.name),
            _ => status.context.name.clone(),
        };
        let completed_at = matches!(
            state,
            AzureCheckState::Succeeded | AzureCheckState::Failed | AzureCheckState::NotApplicable
        )
        .then(|| status.updated_date.clone().or(status.creation_date.clone()))
        .flatten();
        AzureCheck {
            // The display name can't tell genre `ci` + `lint` from name `ci/lint`.
            key: format!(
                "{scope}/{}\u{1f}{}",
                status.context.genre.as_deref().unwrap_or_default(),
                status.context.name
            ),
            name,
            description: status.description,
            state,
            url: status.target_url,
            commit_hash: head.to_owned(),
            started_at: status.creation_date,
            completed_at,
        }
    }
}

pub struct CreatePullRequestParams<'a> {
    pub repo: &'a AzureRepoRef,
    pub title: &'a str,
    pub body: &'a str,
    pub source_branch: &'a str,
    pub target_branch: &'a str,
    /// The repository the source branch lives in, when it's a fork of `repo`.
    pub source_repo: Option<&'a AzureRepoRef>,
    pub draft: bool,
}

pub struct UpdatePullRequestParams<'a> {
    pub repo: &'a AzureRepoRef,
    pub id: i64,
    pub title: Option<&'a str>,
    pub description: Option<&'a str>,
    pub target_branch: Option<&'a str>,
    pub status: Option<PullRequestStatus>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PullRequestStatus {
    Active,
    Abandoned,
    Completed,
}

impl PullRequestStatus {
    fn as_str(self) -> &'static str {
        match self {
            PullRequestStatus::Active => "active",
            PullRequestStatus::Abandoned => "abandoned",
            PullRequestStatus::Completed => "completed",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MergeStrategy {
    /// A merge commit.
    NoFastForward,
    Squash,
    /// Rebase and fast-forward.
    Rebase,
    /// Rebase, then create a merge commit.
    RebaseMerge,
}

impl MergeStrategy {
    fn as_str(self) -> &'static str {
        match self {
            MergeStrategy::NoFastForward => "noFastForward",
            MergeStrategy::Squash => "squash",
            MergeStrategy::Rebase => "rebase",
            MergeStrategy::RebaseMerge => "rebaseMerge",
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CreatePullRequestBody<'a> {
    source_ref_name: String,
    target_ref_name: String,
    title: &'a str,
    description: Cow<'a, str>,
    is_draft: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    fork_source: Option<ForkSourceBody>,
}

#[derive(Serialize)]
struct ForkSourceBody {
    repository: RepositoryIdBody,
}

#[derive(Serialize)]
struct RepositoryIdBody {
    id: String,
}

#[derive(Serialize, Default)]
#[serde(rename_all = "camelCase")]
struct UpdatePullRequestBody<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    title: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    description: Option<Cow<'a, str>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    target_ref_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    status: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    is_draft: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_merge_source_commit: Option<CommitIdBody<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    completion_options: Option<CompletionOptionsBody>,
    #[serde(skip_serializing_if = "Option::is_none")]
    auto_complete_set_by: Option<IdentityIdBody<'a>>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CommitIdBody<'a> {
    commit_id: &'a str,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CompletionOptionsBody {
    merge_strategy: &'static str,
}

#[derive(Serialize)]
struct IdentityIdBody<'a> {
    id: &'a str,
}

#[cfg(test)]
#[path = "client/tests.rs"]
mod tests;

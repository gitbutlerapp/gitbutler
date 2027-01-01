use anyhow::{Context, Result, bail};
use but_secret::Sensitive;
use reqwest::header::{ACCEPT, AUTHORIZATION, HeaderMap, HeaderValue, USER_AGENT};
use serde::{Deserialize, Serialize};

use crate::graphql::{
    GQL_DISABLE_PR_AUTO_MERGE, GQL_ENABLE_PR_AUTO_MERGE, GQL_GET_PR, GQL_GET_PR_NODE_ID,
    GQL_GET_VIEWER_DEFAULT_MERGE_METHOD, GQL_LIST_PR_REVIEW_THREADS, GQL_LIST_PR_REVIEWS,
    GQL_SET_PR_DRAFT, GQL_SET_PR_READY_FOR_REVIEW,
};

const GITHUB_API_BASE_URL: &str = "https://api.github.com";

/// This can be downcasted from `anyhow::Error` to distinguish auth failures (401/403) from other errors.
#[derive(Debug, thiserror::Error)]
#[error("HTTP {status}")]
pub struct HttpStatusError {
    pub status: reqwest::StatusCode,
}

/// The `errors` of a GraphQL reply, and whether every one of them is GitHub turning the request
/// down, as it does a change the repository doesn't allow, rather than failing to run it.
#[derive(Debug, thiserror::Error)]
#[error("GitHub GraphQL returned errors: {messages}")]
struct GraphQlErrors {
    messages: String,
    refused: bool,
}

/// `err` marked as GitHub turning a change down, when its GraphQL reply said so, so callers
/// don't count it as a fault of their own, and show GitHub's reason rather than the operation.
fn refused_change(err: anyhow::Error) -> anyhow::Error {
    let refusal = match err.downcast_ref::<GraphQlErrors>() {
        Some(errors) if errors.refused => {
            format!("GitHub refused the change: {}", errors.messages)
        }
        _ => return err,
    };
    err.context(but_error::Context::new(refusal).with_code(but_error::Code::PreconditionFailed))
}

/// Pass successful responses through; failures carry the downcastable
/// `HttpStatusError` (so callers can classify 401/403) with what the forge
/// said in the body as context, so users see the reason and not just the
/// status. The textual operation prefix stays with outer `.context(...)`.
async fn ensure_success(response: reqwest::Response) -> Result<reqwest::Response> {
    if response.status().is_success() {
        return Ok(response);
    }
    let status = response.status();
    let said = response_error(response).await;
    Err(anyhow::Error::from(HttpStatusError { status }).context(said))
}

pub struct GitHubClient {
    pub(crate) client: reqwest::Client,
    pub(crate) base_url: String,
}

impl GitHubClient {
    pub fn new(access_token: &Sensitive<String>) -> Result<Self> {
        let mut headers = HeaderMap::new();
        headers.insert(
            USER_AGENT,
            HeaderValue::from_static("gb-github-integration"),
        );
        headers.insert(
            ACCEPT,
            HeaderValue::from_static("application/vnd.github+json"),
        );
        headers.insert(
            "X-GitHub-Api-Version",
            HeaderValue::from_static("2022-11-28"),
        );
        headers.insert(
            AUTHORIZATION,
            HeaderValue::from_str(&format!("Bearer {}", access_token.0))?,
        );

        let client = but_http::client_builder()?
            .default_headers(headers)
            .build()?;

        Ok(Self {
            client,
            base_url: GITHUB_API_BASE_URL.to_string(),
        })
    }

    pub fn from_storage(
        storage: &but_forge_storage::Controller,
        preferred_account: Option<&crate::GithubAccountIdentifier>,
    ) -> anyhow::Result<Self> {
        let account_id = resolve_account(preferred_account, storage)?;
        if let Some(access_token) = crate::token::get_gh_access_token(&account_id, storage)? {
            account_id.client(&access_token)
        } else {
            Err(anyhow::anyhow!(
                "No GitHub access token found for account '{account_id}'.\nRun 'but config forge auth' to re-authenticate."
            )
            .context(NOT_AUTHENTICATED))
        }
    }

    /// This is used to create the GitHub client for Enterprise users.
    pub fn new_with_host_override(access_token: &Sensitive<String>, host: &str) -> Result<Self> {
        let mut headers = HeaderMap::new();
        headers.insert(
            USER_AGENT,
            HeaderValue::from_static("gb-github-integration"),
        );
        headers.insert(
            ACCEPT,
            HeaderValue::from_static("application/vnd.github+json"),
        );
        headers.insert(
            "X-GitHub-Api-Version",
            HeaderValue::from_static("2022-11-28"),
        );
        headers.insert(
            AUTHORIZATION,
            HeaderValue::from_str(&format!("Bearer {}", access_token.0))?,
        );

        let client = but_http::client_builder()?
            .default_headers(headers)
            .build()?;

        Ok(Self {
            client,
            base_url: host.to_string(),
        })
    }

    pub async fn get_authenticated(&self) -> Result<AuthenticatedUser> {
        #[derive(Deserialize)]
        struct User {
            login: String,
            name: Option<String>,
            email: Option<String>,
            avatar_url: Option<String>,
        }

        let url = format!("{}/user", self.base_url);
        let response = self.client.get(&url).send().await?;

        let status = response.status();
        if !status.is_success() {
            let status = HttpStatusError { status };
            // Only GitHub's own words: a proxy on the way answers with a web page.
            let said = response.json::<serde_json::Value>().await.ok();
            return Err(
                match said.as_ref().and_then(|said| said["message"].as_str()) {
                    Some(reason) => anyhow::Error::msg(reason.to_owned()).context(status),
                    None => status.into(),
                },
            );
        }

        let user: User = response.json().await?;

        Ok(AuthenticatedUser {
            login: user.login,
            avatar_url: user.avatar_url,
            name: user.name,
            email: user.email,
        })
    }

    /// Fetch repo-level metadata (currently just the caller's permissions
    /// and whether the repo is a fork). Used by the desktop to decide
    /// whether the authenticated user can merge a given PR.
    pub async fn get_repo(&self, owner: &str, repo: &str) -> Result<GitHubRepository> {
        let url = format!("{}/repos/{}/{}", self.base_url, owner, repo);
        let response = self.client.get(&url).send().await?;
        if !response.status().is_success() {
            bail!("Failed to get repo: {}", response.status());
        }
        Ok(response.json().await?)
    }

    /// Fetch CI checks for a branch ref, paginated and deduped by name.
    pub async fn list_checks_for_ref(
        &self,
        owner: &str,
        repo: &str,
        reference: &str,
    ) -> Result<Vec<CheckRun>> {
        #[derive(Deserialize)]
        struct CheckRunsResponse {
            total_count: usize,
            check_runs: Vec<CheckRun>,
        }

        let url = format!(
            "{}/repos/{}/{}/commits/{}/check-runs",
            self.base_url, owner, repo, reference
        );

        let mut page = 1;

        let response = self.fetch_check_runs(&url, page).await?;

        let result: CheckRunsResponse = response.json().await?;
        let total_count = result.total_count;
        let mut check_runs = result.check_runs;

        while check_runs.len() < total_count {
            page += 1;

            let response = self.fetch_check_runs(&url, page).await?;
            let result: CheckRunsResponse = response.json().await?;
            if result.check_runs.is_empty() {
                break;
            }

            check_runs.extend(result.check_runs);
        }

        Ok(dedupe_latest_by_name(check_runs))
    }

    /// Fetch the latest commit status of each context on a branch ref, as check
    /// runs. CI systems like Jenkins report through commit statuses instead.
    pub async fn list_commit_statuses_for_ref(
        &self,
        owner: &str,
        repo: &str,
        reference: &str,
    ) -> Result<Vec<CheckRun>> {
        #[derive(Deserialize)]
        struct CombinedStatusResponse {
            sha: String,
            total_count: usize,
            statuses: Vec<CommitStatus>,
        }

        let url = format!(
            "{}/repos/{}/{}/commits/{}/status",
            self.base_url, owner, repo, reference
        );

        let mut page = 1;

        let response = self.fetch_commit_statuses(&url, page).await?;

        let result: CombinedStatusResponse = response.json().await?;
        let sha = result.sha;
        let total_count = result.total_count;
        let mut statuses = result.statuses;

        while statuses.len() < total_count {
            page += 1;

            let response = self.fetch_commit_statuses(&url, page).await?;
            let result: CombinedStatusResponse = response.json().await?;
            if result.statuses.is_empty() {
                break;
            }

            statuses.extend(result.statuses);
        }

        Ok(statuses
            .into_iter()
            .map(|status| status.into_check_run(&sha))
            .collect())
    }

    /// Fetch every page of a GitHub list endpoint, 100 items per page,
    /// stopping at the first short page or after `max_pages` (a silent
    /// truncation bound for pathological list sizes; callers that must
    /// detect overflow pass one page beyond their limit and check the
    /// returned item count).
    async fn get_all_pages<T: serde::de::DeserializeOwned>(
        &self,
        url: &str,
        max_pages: usize,
    ) -> Result<Vec<T>> {
        let mut items = Vec::new();
        for page in 1..=max_pages {
            let response = self
                .client
                .get(url)
                .query(&[("per_page", "100"), ("page", &page.to_string())])
                .send()
                .await?;

            let response = ensure_success(response).await?;

            let page_items: Vec<T> = response.json().await?;
            let last_page = page_items.len() < 100;
            items.extend(page_items);
            if last_page {
                break;
            }
        }
        Ok(items)
    }

    /// Fetch the single page of the most recently updated closed pull
    /// requests — merged or not.
    ///
    /// This is the fate sweep for the review cache: everything that left the
    /// open listing since the last sync appears here, unless more than a
    /// page's worth of closed pull requests were updated in between — the
    /// leftovers then fall back to cache deletion, the pre-sweep behavior.
    pub async fn list_recently_closed_pulls(
        &self,
        owner: &str,
        repo: &str,
    ) -> Result<Vec<PullRequest>> {
        let url = format!(
            "{}/repos/{}/{}/pulls?state=closed&sort=updated&direction=desc",
            self.base_url, owner, repo
        );
        let response = self
            .client
            .get(&url)
            .query(&[("per_page", "100"), ("page", "1")])
            .send()
            .await?;
        let response = ensure_success(response).await?;
        let pulls: Vec<GitHubPullRequest> = response.json().await?;
        Ok(pulls.into_iter().map(Into::into).collect())
    }

    async fn fetch_check_runs(&self, url: &str, page: usize) -> Result<reqwest::Response> {
        let response = self
            .client
            .get(url)
            .query(&CheckRunsQuery {
                filter: "latest",
                per_page: 100,
                page,
            })
            .send()
            .await?;

        let response = ensure_success(response).await?;

        Ok(response)
    }

    /// The actual REST API call to fetch a page of the commit statuses.
    async fn fetch_commit_statuses(&self, url: &str, page: usize) -> Result<reqwest::Response> {
        let response = self
            .client
            .get(url)
            .query(&[("per_page", "100"), ("page", &page.to_string())])
            .send()
            .await?;

        let response = ensure_success(response).await?;

        Ok(response)
    }

    /// Fetch the list of the open PRs on a repo, most recently updated first.
    ///
    /// Pages are fetched in ascending creation-time order so offset
    /// pagination stays stable while the repository is active: updates never
    /// move a PR and new PRs only append. A close or reopen racing the scan
    /// can still shift a page boundary, duplicating a boundary PR (the
    /// freshest copy is kept) or omitting one (a later refresh restores it,
    /// though the review cache may briefly drop its row in between).
    pub async fn list_open_pulls(&self, owner: &str, repo: &str) -> Result<Vec<PullRequest>> {
        const MAX_PAGES: usize = 100;
        let url = format!(
            "{}/repos/{}/{}/pulls?state=open&sort=created&direction=asc",
            self.base_url, owner, repo
        );
        let pulls = self
            .get_all_pages::<GitHubPullRequest>(&url, MAX_PAGES + 1)
            .await?;
        // Every fetched page being full means the listing may extend past
        // what was fetched; a short final page is complete however far past
        // the nominal bound it runs.
        anyhow::ensure!(
            pulls.len() < (MAX_PAGES + 1) * 100,
            "Open pull request listing exceeded {MAX_PAGES} pages"
        );
        // Later duplicates overwrite earlier ones, keeping the freshest copy.
        let pulls: std::collections::BTreeMap<_, _> =
            pulls.into_iter().map(|pull| (pull.number, pull)).collect();
        let mut pulls = pulls.into_values().collect::<Vec<_>>();
        // RFC 3339 timestamps compare chronologically as strings; consumers
        // that pick one PR per branch rely on the freshest coming first.
        pulls.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
        Ok(pulls.into_iter().map(Into::into).collect())
    }

    pub async fn list_pulls_for_commit(
        &self,
        owner: &str,
        repo: &str,
        commit_sha: &str,
    ) -> Result<Vec<PullRequest>> {
        let url = format!(
            "{}/repos/{}/{}/commits/{}/pulls",
            self.base_url, owner, repo, commit_sha
        );

        let response = self
            .client
            .get(&url)
            .header(ACCEPT, "application/vnd.github.groot-preview+json")
            .query(&[("per_page", "100")])
            .send()
            .await?;

        let response = ensure_success(response).await?;

        let pulls: Vec<GitHubPullRequest> = response.json().await?;
        Ok(pulls.into_iter().map(Into::into).collect())
    }

    pub async fn create_pull_request(
        &self,
        params: &CreatePullRequestParams<'_>,
    ) -> Result<PullRequest> {
        #[derive(Serialize)]
        struct CreatePullRequestBody<'a> {
            title: &'a str,
            body: &'a str,
            head: &'a str,
            #[serde(skip_serializing_if = "Option::is_none")]
            head_repo: Option<&'a str>,
            base: &'a str,
            draft: bool,
        }

        let url = format!(
            "{}/repos/{}/{}/pulls",
            self.base_url, params.owner, params.repo
        );

        let body = CreatePullRequestBody {
            title: params.title,
            body: params.body,
            head: params.head,
            head_repo: params.head_repo,
            base: params.base,
            draft: params.draft,
        };

        let response = self.client.post(&url).json(&body).send().await?;
        use reqwest::StatusCode;
        let status = response.status();
        if !matches!(
            status,
            StatusCode::UNPROCESSABLE_ENTITY | StatusCode::FORBIDDEN | StatusCode::NOT_FOUND
        ) {
            let pr: GitHubPullRequest = ensure_success(response).await?.json().await?;
            return Ok(pr.into());
        }
        let said = match response.text().await {
            Ok(body) if !body.is_empty() => refusal_message(body),
            _ => status.to_string(),
        };
        let code = match status {
            StatusCode::UNPROCESSABLE_ENTITY => but_error::Code::PreconditionFailed,
            // GitHub answers 403 for a used up rate limit too.
            StatusCode::FORBIDDEN if said.contains("rate limit") => {
                but_error::Code::GitHubRateLimited
            }
            _ => but_error::Code::GitHubInsufficientPermissions,
        };
        let mut refused = format!("GitHub refused to create the pull request: {said}");
        // GitHub hides what the credentials can't use, so its answer names no reason.
        if status == StatusCode::NOT_FOUND {
            refused.push_str(&format!(
                ". Either {}/{} doesn't exist, or your GitHub account can't open pull requests in it.",
                params.owner, params.repo
            ));
        }
        Err(anyhow::Error::from(HttpStatusError { status })
            .context(but_error::Context::new(refused).with_code(code)))
    }

    /// PR's base-repo URL. `None` if GitHub omits it (deleted forks).
    pub async fn get_pull_request_base_repo_url(
        &self,
        owner: &str,
        repo: &str,
        pr_number: i64,
    ) -> Result<Option<String>> {
        #[derive(Debug, Deserialize)]
        struct BaseRepoResponse {
            base: Base,
        }
        #[derive(Debug, Deserialize)]
        struct Base {
            #[serde(default)]
            repo: Option<Repo>,
        }
        #[derive(Debug, Deserialize)]
        struct Repo {
            #[serde(default)]
            git_url: Option<String>,
            #[serde(default)]
            clone_url: Option<String>,
        }

        let url = format!(
            "{}/repos/{}/{}/pulls/{}",
            self.base_url, owner, repo, pr_number
        );
        let response = self.client.get(&url).send().await?;
        if !response.status().is_success() {
            bail!("Failed to get PR base repo: {}", response.status());
        }
        let body: BaseRepoResponse = response.json().await?;
        // git_url matches what TS's parseRemoteUrl sees for the
        // project's own base remote.
        Ok(body.base.repo.and_then(|r| r.git_url.or(r.clone_url)))
    }

    /// Fetch just the GitHub-computed merge status for a PR
    /// (`mergeable_state` and the comment count). These fields are
    /// expensive enough that GitHub recomputes them per call, so we
    /// expose them through a focused endpoint that the UI only
    /// subscribes to where it actually displays them.
    pub async fn get_pull_request_merge_status(
        &self,
        owner: &str,
        repo: &str,
        pr_number: i64,
    ) -> Result<PullRequestMergeStatus> {
        #[derive(Debug, Deserialize)]
        struct PrMergeStatusResponse {
            #[serde(default)]
            mergeable_state: Option<String>,
            #[serde(default)]
            comments: i64,
        }

        let url = format!(
            "{}/repos/{}/{}/pulls/{}",
            self.base_url, owner, repo, pr_number
        );
        let response = self.client.get(&url).send().await?;
        let response = ensure_success(response).await?;
        let body: PrMergeStatusResponse = response.json().await?;
        let is_mergeable = matches!(
            body.mergeable_state.as_deref(),
            Some("clean") | Some("unstable") | Some("has_hooks")
        );
        Ok(PullRequestMergeStatus {
            mergeable_state: body.mergeable_state,
            comments_count: body.comments,
            is_mergeable,
        })
    }

    pub async fn get_pull_request(
        &self,
        owner: &str,
        repo: &str,
        pr_number: i64,
    ) -> Result<PullRequest> {
        #[derive(Serialize)]
        struct Variables<'a> {
            owner: &'a str,
            repo: &'a str,
            number: i64,
        }
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Data {
            repository: Option<Repository>,
        }
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Repository {
            pull_request: Option<GraphQlPullRequest>,
        }

        let data: Data = self
            .graphql_query(
                GQL_GET_PR,
                &Variables {
                    owner,
                    repo,
                    number: pr_number,
                },
            )
            .await?;
        let Some(pr) = data
            .repository
            .and_then(|repository| repository.pull_request)
        else {
            bail!("GitHub GraphQL pull request {owner}/{repo}#{pr_number} not found");
        };
        Ok(pr.into())
    }

    /// List the top-level conversation (issue) comments on a pull request,
    /// oldest first. Paginated; review-thread (diff) comments are not included.
    pub async fn list_pull_request_comments(
        &self,
        owner: &str,
        repo: &str,
        pr_number: i64,
    ) -> Result<Vec<PullRequestComment>> {
        let url = format!(
            "{}/repos/{}/{}/issues/{}/comments",
            self.base_url, owner, repo, pr_number
        );

        Ok(self
            .get_all_pages::<GitHubIssueComment>(&url, 50)
            .await?
            .into_iter()
            .map(PullRequestComment::from)
            .collect())
    }

    /// List the reactions on a pull request's description, oldest first.
    pub async fn list_pull_request_reactions(
        &self,
        owner: &str,
        repo: &str,
        pr_number: i64,
    ) -> Result<Vec<Reaction>> {
        let url = format!(
            "{}/repos/{}/{}/issues/{}/reactions",
            self.base_url, owner, repo, pr_number
        );

        Ok(self
            .get_all_pages::<GitHubReactionApi>(&url, 10)
            .await?
            .into_iter()
            .map(Reaction::from)
            .collect())
    }

    /// List the submitted reviews on a pull request (approvals, change
    /// requests, review comments), oldest first, each with its reactions.
    ///
    /// GraphQL rather than REST: a review is only reactable through
    /// GraphQL, and `/pulls/{n}/reviews` reports neither its reactions nor
    /// the node id the reaction mutations address.
    pub async fn list_pull_request_reviews(
        &self,
        owner: &str,
        repo: &str,
        pr_number: i64,
    ) -> Result<Vec<PullRequestReview>> {
        Ok(self
            .list_pull_request_review_nodes(owner, repo, pr_number)
            .await?
            .into_iter()
            .filter_map(GraphQlReview::into_review)
            .collect())
    }

    async fn list_pull_request_review_nodes(
        &self,
        owner: &str,
        repo: &str,
        pr_number: i64,
    ) -> Result<Vec<GraphQlReview>> {
        #[derive(Serialize)]
        struct Variables<'a> {
            owner: &'a str,
            repo: &'a str,
            number: i64,
            cursor: Option<&'a str>,
        }

        #[derive(Deserialize)]
        struct QueryData {
            repository: Option<Repository>,
        }

        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Repository {
            pull_request: Option<GraphQlPullRequest>,
        }

        #[derive(Deserialize)]
        struct GraphQlPullRequest {
            reviews: GraphQlReviews,
        }

        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct GraphQlReviews {
            page_info: GraphQlPageInfo,
            nodes: Vec<GraphQlReview>,
        }

        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct GraphQlPageInfo {
            has_next_page: bool,
            end_cursor: Option<String>,
        }

        let mut reviews = Vec::new();
        let mut cursor: Option<String> = None;
        // As many pages as the REST listing fetched; the cap only stops a stuck cursor.
        const PAGE_CAP: usize = 50;
        for _ in 0..PAGE_CAP {
            let data: QueryData = self
                .graphql_query(
                    GQL_LIST_PR_REVIEWS,
                    &Variables {
                        owner,
                        repo,
                        number: pr_number,
                        cursor: cursor.as_deref(),
                    },
                )
                .await?;

            let Some(page) = data
                .repository
                .and_then(|repository| repository.pull_request)
                .map(|pull_request| pull_request.reviews)
            else {
                bail!("GitHub GraphQL pull request {owner}/{repo}#{pr_number} not found");
            };

            reviews.extend(page.nodes);
            match page.page_info.end_cursor {
                Some(next) if page.page_info.has_next_page => cursor = Some(next),
                _ => {
                    cursor = None;
                    break;
                }
            }
        }
        if cursor.is_some() {
            tracing::warn!(
                "{owner}/{repo}#{pr_number} has more than {} reviews; further pages were not fetched",
                PAGE_CAP * 100
            );
        }

        Ok(reviews)
    }

    /// List the diff-anchored review threads on a pull request, oldest
    /// first.
    ///
    /// GraphQL rather than REST: `/pulls/{n}/comments` reports neither the
    /// thread a comment belongs to nor whether that thread was resolved,
    /// and a resolved thread must not read as still waiting on a reply.
    pub async fn list_pull_request_review_threads(
        &self,
        owner: &str,
        repo: &str,
        pr_number: i64,
    ) -> Result<Vec<PullRequestReviewThread>> {
        #[derive(Serialize)]
        struct Variables<'a> {
            owner: &'a str,
            repo: &'a str,
            number: i64,
            cursor: Option<&'a str>,
        }

        #[derive(Deserialize)]
        struct QueryData {
            repository: Option<Repository>,
        }

        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Repository {
            pull_request: Option<GraphQlPullRequest>,
        }

        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct GraphQlPullRequest {
            review_threads: GraphQlReviewThreads,
        }

        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct GraphQlReviewThreads {
            page_info: GraphQlPageInfo,
            nodes: Vec<GraphQlReviewThread>,
        }

        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct GraphQlPageInfo {
            has_next_page: bool,
            end_cursor: Option<String>,
        }

        let mut threads = Vec::new();
        let mut cursor: Option<String> = None;
        // Five pages of a hundred threads is well past any reviewable pull
        // request; the cap only stops a stuck cursor from looping.
        const PAGE_CAP: usize = 5;
        for _ in 0..PAGE_CAP {
            let data: QueryData = self
                .graphql_query(
                    GQL_LIST_PR_REVIEW_THREADS,
                    &Variables {
                        owner,
                        repo,
                        number: pr_number,
                        cursor: cursor.as_deref(),
                    },
                )
                .await?;

            let Some(page) = data
                .repository
                .and_then(|repository| repository.pull_request)
                .map(|pull_request| pull_request.review_threads)
            else {
                bail!("GitHub GraphQL pull request {owner}/{repo}#{pr_number} not found");
            };

            threads.extend(page.nodes.into_iter().map(PullRequestReviewThread::from));
            match page.page_info.end_cursor {
                Some(next) if page.page_info.has_next_page => cursor = Some(next),
                _ => {
                    cursor = None;
                    break;
                }
            }
        }
        // Erroring here would take the whole tab down over the tail of a
        // monster review; the partial listing is still worth showing.
        if cursor.is_some() {
            tracing::warn!(
                "{owner}/{repo}#{pr_number} has more than {} review threads; further pages were not fetched",
                PAGE_CAP * 100
            );
        }

        Ok(threads)
    }

    /// Post a top-level conversation comment on a pull request.
    pub async fn create_pull_request_comment(
        &self,
        owner: &str,
        repo: &str,
        pr_number: i64,
        body: &str,
    ) -> Result<PullRequestComment> {
        #[derive(Serialize)]
        struct CommentBody<'a> {
            body: &'a str,
        }

        let url = format!(
            "{}/repos/{}/{}/issues/{}/comments",
            self.base_url, owner, repo, pr_number
        );

        let response = self
            .client
            .post(&url)
            .json(&CommentBody { body })
            .send()
            .await?;

        if !response.status().is_success() {
            bail!(
                "Failed to create pull request comment: {}",
                response_error(response).await
            );
        }

        let comment: GitHubIssueComment = response.json().await?;
        Ok(comment.into())
    }

    pub async fn update_pull_request(
        &self,
        params: &UpdatePullRequestParams<'_>,
    ) -> Result<PullRequest> {
        #[derive(Serialize)]
        struct UpdatePullRequestBody<'a> {
            #[serde(skip_serializing_if = "Option::is_none")]
            title: Option<&'a str>,
            #[serde(skip_serializing_if = "Option::is_none")]
            body: Option<&'a str>,
            #[serde(skip_serializing_if = "Option::is_none")]
            base: Option<&'a str>,
            #[serde(skip_serializing_if = "Option::is_none")]
            state: Option<&'a str>,
        }

        let url = format!(
            "{}/repos/{}/{}/pulls/{}",
            self.base_url, params.owner, params.repo, params.pr_number
        );

        let body = UpdatePullRequestBody {
            title: params.title,
            body: params.body,
            base: params.base,
            state: params.state,
        };

        let response = self.client.patch(&url).json(&body).send().await?;
        let pr: GitHubPullRequest = ensure_success(response).await?.json().await?;
        Ok(pr.into())
    }

    /// GitHub refuses to merge a stacked PR here and points to its asynchronous merge, so a
    /// stacked PR is merged that way instead.
    pub async fn merge_pull_request(&self, params: &MergePullRequestParams<'_>) -> Result<()> {
        #[derive(Serialize)]
        struct MergePullRequestBody<'a> {
            #[serde(skip_serializing_if = "Option::is_none")]
            commit_title: Option<&'a str>,
            #[serde(skip_serializing_if = "Option::is_none")]
            commit_message: Option<&'a str>,
            #[serde(skip_serializing_if = "Option::is_none")]
            merge_method: Option<&'a str>,
        }

        let url = format!(
            "{}/repos/{}/{}/pulls/{}/merge",
            self.base_url, params.owner, params.repo, params.pr_number
        );

        let merge_method = params.merge_method.as_ref().map(Into::into);

        let body = MergePullRequestBody {
            commit_title: params.commit_title,
            commit_message: params.commit_message,
            merge_method,
        };

        let response = self.client.put(&url).json(&body).send().await?;

        let status = response.status();
        if status.is_success() {
            return Ok(());
        }
        let reason = refusal_message(response.text().await.unwrap_or_default());
        if status == reqwest::StatusCode::FORBIDDEN
            && reason.contains("asynchronous merge endpoint")
        {
            return self.merge_pull_request_async(&url, &body).await;
        }
        let refused = format!("GitHub refused the merge ({status}): {reason}");
        // What GitHub answers when the pull request or repository doesn't allow it, rather
        // than a request of ours it couldn't read, as a 400 or 404 would say.
        use reqwest::StatusCode;
        match matches!(
            status,
            StatusCode::FORBIDDEN
                | StatusCode::METHOD_NOT_ALLOWED
                | StatusCode::CONFLICT
                | StatusCode::UNPROCESSABLE_ENTITY
        ) {
            true => bail!(
                but_error::Context::new(refused).with_code(but_error::Code::PreconditionFailed)
            ),
            false => bail!(refused),
        }
    }

    /// Merge a PR through GitHub's asynchronous merge at `{merge_url}-async`, and wait until
    /// it merges or joins the merge queue. For a stacked PR this merges the open PRs below it too.
    async fn merge_pull_request_async(&self, merge_url: &str, body: &impl Serialize) -> Result<()> {
        #[derive(Deserialize)]
        #[serde(rename_all = "lowercase")]
        enum Status {
            Pending,
            Merged,
            Enqueued,
            Failed,
        }
        #[derive(Deserialize)]
        struct Details {
            message: Option<String>,
            uuid: Option<String>,
        }
        #[derive(Deserialize)]
        struct AsyncMerge {
            status: Status,
            details: Details,
        }
        // The API version GitHub documents the endpoint under.
        const API_VERSION: &str = "2026-03-10";
        // GitHub says a merge can take a few minutes, so this waits five.
        const POLLS: u32 = 300;

        let url = format!("{merge_url}-async");
        let response = (self.client.put(&url))
            .header("X-GitHub-Api-Version", API_VERSION)
            .json(body)
            .send()
            .await?;
        let status = response.status();
        let body = response.text().await?;
        // A merge asked for while another is under way gets that one's id, to follow instead.
        if !status.is_success() && status != reqwest::StatusCode::CONFLICT {
            bail!(
                "GitHub refused the merge ({status}): {}",
                refusal_message(body)
            );
        }
        let mut merge: AsyncMerge = serde_json::from_str(&body)
            .with_context(|| format!("GitHub answered the merge ({status}) with {body}"))?;
        let uuid = merge.details.uuid.take();
        for _ in 0..POLLS {
            match merge.status {
                Status::Merged | Status::Enqueued => return Ok(()),
                Status::Failed => bail!(
                    "GitHub couldn't merge the pull request: {}",
                    merge.details.message.unwrap_or_default()
                ),
                Status::Pending => {}
            }
            let uuid = (uuid.as_deref()).context("GitHub accepted the merge without an id")?;
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            let response = (self.client.get(format!("{url}/{uuid}")))
                .header("X-GitHub-Api-Version", API_VERSION)
                .send()
                .await?;
            merge = ensure_success(response).await?.json().await?;
        }
        bail!("GitHub is still merging the pull request after five minutes; check it on GitHub")
    }

    pub async fn set_pull_request_draft_state(
        &self,
        params: &SetPullRequestDraftStateParams<'_>,
    ) -> Result<()> {
        if params.pr_number <= 0 {
            bail!("PR number must be greater than 0");
        }

        let pull_request_id = self
            .get_pull_request_node_id(params.owner, params.repo, params.pr_number)
            .await?;

        if params.draft {
            self.set_pull_request_to_draft(&pull_request_id).await
        } else {
            self.set_pull_request_to_ready_for_review(&pull_request_id)
                .await
        }
        .map_err(refused_change)
    }

    async fn set_pull_request_to_ready_for_review(
        &self,
        pull_request_id: &PullRequestNodeId,
    ) -> Result<()> {
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct Variables<'a> {
            pull_request_id: &'a PullRequestNodeId,
        }
        #[derive(Deserialize)]
        struct MutationData {
            #[serde(rename = "markPullRequestReadyForReview")]
            mark_pull_request_ready_for_review: MutationPayload,
        }

        #[derive(Deserialize)]
        struct MutationPayload {
            #[serde(rename = "pullRequest")]
            pull_request: GraphQlPullRequest,
        }

        #[derive(Deserialize)]
        struct GraphQlPullRequest {
            id: String,
        }

        let data: MutationData = self
            .graphql_query(GQL_SET_PR_READY_FOR_REVIEW, &Variables { pull_request_id })
            .await?;

        if data
            .mark_pull_request_ready_for_review
            .pull_request
            .id
            .is_empty()
        {
            bail!("GitHub GraphQL markPullRequestReadyForReview returned an empty pull request id");
        }

        Ok(())
    }

    async fn set_pull_request_to_draft(&self, pull_request_id: &PullRequestNodeId) -> Result<()> {
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct Variables<'a> {
            pull_request_id: &'a PullRequestNodeId,
        }

        #[derive(Deserialize)]
        struct MutationData {
            #[serde(rename = "convertPullRequestToDraft")]
            convert_pull_request_to_draft: MutationPayload,
        }

        #[derive(Deserialize)]
        struct MutationPayload {
            #[serde(rename = "pullRequest")]
            pull_request: GraphQlPullRequest,
        }

        #[derive(Deserialize)]
        struct GraphQlPullRequest {
            id: String,
        }

        let data: MutationData = self
            .graphql_query(GQL_SET_PR_DRAFT, &Variables { pull_request_id })
            .await?;

        if data
            .convert_pull_request_to_draft
            .pull_request
            .id
            .is_empty()
        {
            bail!("GitHub GraphQL convertPullRequestToDraft returned an empty pull request id");
        }

        Ok(())
    }

    /// Enable or disable a PR's auto-merge. Enabled without a merge method, it merges the way
    /// GitHub's merge box offers the viewer first, since GitHub on its own asks for a merge
    /// commit, which the repository may not allow.
    pub async fn set_pull_request_auto_merge(
        &self,
        params: &SetPullRequestAutoMergeParams<'_>,
    ) -> Result<()> {
        let pull_request_id = self
            .get_pull_request_node_id(params.owner, params.repo, params.pr_number)
            .await?;

        match &params.state {
            AutoMergeState::Disabled => {
                self.disable_auto_merge_pull_request(&pull_request_id).await
            }
            AutoMergeState::Enabled(method) => {
                let merge_method = match method {
                    Some(method) => method.into(),
                    None => {
                        self.viewer_default_merge_method(params.owner, params.repo)
                            .await?
                    }
                };
                self.enable_auto_merge_pull_request(&pull_request_id, merge_method)
                    .await
            }
        }
        .map_err(refused_change)
    }

    /// The merge method GitHub's merge box offers the viewer first in `owner/repo`: the one
    /// they last used, else one the repository allows.
    async fn viewer_default_merge_method(
        &self,
        owner: &str,
        repo: &str,
    ) -> Result<GraphQlMergeMethod> {
        #[derive(Serialize)]
        struct Variables<'a> {
            owner: &'a str,
            repo: &'a str,
        }

        #[derive(Deserialize)]
        struct QueryData {
            repository: Repository,
        }

        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Repository {
            viewer_default_merge_method: GraphQlMergeMethod,
        }

        let data: QueryData = self
            .graphql_query(
                GQL_GET_VIEWER_DEFAULT_MERGE_METHOD,
                &Variables { owner, repo },
            )
            .await?;
        Ok(data.repository.viewer_default_merge_method)
    }

    async fn enable_auto_merge_pull_request(
        &self,
        pull_request_id: &PullRequestNodeId,
        merge_method: GraphQlMergeMethod,
    ) -> Result<()> {
        #[derive(Deserialize)]
        struct MutationPayload {
            #[serde(rename = "pullRequest")]
            pull_request: GraphQlPullRequest,
        }

        #[derive(Deserialize)]
        struct GraphQlPullRequest {
            id: String,
        }
        #[derive(Serialize)]
        struct Variables<'a> {
            input: EnablePullRequestAutoMergeInput<'a>,
        }

        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct EnablePullRequestAutoMergeInput<'a> {
            pull_request_id: &'a PullRequestNodeId,
            merge_method: GraphQlMergeMethod,
        }

        #[derive(Deserialize)]
        struct MutationData {
            #[serde(rename = "enablePullRequestAutoMerge")]
            enable_pull_request_auto_merge: MutationPayload,
        }

        let data: MutationData = self
            .graphql_query(
                GQL_ENABLE_PR_AUTO_MERGE,
                &Variables {
                    input: EnablePullRequestAutoMergeInput {
                        pull_request_id,
                        merge_method,
                    },
                },
            )
            .await?;

        if data
            .enable_pull_request_auto_merge
            .pull_request
            .id
            .is_empty()
        {
            bail!("GitHub GraphQL enablePullRequestAutoMerge returned an empty pull request id");
        }

        Ok(())
    }

    async fn disable_auto_merge_pull_request(
        &self,
        pull_request_id: &PullRequestNodeId,
    ) -> Result<()> {
        #[derive(Deserialize)]
        struct MutationPayload {
            #[serde(rename = "pullRequest")]
            pull_request: GraphQlPullRequest,
        }

        #[derive(Deserialize)]
        struct GraphQlPullRequest {
            id: String,
        }

        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct Variables<'a> {
            pull_request_id: &'a PullRequestNodeId,
        }

        #[derive(Deserialize)]
        struct MutationData {
            #[serde(rename = "disablePullRequestAutoMerge")]
            disable_pull_request_auto_merge: MutationPayload,
        }

        let data: MutationData = self
            .graphql_query(GQL_DISABLE_PR_AUTO_MERGE, &Variables { pull_request_id })
            .await?;

        if data
            .disable_pull_request_auto_merge
            .pull_request
            .id
            .is_empty()
        {
            bail!("GitHub GraphQL disablePullRequestAutoMerge returned an empty pull request id");
        }

        Ok(())
    }

    async fn get_pull_request_node_id(
        &self,
        owner: &str,
        repo: &str,
        pr_number: i64,
    ) -> Result<PullRequestNodeId> {
        #[derive(Serialize)]
        struct Variables<'a> {
            owner: &'a str,
            repo: &'a str,
            number: i64,
        }

        #[derive(Deserialize)]
        struct QueryData {
            repository: Option<Repository>,
        }

        #[derive(Deserialize)]
        struct Repository {
            #[serde(rename = "pullRequest")]
            pull_request: Option<GraphQlPullRequest>,
        }

        #[derive(Deserialize)]
        struct GraphQlPullRequest {
            id: String,
        }

        let data: QueryData = self
            .graphql_query(
                GQL_GET_PR_NODE_ID,
                &Variables {
                    owner,
                    repo,
                    number: pr_number,
                },
            )
            .await?;

        let Some(repository) = data.repository else {
            bail!("GitHub GraphQL repository not found for {owner}/{repo}");
        };

        let Some(pull_request) = repository.pull_request else {
            bail!("GitHub GraphQL pull request #{pr_number} not found for {owner}/{repo}",);
        };

        if pull_request.id.is_empty() {
            bail!(
                "GitHub GraphQL pull request #{pr_number} in {owner}/{repo} returned an empty node id",
            );
        }

        Ok(PullRequestNodeId::from_string(pull_request.id))
    }

    async fn graphql_query<T, V>(&self, query: &str, variables: &V) -> Result<T>
    where
        T: for<'de> Deserialize<'de>,
        V: Serialize,
    {
        #[derive(Serialize)]
        struct GraphQlRequest<'a, V> {
            query: &'a str,
            variables: &'a V,
        }

        let url = graphql_endpoint_from_base_url(&self.base_url);

        let response = self
            .client
            .post(&url)
            .json(&GraphQlRequest { query, variables })
            .send()
            .await?;

        let status = response.status();
        if !status.is_success() {
            let body = response.text().await.unwrap_or_default();
            // The same typed error the REST path returns, so token expiry and
            // OAuth restrictions classify identically for GraphQL endpoints.
            return Err(anyhow::Error::from(HttpStatusError { status }).context(body));
        }

        decode_graphql_response(&response.bytes().await?)
    }
}

/// `data` is typed only once `errors` has been ruled out. GitHub reports a
/// refused mutation as a null field *inside* `data` alongside `errors`, so
/// typing the two together fails on that null and loses the message saying
/// why it was refused.
fn decode_graphql_response<T>(body: &[u8]) -> Result<T>
where
    T: for<'de> Deserialize<'de>,
{
    #[derive(Deserialize)]
    struct GraphQlError {
        message: String,
        /// Set on what GitHub ran and turned down; a query it couldn't validate has none.
        #[serde(rename = "type")]
        kind: Option<String>,
    }

    #[derive(Deserialize)]
    struct GraphQlResponse {
        data: Option<serde_json::Value>,
        errors: Option<Vec<GraphQlError>>,
    }

    let payload: GraphQlResponse = serde_json::from_slice(body)?;

    if let Some(errors) = payload.errors {
        let refused = (errors.iter())
            .all(|error| matches!(error.kind.as_deref(), Some("UNPROCESSABLE" | "FORBIDDEN")));
        let messages = errors
            .into_iter()
            .map(|error| error.message)
            .collect::<Vec<_>>()
            .join("; ");
        return Err(GraphQlErrors { messages, refused }.into());
    }

    let Some(data) = payload.data else {
        bail!("GitHub GraphQL response did not include data");
    };

    Ok(serde_json::from_value(data)?)
}

pub struct PullRequestNodeId {
    id: String,
}

impl PullRequestNodeId {
    pub fn from_string(value: String) -> Self {
        PullRequestNodeId { id: value }
    }
}

impl Serialize for PullRequestNodeId {
    fn serialize<S>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        self.id.serialize(serializer)
    }
}

pub struct CreatePullRequestParams<'a> {
    pub title: &'a str,
    pub body: &'a str,
    pub head: &'a str,
    pub head_repo: Option<&'a str>,
    pub base: &'a str,
    pub draft: bool,
    pub owner: &'a str,
    pub repo: &'a str,
}

pub struct UpdatePullRequestParams<'a> {
    pub owner: &'a str,
    pub repo: &'a str,
    pub pr_number: i64,
    pub title: Option<&'a str>,
    pub body: Option<&'a str>,
    pub base: Option<&'a str>,
    pub state: Option<&'a str>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum MergeMethod {
    #[default]
    Merge,
    Squash,
    Rebase,
}

impl From<&MergeMethod> for &str {
    fn from(val: &MergeMethod) -> Self {
        match val {
            MergeMethod::Merge => "merge",
            MergeMethod::Rebase => "rebase",
            MergeMethod::Squash => "squash",
        }
    }
}

#[derive(Debug, Clone)]
pub struct MergePullRequestParams<'a> {
    pub owner: &'a str,
    pub repo: &'a str,
    pub pr_number: i64,
    pub commit_title: Option<&'a str>,
    pub commit_message: Option<&'a str>,
    pub merge_method: Option<MergeMethod>,
}

#[derive(Debug, Clone)]
pub struct SetPullRequestDraftStateParams<'a> {
    pub owner: &'a str,
    pub repo: &'a str,
    pub pr_number: i64,
    pub draft: bool,
}

#[derive(Debug, Clone)]
pub enum AutoMergeState {
    Disabled,
    /// Merging by this method, or with `None` as GitHub's merge box offers the viewer first.
    Enabled(Option<MergeMethod>),
}

#[derive(Debug, Clone)]
pub struct SetPullRequestAutoMergeParams<'a> {
    pub owner: &'a str,
    pub repo: &'a str,
    pub pr_number: i64,
    pub state: AutoMergeState,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
enum GraphQlMergeMethod {
    Merge,
    Squash,
    Rebase,
}

impl From<&MergeMethod> for GraphQlMergeMethod {
    fn from(value: &MergeMethod) -> Self {
        match value {
            MergeMethod::Merge => GraphQlMergeMethod::Merge,
            MergeMethod::Squash => GraphQlMergeMethod::Squash,
            MergeMethod::Rebase => GraphQlMergeMethod::Rebase,
        }
    }
}

fn graphql_endpoint_from_base_url(base_url: &str) -> String {
    let base_url = base_url.trim_end_matches('/');

    if let Some(base) = base_url.strip_suffix("/api/v3") {
        return format!("{base}/api/graphql");
    }

    if base_url == GITHUB_API_BASE_URL {
        return format!("{base_url}/graphql");
    }

    if base_url.ends_with("/graphql") || base_url.ends_with("/api/graphql") {
        return base_url.to_string();
    }

    format!("{base_url}/graphql")
}

#[derive(Debug, Serialize)]
pub struct AuthenticatedUser {
    pub login: String,
    pub avatar_url: Option<String>,
    pub name: Option<String>,
    pub email: Option<String>,
}

/// Subset of GitHub's repo response we care about. The `permissions`
/// field is only populated when the caller is authenticated.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GitHubRepository {
    #[serde(default)]
    pub permissions: Option<GitHubRepoPermissions>,
    #[serde(default)]
    pub fork: bool,
    /// Whether the repository is private. Absent from the response only for
    /// callers that cannot see the repo at all, which fail earlier.
    #[serde(default)]
    pub private: bool,
    #[serde(default)]
    pub delete_branch_on_merge: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GitHubRepoPermissions {
    #[serde(default)]
    pub admin: bool,
    #[serde(default)]
    pub maintain: bool,
    #[serde(default)]
    pub push: bool,
    #[serde(default)]
    pub triage: bool,
    #[serde(default)]
    pub pull: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CheckRun {
    pub id: i64,
    pub name: String,
    pub status: String,
    #[serde(default)]
    pub conclusion: Option<String>,
    #[serde(default)]
    pub html_url: Option<String>,
    #[serde(default)]
    pub head_sha: Option<String>,
    #[serde(default)]
    pub started_at: Option<String>,
    #[serde(default)]
    pub completed_at: Option<String>,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub details_url: Option<String>,
}

/// A status reported through GitHub's legacy commit statuses API.
#[derive(Deserialize)]
struct CommitStatus {
    id: i64,
    state: String,
    context: String,
    #[serde(default)]
    target_url: Option<String>,
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    created_at: Option<String>,
    #[serde(default)]
    updated_at: Option<String>,
}

impl CommitStatus {
    fn into_check_run(self, sha: &str) -> CheckRun {
        // Check runs have no `error` conclusion; GitHub treats it as a failure too.
        let (status, conclusion) = match self.state.as_str() {
            "pending" => ("in_progress", None),
            "success" => ("completed", Some("success")),
            "failure" | "error" => ("completed", Some("failure")),
            _ => ("unknown", None),
        };
        CheckRun {
            id: self.id,
            name: self.context,
            status: status.to_owned(),
            conclusion: conclusion.map(String::from),
            completed_at: conclusion.and(self.updated_at),
            html_url: self.target_url.clone(),
            head_sha: Some(sha.to_owned()),
            started_at: self.created_at,
            url: self.url,
            details_url: self.target_url,
        }
    }
}

/// GitHub returns check runs from every suite attached to a commit —
/// including superseded suites from force-push-cancelled runs — so an
/// orphaned `failure` (e.g. an aggregator that detects its deps got
/// cancelled) or a `cancelled` run can contaminate the rolled-up
/// status. `?filter=latest` does not help.
///
/// Drop `cancelled` runs (a transitional state, not a CI signal — and
/// the only thing left of a superseded run whose job name changed in
/// the next run, e.g. via matrix-shape changes), then keep the latest
/// `started_at` per remaining name; `None` is treated as oldest, ties
/// go to the later iteration.
fn dedupe_latest_by_name(runs: Vec<CheckRun>) -> Vec<CheckRun> {
    use std::collections::HashMap;
    // Preserve first-occurrence order so the result is deterministic
    // (HashMap iteration order is randomized) and matches GitHub's API
    // order — downstream consumers (UI ordering, cache payloads) would
    // otherwise churn between calls even when the checks are unchanged.
    let mut order: Vec<String> = Vec::new();
    let mut latest: HashMap<String, CheckRun> = HashMap::with_capacity(runs.len());
    for run in runs {
        if run.conclusion.as_deref() == Some("cancelled") {
            continue;
        }
        match latest.get_mut(&run.name) {
            Some(existing) => {
                if run.started_at >= existing.started_at {
                    *existing = run;
                }
            }
            None => {
                order.push(run.name.clone());
                latest.insert(run.name.clone(), run);
            }
        }
    }
    order
        .into_iter()
        .filter_map(|name| latest.remove(&name))
        .collect()
}

#[derive(Debug, Serialize)]
pub struct GitHubUser {
    pub id: i64,
    pub login: String,
    pub name: Option<String>,
    pub email: Option<String>,
    pub avatar_url: Option<String>,
    pub is_bot: bool,
}

#[derive(Debug, Deserialize)]
struct GitHubApiUser {
    id: i64,
    login: String,
    name: Option<String>,
    email: Option<String>,
    avatar_url: Option<String>,
    #[serde(rename = "type")]
    user_type: Option<String>,
}

impl From<GitHubApiUser> for GitHubUser {
    fn from(user: GitHubApiUser) -> Self {
        GitHubUser {
            id: user.id,
            login: user.login,
            name: user.name,
            email: user.email,
            avatar_url: user.avatar_url,
            // The REST api spells the type `Bot`; compare loosely so a casing
            // drift can never silently unmark every bot again.
            is_bot: user
                .user_type
                .map(|user_type| user_type.eq_ignore_ascii_case("bot"))
                .unwrap_or(false),
        }
    }
}

#[derive(Debug, Serialize)]
pub struct GitHubPrLabel {
    pub id: i64,
    pub name: String,
    pub description: Option<String>,
    pub color: Option<String>,
}

/// Focused subset of GitHub's PR-get response covering only the
/// runtime-computed merge status. Kept separate from the full
/// `PullRequest` so consumers that need just this signal don't pull
/// in the rest.
#[derive(Debug, Clone, Serialize)]
pub struct PullRequestMergeStatus {
    /// GitHub's merge-state computation result. Returned strings
    /// include `clean`, `dirty`, `unknown`, `blocked`, `behind`,
    /// `unstable`, `has_hooks`, `draft`. `None` when GitHub hasn't
    /// computed yet.
    pub mergeable_state: Option<String>,
    pub comments_count: i64,
    /// Whether GitHub considers the PR mergeable. True for `clean`,
    /// `unstable` (failing CI but no conflicts), and `has_hooks`.
    pub is_mergeable: bool,
}

#[derive(Debug, Serialize)]
pub struct PullRequest {
    pub html_url: String,
    pub number: i64,
    pub title: String,
    pub body: Option<String>,
    pub author: Option<GitHubUser>,
    pub labels: Vec<GitHubPrLabel>,
    pub draft: bool,
    pub source_branch: String,
    pub target_branch: String,
    pub sha: String,
    pub integration_commit_shas: Vec<String>,
    pub created_at: Option<String>,
    pub modified_at: Option<String>,
    pub merged_at: Option<String>,
    pub closed_at: Option<String>,
    pub repository_ssh_url: Option<String>,
    pub repository_https_url: Option<String>,
    pub repo_owner: Option<String>,
    pub head_repo_is_fork: bool,
    pub requested_reviewers: Vec<GitHubUser>,
    pub auto_merge_enabled: bool,
}

#[derive(Debug, Serialize)]
pub struct PullRequestComment {
    pub id: i64,
    pub body: String,
    pub author: Option<GitHubUser>,
    pub created_at: Option<String>,
    pub modified_at: Option<String>,
    pub html_url: String,
    pub reactions: CommentReactions,
}

/// One reaction from the reactions endpoints. `content` is GitHub's raw
/// kind string (`+1`, `laugh`, `heart`, …); `id` addresses deletion.
#[derive(Debug, Serialize)]
pub struct Reaction {
    pub id: i64,
    pub content: String,
    pub user: Option<GitHubUser>,
}

#[derive(Debug, Deserialize)]
struct GitHubReactionApi {
    id: i64,
    content: String,
    user: Option<GitHubApiUser>,
}

impl From<GitHubReactionApi> for Reaction {
    fn from(reaction: GitHubReactionApi) -> Self {
        Reaction {
            id: reaction.id,
            content: reaction.content,
            user: reaction.user.map(Into::into),
        }
    }
}

/// Reaction counts on a comment, straight from the `reactions` summary
/// GitHub embeds in issue-comment responses.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct CommentReactions {
    #[serde(rename = "+1", default)]
    pub plus_one: i64,
    #[serde(rename = "-1", default)]
    pub minus_one: i64,
    #[serde(default)]
    pub laugh: i64,
    #[serde(default)]
    pub confused: i64,
    #[serde(default)]
    pub heart: i64,
    #[serde(default)]
    pub hooray: i64,
    #[serde(default)]
    pub rocket: i64,
    #[serde(default)]
    pub eyes: i64,
}

#[derive(Debug, Serialize)]
pub struct PullRequestReview {
    pub id: i64,
    pub author: Option<GitHubUser>,
    /// GitHub state string: `APPROVED`, `CHANGES_REQUESTED`, `COMMENTED`,
    /// `DISMISSED`, or `PENDING` (the caller's own unsubmitted draft).
    pub state: String,
    pub body: Option<String>,
    pub submitted_at: Option<String>,
    pub html_url: String,
    pub reactions: Vec<Reaction>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GraphQlReview {
    id: String,
    database_id: Option<i64>,
    author: Option<GraphQlActor>,
    state: String,
    body: String,
    submitted_at: Option<String>,
    url: String,
    reactions: GraphQlReactions,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GraphQlReactions {
    page_info: GraphQlReactionsPageInfo,
    nodes: Vec<GraphQlReaction>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GraphQlReactionsPageInfo {
    has_next_page: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GraphQlReaction {
    database_id: Option<i64>,
    content: String,
    user: Option<GraphQlActor>,
}

/// GraphQL's `ReactionContent` enum against the REST kind strings the rest
/// of the crate speaks, so both APIs report one vocabulary.
const REACTION_CONTENTS: [(&str, &str); 8] = [
    ("THUMBS_UP", "+1"),
    ("THUMBS_DOWN", "-1"),
    ("LAUGH", "laugh"),
    ("HOORAY", "hooray"),
    ("CONFUSED", "confused"),
    ("HEART", "heart"),
    ("ROCKET", "rocket"),
    ("EYES", "eyes"),
];

fn rest_reaction_kind(content: String) -> String {
    REACTION_CONTENTS
        .iter()
        .find(|(graphql, _)| *graphql == content)
        .map_or(content, |(_, rest)| (*rest).to_owned())
}

impl GraphQlReaction {
    /// `None` without a database id, which is what callers hold; a made-up 0 would collide.
    fn into_reaction(self) -> Option<Reaction> {
        let Some(id) = self.database_id else {
            tracing::warn!("a reaction without a database id was skipped");
            return None;
        };
        Some(Reaction {
            id,
            content: rest_reaction_kind(self.content),
            user: self.user.map(Into::into),
        })
    }
}

impl GraphQlReview {
    /// `None` without a database id, which is what callers hold; a made-up 0 would collide.
    fn into_review(self) -> Option<PullRequestReview> {
        let Some(id) = self.database_id else {
            tracing::warn!("review {} has no database id; skipped", self.id);
            return None;
        };
        if self.reactions.page_info.has_next_page {
            tracing::warn!(
                "review {} has more than 100 reactions; later ones were not fetched",
                self.id
            );
        }
        Some(PullRequestReview {
            id,
            author: self.author.map(Into::into),
            state: self.state,
            body: Some(self.body),
            submitted_at: self.submitted_at,
            html_url: self.url,
            reactions: self
                .reactions
                .nodes
                .into_iter()
                .filter_map(GraphQlReaction::into_reaction)
                .collect(),
        })
    }
}

/// One diff-anchored conversation on a pull request: where in the diff it
/// hangs, whether it has been resolved, and the comments left in it.
#[derive(Debug, Serialize)]
pub struct PullRequestReviewThread {
    /// The forge's thread identifier, opaque and only meaningful to it.
    pub id: String,
    pub is_resolved: bool,
    /// Whether the diff the thread was left on has since changed.
    pub is_outdated: bool,
    pub path: String,
    /// The line in the current diff. `None` once the thread is outdated,
    /// where `original_line` still says where it was left.
    pub line: Option<i64>,
    /// The first line of a multi-line thread; equals `line` for a single one.
    pub start_line: Option<i64>,
    pub original_line: Option<i64>,
    /// GitHub side string: `LEFT` (the pre-image) or `RIGHT`.
    pub diff_side: String,
    pub comments: Vec<PullRequestReviewThreadComment>,
}

#[derive(Debug, Serialize)]
pub struct PullRequestReviewThreadComment {
    pub id: i64,
    pub body: String,
    pub author: Option<GitHubUser>,
    pub created_at: Option<String>,
    pub modified_at: Option<String>,
    pub html_url: String,
    /// The diff the comment was anchored to, as a unified hunk.
    pub diff_hunk: Option<String>,
    /// The review submission this comment was posted under, when it was
    /// part of one rather than left on its own.
    pub review_id: Option<i64>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GraphQlReviewThread {
    id: String,
    is_resolved: bool,
    is_outdated: bool,
    path: String,
    line: Option<i64>,
    start_line: Option<i64>,
    original_line: Option<i64>,
    diff_side: String,
    comments: GraphQlReviewThreadComments,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GraphQlReviewThreadComments {
    page_info: GraphQlThreadCommentsPageInfo,
    nodes: Vec<GraphQlReviewThreadComment>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GraphQlThreadCommentsPageInfo {
    has_next_page: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GraphQlReviewThreadComment {
    database_id: Option<i64>,
    body: Option<String>,
    created_at: Option<String>,
    last_edited_at: Option<String>,
    url: String,
    diff_hunk: Option<String>,
    pull_request_review: Option<GraphQlReviewRef>,
    author: Option<GraphQlActor>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GraphQlReviewRef {
    database_id: Option<i64>,
}

/// A comment author as GraphQL reports it. `database_id` and `name` come
/// from inline fragments, so both are absent for actor kinds the query does
/// not name; `__typename` is what says whether the author is a bot.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GraphQlActor {
    #[serde(rename = "__typename")]
    typename: String,
    login: String,
    avatar_url: Option<String>,
    database_id: Option<i64>,
    name: Option<String>,
}

impl From<GraphQlActor> for GitHubUser {
    fn from(actor: GraphQlActor) -> Self {
        GitHubUser {
            // Actor kinds outside the query's fragments have no database id;
            // nothing addresses a comment author by it, so zero stands in.
            id: actor.database_id.unwrap_or_default(),
            login: actor.login,
            name: actor.name,
            // GraphQL actors carry no email.
            email: None,
            avatar_url: actor.avatar_url,
            is_bot: actor.typename == "Bot",
        }
    }
}

impl From<GraphQlReviewThread> for PullRequestReviewThread {
    fn from(thread: GraphQlReviewThread) -> Self {
        // The comment page is not paginated further; past GraphQL's per-page
        // max the tail is cut, and a silent cut would also swallow a mention.
        if thread.comments.page_info.has_next_page {
            tracing::warn!(
                "review thread {} on {} has more than 100 comments; later ones were not fetched",
                thread.id,
                thread.path
            );
        }
        PullRequestReviewThread {
            id: thread.id,
            is_resolved: thread.is_resolved,
            is_outdated: thread.is_outdated,
            path: thread.path,
            line: thread.line,
            start_line: thread.start_line,
            original_line: thread.original_line,
            diff_side: thread.diff_side,
            comments: thread
                .comments
                .nodes
                .into_iter()
                .map(PullRequestReviewThreadComment::from)
                .collect(),
        }
    }
}

impl From<GraphQlReviewThreadComment> for PullRequestReviewThreadComment {
    fn from(comment: GraphQlReviewThreadComment) -> Self {
        PullRequestReviewThreadComment {
            id: comment.database_id.unwrap_or_default(),
            body: comment.body.unwrap_or_default(),
            author: comment.author.map(Into::into),
            created_at: comment.created_at,
            modified_at: comment.last_edited_at,
            html_url: comment.url,
            diff_hunk: comment.diff_hunk,
            review_id: comment
                .pull_request_review
                .and_then(|review| review.database_id),
        }
    }
}

#[derive(Debug, Deserialize)]
struct GitHubIssueComment {
    id: i64,
    body: Option<String>,
    user: Option<GitHubApiUser>,
    created_at: Option<String>,
    updated_at: Option<String>,
    html_url: String,
    #[serde(default)]
    reactions: Option<CommentReactions>,
}

impl From<GitHubIssueComment> for PullRequestComment {
    fn from(comment: GitHubIssueComment) -> Self {
        PullRequestComment {
            id: comment.id,
            body: comment.body.unwrap_or_default(),
            author: comment.user.map(Into::into),
            created_at: comment.created_at,
            modified_at: comment.updated_at,
            html_url: comment.html_url,
            reactions: comment.reactions.unwrap_or_default(),
        }
    }
}

/// A requested reviewer; a team carries no login, so unlike an actor every
/// field is optional and login-less reviewers are dropped.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GraphQlRequestedReviewer {
    #[serde(rename = "__typename")]
    typename: Option<String>,
    login: Option<String>,
    avatar_url: Option<String>,
    database_id: Option<i64>,
    name: Option<String>,
}

impl GraphQlRequestedReviewer {
    /// The reviewer as a user; a team has no login and is dropped.
    fn into_user(self) -> Option<GitHubUser> {
        Some(GitHubUser {
            id: self.database_id.unwrap_or_default(),
            login: self.login?,
            name: self.name,
            email: None,
            avatar_url: self.avatar_url,
            is_bot: self.typename.as_deref() == Some("Bot"),
        })
    }
}

#[derive(Debug, Deserialize)]
struct GitHubPrLabelApi {
    id: i64,
    name: String,
    description: Option<String>,
    color: Option<String>,
}

impl From<GitHubPrLabelApi> for GitHubPrLabel {
    fn from(label: GitHubPrLabelApi) -> Self {
        GitHubPrLabel {
            id: label.id,
            name: label.name,
            description: label.description,
            color: label.color,
        }
    }
}

#[derive(Debug, Deserialize)]
struct GitHubBranch {
    #[serde(rename = "ref")]
    ref_: String,
    sha: String,
    repo: Option<GitHubRepo>,
}

#[derive(Debug, Deserialize)]
struct GitHubRepo {
    ssh_url: Option<String>,
    clone_url: Option<String>,
    owner: Option<GitHubApiUser>,
    #[serde(default)]
    fork: bool,
}

#[derive(Debug, Deserialize)]
struct GitHubPullRequest {
    html_url: String,
    number: i64,
    title: String,
    body: Option<String>,
    user: Option<GitHubApiUser>,
    labels: Vec<GitHubPrLabelApi>,
    draft: bool,
    merge_commit_sha: Option<String>,
    head: GitHubBranch,
    base: GitHubBranch,
    created_at: Option<String>,
    updated_at: Option<String>,
    merged_at: Option<String>,
    closed_at: Option<String>,
    requested_reviewers: Vec<GitHubApiUser>,
    #[serde(default)]
    auto_merge: Option<serde_json::Value>,
}

impl From<GitHubPullRequest> for PullRequest {
    fn from(pr: GitHubPullRequest) -> Self {
        let author = pr.user.map(Into::into);

        let labels = pr.labels.into_iter().map(GitHubPrLabel::from).collect();

        let requested_reviewers = pr.requested_reviewers.into_iter().map(Into::into).collect();
        // Only use the merge_commit_sha if the PR has been merged
        // in order to avoid setting the test merge commit.
        let integration_commit_shas = if pr.merged_at.is_some() {
            pr.merge_commit_sha.into_iter().collect()
        } else {
            vec![]
        };
        PullRequest {
            html_url: pr.html_url,
            number: pr.number,
            title: pr.title,
            body: pr.body,
            author,
            labels,
            draft: pr.draft,
            source_branch: pr.head.ref_,
            target_branch: pr.base.ref_,
            sha: pr.head.sha,
            integration_commit_shas,
            created_at: pr.created_at,
            modified_at: pr.updated_at,
            merged_at: pr.merged_at,
            closed_at: pr.closed_at,
            repository_ssh_url: pr.head.repo.as_ref().and_then(|r| r.ssh_url.clone()),
            repository_https_url: pr.head.repo.as_ref().and_then(|r| r.clone_url.clone()),
            repo_owner: pr
                .head
                .repo
                .as_ref()
                .and_then(|r| r.owner.as_ref().map(|o| o.login.clone())),
            head_repo_is_fork: pr.head.repo.as_ref().map(|r| r.fork).unwrap_or(false),
            requested_reviewers,
            auto_merge_enabled: pr.auto_merge.is_some(),
        }
    }
}

/// The single-review fetch's shape; see `GQL_GET_PR`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GraphQlPullRequest {
    url: String,
    number: i64,
    title: String,
    body: String,
    is_draft: bool,
    head_ref_name: String,
    base_ref_name: String,
    head_ref_oid: String,
    created_at: Option<String>,
    updated_at: Option<String>,
    merged_at: Option<String>,
    closed_at: Option<String>,
    merge_commit: Option<GraphQlCommitRef>,
    author: Option<GraphQlActor>,
    labels: GraphQlNodes<GraphQlLabel>,
    head_repository: Option<GraphQlRepository>,
    review_requests: GraphQlNodes<GraphQlReviewRequest>,
    auto_merge_request: Option<serde_json::Value>,
}

#[derive(Debug, Deserialize)]
struct GraphQlNodes<T> {
    nodes: Vec<T>,
}

#[derive(Debug, Deserialize)]
struct GraphQlCommitRef {
    oid: String,
}

#[derive(Debug, Deserialize)]
struct GraphQlLabel {
    name: String,
    color: Option<String>,
    description: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GraphQlRepository {
    ssh_url: Option<String>,
    url: Option<String>,
    is_fork: bool,
    owner: Option<GraphQlRepositoryOwner>,
}

#[derive(Debug, Deserialize)]
struct GraphQlRepositoryOwner {
    login: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GraphQlReviewRequest {
    requested_reviewer: Option<GraphQlRequestedReviewer>,
}

impl From<GraphQlPullRequest> for PullRequest {
    fn from(pr: GraphQlPullRequest) -> Self {
        let repo = pr.head_repository.as_ref();
        PullRequest {
            html_url: pr.url,
            number: pr.number,
            title: pr.title,
            // REST reports a missing description as null; GraphQL as "".
            body: Some(pr.body).filter(|body| !body.is_empty()),
            author: pr.author.map(Into::into),
            labels: pr
                .labels
                .nodes
                .into_iter()
                .map(|label| GitHubPrLabel {
                    // GraphQL labels carry no numeric id, and nothing reads it.
                    id: 0,
                    name: label.name,
                    description: label.description,
                    color: label.color,
                })
                .collect(),
            draft: pr.is_draft,
            source_branch: pr.head_ref_name,
            target_branch: pr.base_ref_name,
            sha: pr.head_ref_oid,
            // Only a merged pull request's merge commit counts, never the
            // test merge GitHub keeps for an open one.
            integration_commit_shas: if pr.merged_at.is_some() {
                pr.merge_commit
                    .into_iter()
                    .map(|commit| commit.oid)
                    .collect()
            } else {
                vec![]
            },
            created_at: pr.created_at,
            modified_at: pr.updated_at,
            merged_at: pr.merged_at,
            closed_at: pr.closed_at,
            repository_ssh_url: repo.and_then(|repo| repo.ssh_url.clone()),
            repository_https_url: repo.and_then(|repo| repo.url.as_deref().map(clone_url)),
            repo_owner: repo.and_then(|repo| repo.owner.as_ref().map(|owner| owner.login.clone())),
            head_repo_is_fork: repo.is_some_and(|repo| repo.is_fork),
            requested_reviewers: pr
                .review_requests
                .nodes
                .into_iter()
                .filter_map(|request| request.requested_reviewer)
                .filter_map(GraphQlRequestedReviewer::into_user)
                .collect(),
            auto_merge_enabled: pr.auto_merge_request.is_some(),
        }
    }
}

/// REST's clone URL is the web URL with `.git` on the end; a forge that
/// hands out anything but a web URL, as the e2e fake does with paths, is
/// left alone.
fn clone_url(url: &str) -> String {
    if url.starts_with("https://") || url.starts_with("http://") {
        format!("{url}.git")
    } else {
        url.to_string()
    }
}

/// Marks credential lookups that came up empty, so consumers can tell "the
/// user is not authenticated" apart from a failing forge and e.g. keep
/// serving cached data instead of surfacing an error.
pub(crate) const NOT_AUTHENTICATED: but_error::Context = but_error::Context::new_static(
    but_error::Code::ForgeNotAuthenticated,
    "Not authenticated with GitHub. Connect your account under Settings → Integrations.",
);

pub(crate) fn resolve_account(
    preferred_account: Option<&crate::GithubAccountIdentifier>,
    storage: &but_forge_storage::Controller,
) -> Result<crate::GithubAccountIdentifier, anyhow::Error> {
    let known_accounts = crate::token::list_known_github_accounts(storage)?;
    let Some(default_account) = known_accounts.first() else {
        return Err(anyhow::anyhow!(
            "No authenticated GitHub users found.\nRun 'but config forge auth' to authenticate with GitHub."
        )
        .context(NOT_AUTHENTICATED));
    };
    let account = if let Some(account) = preferred_account {
        if known_accounts.contains(account) {
            account
        } else {
            return Err(anyhow::anyhow!(
                "Preferred GitHub account '{account}' has not authenticated yet.\nRun 'but config forge auth' to authenticate, or choose another account."
            )
            .context(NOT_AUTHENTICATED));
        }
    } else {
        default_account
    };

    Ok(account.to_owned())
}

#[derive(Serialize)]
struct CheckRunsQuery<'a> {
    filter: &'a str,
    per_page: usize,
    page: usize,
}

/// Render a failed response as `<status>: <body>` so GitHub's error message reaches the user.
pub(crate) async fn response_error(response: reqwest::Response) -> String {
    let status = response.status();
    match response.text().await {
        Ok(body) if !body.is_empty() => format!("{status}: {body}"),
        _ => status.to_string(),
    }
}

/// GitHub's reason for refusing a request. Only its `message` reads well in a toast; the raw
/// envelope drags a documentation URL along. When the message is only "Validation Failed", the
/// reasons are in `errors`, so they come after it.
fn refusal_message(body: String) -> String {
    #[derive(Deserialize)]
    struct Refusal {
        message: String,
        #[serde(default)]
        errors: serde_json::Value,
    }
    let Ok(refusal) = serde_json::from_str::<Refusal>(&body) else {
        return body;
    };
    let reasons: Vec<String> = (refusal.errors.as_array().into_iter().flatten())
        .filter_map(|error| {
            let text = |key: &str| error.get(key)?.as_str();
            match text("message").or(error.as_str()) {
                Some(message) => Some(message.to_owned()),
                None => Some(format!("{} {}", text("field")?, text("code")?)),
            }
        })
        .collect();
    match reasons.is_empty() {
        true => refusal.message,
        false => format!("{} ({})", refusal.message, reasons.join("; ")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_bot_author_is_marked_as_one() {
        let user: GitHubApiUser = serde_json::from_value(json!({
            "id": 2,
            "login": "copilot-pull-request-reviewer[bot]",
            "type": "Bot"
        }))
        .unwrap();
        assert!(
            GitHubUser::from(user).is_bot,
            "the REST api reports the type as `Bot`, capitalized"
        );
    }

    #[tokio::test]
    async fn a_refused_token_comes_with_githubs_reason_but_no_web_page() {
        for (body, said) in [
            (
                r#"{"message":"Sorry. Your account was suspended.","status":"403"}"#,
                "HTTP 403 Forbidden: Sorry. Your account was suspended.",
            ),
            ("<html>blocked</html>", "HTTP 403 Forbidden"),
        ] {
            let (base_url, server) = serve(vec![("GET /user ", "403 Forbidden", body)]);
            let client = GitHubClient {
                client: reqwest::Client::new(),
                base_url,
            };
            let err = client.get_authenticated().await.expect_err("refused");
            server.join().unwrap();
            assert_eq!(
                format!("{err:#}"),
                said,
                "GitHub's own reason shows when it gives one"
            );
            assert_eq!(
                err.downcast_ref::<HttpStatusError>().map(|err| err.status),
                Some(reqwest::StatusCode::FORBIDDEN),
                "callers still tell a refusal from other failures"
            );
        }
    }

    #[test]
    fn body_context_preserves_the_status_downcast() {
        let err = anyhow::Error::from(HttpStatusError {
            status: reqwest::StatusCode::UNAUTHORIZED,
        })
        .context("401 Unauthorized: bad credentials");
        assert!(
            err.downcast_ref::<HttpStatusError>().is_some(),
            "token-expiry classification reads the status through the body context"
        );
    }

    #[derive(Debug, Deserialize)]
    struct AutoMergePayload {
        #[serde(rename = "enablePullRequestAutoMerge")]
        #[allow(dead_code)]
        enable_pull_request_auto_merge: PullRequestRef,
    }

    #[derive(Debug, Deserialize)]
    struct PullRequestRef {
        id: String,
    }

    /// Answer one connection per response, in order, checking each request's method and path.
    /// The server's thread ends with the requests it answered.
    fn serve(
        responses: Vec<(&'static str, &'static str, &'static str)>,
    ) -> (String, std::thread::JoinHandle<Vec<String>>) {
        use std::io::{Read as _, Write as _};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base_url = format!("http://{}", listener.local_addr().unwrap());
        listener.set_nonblocking(true).unwrap();
        let server = std::thread::spawn(move || {
            let mut answered = Vec::new();
            for (request_line, status, body) in responses {
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
                let (mut stream, _) = loop {
                    match listener.accept() {
                        Ok(connection) => break connection,
                        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                            assert!(
                                std::time::Instant::now() < deadline,
                                "no request came for `{request_line}`"
                            );
                            std::thread::sleep(std::time::Duration::from_millis(5));
                        }
                        Err(error) => panic!("failed to accept request: {error}"),
                    }
                };
                stream.set_nonblocking(false).unwrap();
                stream
                    .set_read_timeout(Some(std::time::Duration::from_secs(5)))
                    .unwrap();
                // Read the whole request, its body too, before answering.
                let mut request = Vec::new();
                let mut buffer = [0; 4096];
                loop {
                    if let Some(end) = request.windows(4).position(|bytes| bytes == b"\r\n\r\n") {
                        let length = String::from_utf8_lossy(&request[..end])
                            .lines()
                            .find_map(|line| {
                                let (name, value) = line.split_once(':')?;
                                name.eq_ignore_ascii_case("content-length")
                                    .then(|| value.trim().parse().unwrap())
                            })
                            .unwrap_or(0);
                        if request.len() >= end + 4 + length {
                            break;
                        }
                    }
                    let n = stream.read(&mut buffer).unwrap();
                    assert!(n > 0, "the request ended early");
                    request.extend_from_slice(&buffer[..n]);
                }
                assert!(
                    String::from_utf8_lossy(&request).starts_with(request_line),
                    "expected `{request_line}`, got {}",
                    String::from_utf8_lossy(&request)
                );
                write!(
                    stream,
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
                answered.push(String::from_utf8_lossy(&request).into_owned());
            }
            answered
        });
        (base_url, server)
    }

    #[tokio::test]
    async fn auto_merge_asks_for_a_merge_method_the_repository_allows() {
        let node_id = r#"{"data":{"repository":{"pullRequest":{"id":"PR_1"}}}}"#;
        // What GitHub answers for a repository that allows only squash merges.
        let viewer_default = r#"{"data":{"repository":{"viewerDefaultMergeMethod":"SQUASH"}}}"#;
        let enabled = r#"{"data":{"enablePullRequestAutoMerge":{"pullRequest":{"id":"PR_1"}}}}"#;
        for (merge_method, responses, expected) in [
            (None, vec![node_id, viewer_default, enabled], "SQUASH"),
            (Some(MergeMethod::Rebase), vec![node_id, enabled], "REBASE"),
        ] {
            let (base_url, server) = serve(
                (responses.into_iter())
                    .map(|body| ("POST /graphql ", "200 OK", body))
                    .collect(),
            );
            let client = GitHubClient {
                client: reqwest::Client::new(),
                base_url,
            };
            client
                .set_pull_request_auto_merge(&SetPullRequestAutoMergeParams {
                    owner: "o",
                    repo: "r",
                    pr_number: 7,
                    state: AutoMergeState::Enabled(merge_method),
                })
                .await
                .expect("auto-merge turns on");
            let requests = server.join().unwrap();
            let mutation = requests.last().expect("the mutation was sent");
            assert!(
                mutation.contains(&format!(r#""mergeMethod":"{expected}""#)),
                "GitHub would ask for a merge commit without one, which the repository may \
                 not allow, so it's the one asked for or GitHub's default for the viewer: \
                 {mutation}"
            );
        }
    }

    #[tokio::test]
    async fn commit_statuses_read_as_check_runs() {
        // What GitHub answers for a commit Jenkins reports on through the legacy
        // commit statuses API instead of check runs.
        let statuses = r#"{"sha":"abc","total_count":3,"statuses":[
            {"id":2,"state":"pending","context":"jenkins","target_url":"https://ci/1","created_at":"2026-06-04T18:00:00Z","updated_at":"2026-06-04T18:00:00Z"},
            {"id":3,"state":"error","context":"lint","target_url":null,"created_at":"2026-06-04T18:00:00Z","updated_at":"2026-06-04T18:05:00Z"},
            {"id":4,"state":"success","context":"deploy","created_at":"2026-06-04T18:00:00Z","updated_at":"2026-06-04T18:06:00Z"}
        ]}"#;
        let (base_url, server) = serve(vec![(
            "GET /repos/o/r/commits/feature/status?",
            "200 OK",
            statuses,
        )]);
        let client = GitHubClient {
            client: reqwest::Client::new(),
            base_url,
        };

        let checks = client
            .list_commit_statuses_for_ref("o", "r", "feature")
            .await
            .expect("the statuses are listed");
        server.join().unwrap();

        let summary: Vec<_> = checks
            .iter()
            .map(|check| {
                (
                    check.name.as_str(),
                    check.status.as_str(),
                    check.conclusion.as_deref(),
                    check.head_sha.as_deref(),
                    check.details_url.as_deref(),
                )
            })
            .collect();
        assert_eq!(
            summary,
            [
                (
                    "jenkins",
                    "in_progress",
                    None,
                    Some("abc"),
                    Some("https://ci/1")
                ),
                ("lint", "completed", Some("failure"), Some("abc"), None),
                ("deploy", "completed", Some("success"), Some("abc"), None),
            ],
            "a pending status stays unfinished, `error` reads as a failure, and each carries the resolved commit"
        );
    }

    /// The name, status and conclusion of each check on a ref that has one green check
    /// run, when the commit statuses answer with `status` and `body`.
    async fn checks_beside_a_green_run(
        status: &'static str,
        body: &'static str,
    ) -> Vec<(String, String, Option<String>)> {
        let (base_url, server) = serve(vec![
            (
                "GET /repos/o/r/commits/feature/check-runs?",
                "200 OK",
                r#"{"total_count":1,"check_runs":[{"id":1,"name":"build","status":"completed","conclusion":"success"}]}"#,
            ),
            ("GET /repos/o/r/commits/feature/status?", status, body),
        ]);
        let client = GitHubClient {
            client: reqwest::Client::new(),
            base_url,
        };
        let checks = crate::checks::checks_and_statuses(&client, "o", "r", "feature")
            .await
            .expect("the checks are listed")
            .expect("the ref resolves");
        server.join().unwrap();
        checks
            .into_iter()
            .map(|check| (check.name, check.status, check.conclusion))
            .collect()
    }

    #[tokio::test]
    async fn a_pending_status_shows_beside_a_green_check_run() {
        let checks = checks_beside_a_green_run(
            "200 OK",
            r#"{"sha":"abc","total_count":1,"statuses":[{"id":2,"state":"pending","context":"jenkins"}]}"#,
        )
        .await;
        assert_eq!(
            checks,
            [
                ("build".into(), "completed".into(), Some("success".into())),
                ("jenkins".into(), "in_progress".into(), None),
            ],
            "the green run alone would hide that Jenkins is still running"
        );
    }

    #[tokio::test]
    async fn a_token_that_may_not_read_statuses_still_gets_the_check_runs() {
        let checks = checks_beside_a_green_run(
            "403 Forbidden",
            r#"{"message":"Resource not accessible by personal access token"}"#,
        )
        .await;
        assert_eq!(
            checks,
            [("build".into(), "completed".into(), Some("success".into()))]
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_stacked_pull_request_merges_through_the_asynchronous_endpoint() {
        // What GitHub answers the synchronous merge of a pull request in a stack.
        let refused = r#"{"message":"Merging stacked PRs via this endpoint is not supported. Use the asynchronous merge endpoint instead."}"#;
        let pending =
            r#"{"status":"pending","details":{"message":"Merge requested","uuid":"m-1"}}"#;
        let merged = r#"{"status":"merged","details":{"message":"Merged","sha":"abc"}}"#;
        for (accepted, result, expected) in [
            ("202 Accepted", merged, Ok(())),
            (
                "202 Accepted",
                r#"{"status":"failed","details":{"message":"Required status check \"ci\" is failing."}}"#,
                Err(
                    r#"GitHub couldn't merge the pull request: Required status check "ci" is failing."#,
                ),
            ),
            // A merge asked for again while the first is still under way.
            ("409 Conflict", merged, Ok(())),
        ] {
            let (base_url, server) = serve(vec![
                ("PUT /repos/o/r/pulls/7/merge ", "403 Forbidden", refused),
                ("PUT /repos/o/r/pulls/7/merge-async ", accepted, pending),
                ("GET /repos/o/r/pulls/7/merge-async/m-1 ", "200 OK", pending),
                ("GET /repos/o/r/pulls/7/merge-async/m-1 ", "200 OK", result),
            ]);
            let client = GitHubClient {
                client: reqwest::Client::new(),
                base_url,
            };
            let merged = client
                .merge_pull_request(&MergePullRequestParams {
                    owner: "o",
                    repo: "r",
                    pr_number: 7,
                    commit_title: None,
                    commit_message: None,
                    merge_method: Some(MergeMethod::Merge),
                })
                .await;
            server.join().unwrap();
            assert_eq!(
                merged.map_err(|err| err.to_string()),
                expected.map_err(String::from),
                "the merge waits for GitHub's result, its own or one already under way, and \
                 reports a failure in GitHub's words"
            );
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_stack_merges_through_its_top_pull_request_only_when_github_has_it() {
        let params = MergePullRequestParams {
            owner: "o",
            repo: "r",
            pr_number: 7,
            commit_title: None,
            commit_message: None,
            merge_method: Some(MergeMethod::Merge),
        };
        let members = r#"[{"number":1,"pull_requests":[{"number":6,"state":"open"},{"number":7,"state":"open"}]}]"#;
        let merge = [
            (
                "PUT /repos/o/r/pulls/7/merge ",
                "403 Forbidden",
                r#"{"message":"Use the asynchronous merge endpoint instead."}"#,
            ),
            (
                "PUT /repos/o/r/pulls/7/merge-async ",
                "202 Accepted",
                r#"{"status":"merged","details":{"message":"Merged","uuid":"m-1"}}"#,
            ),
        ];
        for (status, stacks, merges) in [
            ("200 OK", members, true),
            ("200 OK", "[]", false),
            ("404 Not Found", "{}", false),
        ] {
            let mut responses = vec![("GET /repos/o/r/stacks?pull_request=7 ", status, stacks)];
            responses.extend(merge.iter().copied().filter(|_| merges));
            let (base_url, server) = serve(responses);
            let client = GitHubClient {
                client: reqwest::Client::new(),
                base_url,
            };
            let merged = client.merge_stack(&params, &[6, 7]).await;
            server.join().unwrap();
            assert_eq!(
                merged.is_ok(),
                merges,
                "outside a stack, GitHub would merge it into the branch below: {merged:?}"
            );
        }
    }

    #[test]
    fn graphql_refusal_reports_githubs_message_not_a_decoding_failure() {
        // How GitHub refuses a mutation: the field it would have returned is
        // null, and the reason is in `errors`.
        let body = br#"{"data":{"enablePullRequestAutoMerge":null},"errors":[{"type":"UNPROCESSABLE","message":"Pull request Auto merge is not allowed for this repository"}]}"#;

        let err = decode_graphql_response::<AutoMergePayload>(body)
            .expect_err("a refused mutation is an error");

        assert_eq!(
            err.to_string(),
            "GitHub GraphQL returned errors: Pull request Auto merge is not allowed for this repository",
            "the reason reaches the caller instead of `invalid type: null, expected struct`"
        );
        use but_error::AnyhowContextExt as _;
        assert_eq!(
            super::refused_change(err)
                .downcast_ref::<but_error::Context>()
                .map(|said| (said.code, said.to_string())),
            Some((
                but_error::Code::PreconditionFailed,
                "GitHub refused the change: Pull request Auto merge is not allowed for this repository"
                    .into()
            )),
            "the repository's settings turned it down, which the user is the one to change, \
             and the refusal itself carries GitHub's reason for callers that show only it"
        );
        let invalid = br#"{"errors":[{"message":"Field 'enablePullRequestAutoMerge' doesn't exist on type 'Mutation'","extensions":{"code":"undefinedField"}}]}"#;
        let err = decode_graphql_response::<AutoMergePayload>(invalid)
            .expect_err("a query GitHub can't validate is an error");
        assert_eq!(
            super::refused_change(err)
                .custom_context()
                .map(|said| said.code),
            None,
            "a query of ours GitHub couldn't run is ours to fix"
        );
    }

    #[test]
    fn graphql_success_still_decodes_into_the_payload_type() {
        let body = br#"{"data":{"enablePullRequestAutoMerge":{"pullRequest":{"id":"PR_1"}}}}"#;

        #[derive(Deserialize)]
        struct Wrapper {
            #[serde(rename = "enablePullRequestAutoMerge")]
            inner: Inner,
        }
        #[derive(Deserialize)]
        struct Inner {
            #[serde(rename = "pullRequest")]
            pull_request: PullRequestRef,
        }

        let decoded: Wrapper =
            decode_graphql_response(body).expect("a successful mutation decodes");
        assert_eq!(decoded.inner.pull_request.id, "PR_1");
    }

    #[test]
    fn graphql_endpoint_for_github_cloud() {
        let endpoint = graphql_endpoint_from_base_url("https://api.github.com");
        assert_eq!(endpoint, "https://api.github.com/graphql");
    }

    #[test]
    fn graphql_endpoint_for_ghes_api_v3() {
        let endpoint = graphql_endpoint_from_base_url("https://ghes.example.com/api/v3");
        assert_eq!(endpoint, "https://ghes.example.com/api/graphql");
    }

    #[test]
    fn graphql_endpoint_preserves_existing_graphql_path() {
        let endpoint = graphql_endpoint_from_base_url("https://ghes.example.com/api/graphql");
        assert_eq!(endpoint, "https://ghes.example.com/api/graphql");
    }

    #[test]
    fn graphql_merge_method_serializes_to_graphql_enum_values() {
        let merge = serde_json::to_value(GraphQlMergeMethod::from(&MergeMethod::Merge)).unwrap();
        let squash = serde_json::to_value(GraphQlMergeMethod::from(&MergeMethod::Squash)).unwrap();
        let rebase = serde_json::to_value(GraphQlMergeMethod::from(&MergeMethod::Rebase)).unwrap();

        assert_eq!(merge, serde_json::json!("MERGE"));
        assert_eq!(squash, serde_json::json!("SQUASH"));
        assert_eq!(rebase, serde_json::json!("REBASE"));
    }

    #[test]
    fn auto_merge_presence_maps_to_enabled_flag() {
        let mut pr_json = json!({
            "html_url": "https://github.com/o/r/pull/1",
            "number": 1,
            "title": "t",
            "body": null,
            "user": null,
            "labels": [],
            "draft": false,
            "merge_commit_sha": null,
            "head": { "ref": "feature", "sha": "abc", "repo": null },
            "base": { "ref": "main", "sha": "def", "repo": null },
            "created_at": null,
            "updated_at": null,
            "merged_at": null,
            "closed_at": null,
            "requested_reviewers": [],
            "auto_merge": null
        });
        let pr: PullRequest = serde_json::from_value::<GitHubPullRequest>(pr_json.clone())
            .expect("fixture matches the API shape")
            .into();
        assert!(!pr.auto_merge_enabled, "null auto_merge means disabled");

        pr_json["auto_merge"] = json!({ "merge_method": "squash" });
        let pr: PullRequest = serde_json::from_value::<GitHubPullRequest>(pr_json)
            .expect("fixture matches the API shape")
            .into();
        assert!(
            pr.auto_merge_enabled,
            "present auto_merge object means enabled"
        );
    }

    fn check_run(name: &str, started_at: Option<&str>, conclusion: Option<&str>) -> CheckRun {
        CheckRun {
            id: 0,
            name: name.into(),
            status: "completed".into(),
            conclusion: conclusion.map(Into::into),
            html_url: None,
            head_sha: None,
            started_at: started_at.map(Into::into),
            completed_at: None,
            url: None,
            details_url: None,
        }
    }

    #[test]
    fn dedupe_supersedes_orphaned_failure_with_later_success() {
        // A cancelled prior run's `check-rust` lands as `failure`; the
        // newer run's `check-rust` ran to `success`. Latest wins.
        let deduped = dedupe_latest_by_name(vec![
            check_run("check-rust", Some("2026-06-04T18:53:48Z"), Some("failure")),
            check_run("check-rust", Some("2026-06-04T19:10:00Z"), Some("success")),
        ]);

        assert_eq!(deduped.len(), 1, "duplicate name collapses to one entry");
        assert_eq!(
            deduped[0].conclusion.as_deref(),
            Some("success"),
            "the later started_at run supersedes the earlier failure"
        );
    }

    #[test]
    fn dedupe_preserves_distinct_names() {
        let deduped = dedupe_latest_by_name(vec![
            check_run("rust-test", Some("2026-06-04T18:00:00Z"), Some("success")),
            check_run("rust-lint", Some("2026-06-04T18:00:00Z"), Some("success")),
        ]);

        assert_eq!(deduped.len(), 2, "distinct names are not collapsed");
    }

    #[test]
    fn dedupe_treats_missing_started_at_as_oldest() {
        let deduped = dedupe_latest_by_name(vec![
            check_run("check-rust", None, Some("failure")),
            check_run("check-rust", Some("2026-06-04T19:10:00Z"), Some("success")),
        ]);

        assert_eq!(deduped.len(), 1);
        assert_eq!(
            deduped[0].conclusion.as_deref(),
            Some("success"),
            "any Some(timestamp) is preferred over a None started_at"
        );
    }

    #[test]
    fn dedupe_drops_cancelled_runs_with_no_named_successor() {
        // A force-push cancelled the prior workflow run's
        // `rust-test-but-api-macros` job, and the new run reshapes
        // the matrix into `rust-test-but-api-macros (default)` etc.
        // The bare-name cancelled run has no later same-name peer to
        // dedupe against — drop it so it can't contaminate the rollup.
        let deduped = dedupe_latest_by_name(vec![
            check_run(
                "rust-test-but-api-macros",
                Some("2026-06-04T18:53:46Z"),
                Some("cancelled"),
            ),
            check_run(
                "rust-test-but-api-macros (default)",
                Some("2026-06-04T18:54:03Z"),
                Some("success"),
            ),
        ]);

        assert_eq!(deduped.len(), 1, "the orphaned cancelled run is dropped");
        assert_eq!(deduped[0].name, "rust-test-but-api-macros (default)");
    }

    #[test]
    fn dedupe_preserves_first_occurrence_order() {
        // The returned order must be stable across calls (not HashMap
        // iteration order), and follow each name's first appearance.
        let deduped = dedupe_latest_by_name(vec![
            check_run("zebra", Some("2026-06-04T18:00:00Z"), Some("success")),
            check_run("alpha", Some("2026-06-04T18:00:00Z"), Some("success")),
            check_run("zebra", Some("2026-06-04T19:00:00Z"), Some("success")),
        ]);

        let names: Vec<&str> = deduped.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(
            names,
            vec!["zebra", "alpha"],
            "first-occurrence order is preserved even when a later run supersedes"
        );
    }

    #[test]
    fn associated_commit_pulls_preserve_head_sha_and_merge_state() {
        let payload = json!([{
            "html_url": "https://github.com/acme/widgets/pull/42",
            "number": 42,
            "title": "Integrate feature",
            "body": null,
            "user": null,
            "labels": [],
            "draft": false,
            "merge_commit_sha": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "head": {
                "ref": "feature",
                "sha": "1234567890abcdef1234567890abcdef12345678",
                "repo": null
            },
            "base": {
                "ref": "main",
                "sha": "abcdef1234567890abcdef1234567890abcdef12",
                "repo": null
            },
            "created_at": null,
            "updated_at": null,
            "merged_at": "2026-06-24T12:00:00Z",
            "closed_at": "2026-06-24T12:00:00Z",
            "requested_reviewers": []
        }]);

        let pulls: Vec<GitHubPullRequest> = serde_json::from_value(payload).unwrap();
        let pull: PullRequest = pulls.into_iter().next().unwrap().into();

        assert_eq!(
            pull.sha, "1234567890abcdef1234567890abcdef12345678",
            "associated-commit lookup must preserve the review head SHA for integration hints"
        );
        assert_eq!(
            pull.integration_commit_shas,
            vec!["aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_string()],
            "GitHub review payload should preserve the landing commit for cache-only integration matching"
        );
        assert_eq!(
            pull.target_branch, "main",
            "associated-commit lookup must preserve the target branch for filtering"
        );
        assert_eq!(
            pull.merged_at.as_deref(),
            Some("2026-06-24T12:00:00Z"),
            "associated-commit lookup must preserve merge state for filtering"
        );
    }

    #[test]
    fn graphql_pull_request_decodes_into_the_review_shape() {
        let pr: PullRequest = serde_json::from_value::<GraphQlPullRequest>(json!({
            "url": "https://github.com/upstream/widgets/pull/42",
            "number": 42,
            "title": "Integrate fork feature",
            "body": "",
            "isDraft": false,
            "headRefName": "feature",
            "baseRefName": "main",
            "headRefOid": "1234567890abcdef1234567890abcdef12345678",
            "createdAt": "2026-09-09T10:00:00Z",
            "updatedAt": "2026-09-09T11:00:00Z",
            "mergedAt": "2026-09-09T12:00:00Z",
            "closedAt": "2026-09-09T12:00:00Z",
            "mergeCommit": { "oid": "abcdef1234567890abcdef1234567890abcdef12" },
            "author": {
                "__typename": "Bot",
                "login": "release-please[bot]",
                "avatarUrl": null,
                "databaseId": 7
            },
            "labels": { "nodes": [{ "name": "rust", "color": "b60205", "description": null }] },
            "headRepository": {
                "sshUrl": "git@github.com:alice/widgets.git",
                "url": "https://github.com/alice/widgets",
                "isFork": true,
                "owner": { "login": "alice" }
            },
            "reviewRequests": { "nodes": [
                { "requestedReviewer": {
                    "__typename": "Bot",
                    "databaseId": 175728472,
                    "login": "copilot-pull-request-reviewer",
                    "avatarUrl": "https://avatars.githubusercontent.com/in/946600?v=4"
                } },
                { "requestedReviewer": { "__typename": "Team" } },
                { "requestedReviewer": null }
            ] },
            "autoMergeRequest": { "enabledAt": "2026-09-09T11:30:00Z" }
        }))
        .expect("fixture matches the query")
        .into();

        assert_eq!(pr.body, None, "an empty GraphQL body is a missing one");
        let author = pr.author.expect("author");
        assert!(author.is_bot);
        assert_eq!(author.id, 7);
        assert_eq!(pr.labels.len(), 1);
        assert_eq!(pr.labels[0].name, "rust");
        assert_eq!(pr.sha, "1234567890abcdef1234567890abcdef12345678");
        assert_eq!(
            pr.integration_commit_shas,
            vec!["abcdef1234567890abcdef1234567890abcdef12"]
        );
        assert_eq!(
            pr.repository_ssh_url.as_deref(),
            Some("git@github.com:alice/widgets.git")
        );
        assert_eq!(
            pr.repository_https_url.as_deref(),
            Some("https://github.com/alice/widgets.git")
        );
        assert_eq!(pr.repo_owner.as_deref(), Some("alice"));
        assert!(pr.head_repo_is_fork);
        assert_eq!(pr.requested_reviewers.len(), 1, "a team has no login");
        assert_eq!(
            pr.requested_reviewers[0].login,
            "copilot-pull-request-reviewer"
        );
        assert!(pr.requested_reviewers[0].is_bot);
        assert!(pr.auto_merge_enabled);
    }

    #[test]
    fn clone_url_suffixes_web_urls_only() {
        assert_eq!(
            clone_url("https://github.com/o/r"),
            "https://github.com/o/r.git"
        );
        assert_eq!(
            clone_url("/tmp/fixtures/fork-project-bare"),
            "/tmp/fixtures/fork-project-bare"
        );
    }

    #[test]
    fn fork_pull_request_urls_are_taken_from_head_repo() {
        let payload = json!({
            "html_url": "https://github.com/upstream/widgets/pull/42",
            "number": 42,
            "title": "Integrate fork feature",
            "body": null,
            "user": null,
            "labels": [],
            "draft": false,
            "merge_commit_sha": null,
            "head": {
                "ref": "feature",
                "sha": "1234567890abcdef1234567890abcdef12345678",
                "repo": {
                    "ssh_url": "git@github.com:alice/widgets.git",
                    "clone_url": "https://github.com/alice/widgets.git",
                    "owner": {
                        "id": 1,
                        "login": "alice",
                        "name": "Alice",
                        "email": null,
                        "avatar_url": null,
                        "type": "User"
                    },
                    "fork": true
                }
            },
            "base": {
                "ref": "main",
                "sha": "abcdef1234567890abcdef1234567890abcdef12",
                "repo": {
                    "ssh_url": "git@github.com:upstream/widgets.git",
                    "clone_url": "https://github.com/upstream/widgets.git",
                    "owner": {
                        "id": 2,
                        "login": "upstream",
                        "name": "Upstream",
                        "email": null,
                        "avatar_url": null,
                        "type": "Organization"
                    },
                    "fork": false
                }
            },
            "created_at": null,
            "updated_at": null,
            "merged_at": null,
            "closed_at": null,
            "requested_reviewers": []
        });

        let pull: PullRequest = serde_json::from_value::<GitHubPullRequest>(payload)
            .unwrap()
            .into();

        assert_eq!(
            pull.repository_ssh_url.as_deref(),
            Some("git@github.com:alice/widgets.git"),
            "fork PR SSH remotes must fetch from the head repository"
        );
        assert_eq!(
            pull.repository_https_url.as_deref(),
            Some("https://github.com/alice/widgets.git"),
            "fork PR HTTPS remotes must fetch from the head repository"
        );
        assert_eq!(
            pull.repo_owner.as_deref(),
            Some("alice"),
            "remote naming should use the source repository owner"
        );
        assert!(
            pull.head_repo_is_fork,
            "fork PR metadata should preserve the head repository fork flag"
        );
    }
}

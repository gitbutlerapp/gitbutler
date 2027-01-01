use serde::{Deserialize, Serialize};

use crate::ForgeName;

/// Cache under the local branch. GitHub uses the fork head SHA and Azure
/// uses the linked PR number to fetch validation from the target repository.
pub fn ci_checks_for_ref_with_cache(
    preferred_forge_user: Option<crate::ForgeUser>,
    forge_repo_info: &crate::forge::ForgeRepoInfo,
    storage: &but_forge_storage::Controller,
    reference: &str,
    linked_review: Option<&crate::ForgeReview>,
    db: &mut but_db::DbHandle,
    cache_config: Option<crate::CacheConfig>,
) -> anyhow::Result<Vec<CiCheck>> {
    let cache_config = cache_config.unwrap_or_default();
    let checks = match cache_config {
        crate::CacheConfig::CacheOnly => crate::db::ci_checks_from_cache(db, reference)?,
        crate::CacheConfig::CacheWithFallback { max_age_seconds } => {
            let cached = crate::db::ci_checks_from_cache(db, reference)?;
            if let Some(last_sync) = cached.first().map(|c| c.last_sync_at) {
                let age = chrono::Local::now().naive_local() - last_sync;
                if !cached.is_empty() && age.num_seconds() as u64 <= max_age_seconds {
                    return Ok(cached);
                }
            }
            fetch_and_refresh_cache(
                preferred_forge_user,
                forge_repo_info,
                storage,
                reference,
                linked_review,
                db,
            )?
        }
        crate::CacheConfig::NoCache => fetch_and_refresh_cache(
            preferred_forge_user,
            forge_repo_info,
            storage,
            reference,
            linked_review,
            db,
        )?,
    };
    Ok(checks)
}

/// Fetch fresh checks from the forge and refresh the cache with the result.
///
/// A resolvable ref returns an authoritative list — even an empty one, which
/// replaces the cache (e.g. after a force-push to a commit that has no CI). An
/// unresolvable ref (`None`, e.g. a transient GitHub 422 or a deleted Bitbucket
/// branch) is surfaced as "no checks" for display but must not overwrite the
/// previously-good checks that cache-only readers such as `but status` rely on,
/// since it can be transient.
fn fetch_and_refresh_cache(
    preferred_forge_user: Option<crate::ForgeUser>,
    forge_repo_info: &crate::forge::ForgeRepoInfo,
    storage: &but_forge_storage::Controller,
    reference: &str,
    linked_review: Option<&crate::ForgeReview>,
    db: &mut but_db::DbHandle,
) -> anyhow::Result<Vec<CiCheck>> {
    let asked = match forge_repo_info.forge {
        ForgeName::GitHub => linked_review
            .filter(|r| r.head_repo_is_fork)
            .map(|r| r.sha.as_str())
            .filter(|sha| !sha.is_empty())
            .unwrap_or(reference),
        ForgeName::GitLab | ForgeName::Bitbucket | ForgeName::Azure | ForgeName::GitButler => {
            reference
        }
    };
    let fetched = ci_checks_for_ref(
        preferred_forge_user,
        forge_repo_info,
        storage,
        asked,
        linked_review.map(|r| r.number),
    )?;
    Ok(refresh_cache_with_fetched(db, reference, fetched))
}

/// Apply a freshly-fetched result to the cache and return the checks to display.
///
/// `Some(checks)` is authoritative and refreshes the cache — even an empty vec,
/// which clears it (e.g. after a force-push to a commit that has no CI). `None`
/// means the ref did not resolve; it is surfaced as "no checks" for display but
/// deliberately leaves the cache untouched, since a
/// cache-only reader such as `but status` must not lose previously-good checks
/// to a momentary blip. The checks are filed under `reference` even when they
/// were fetched for a commit.
fn refresh_cache_with_fetched(
    db: &mut but_db::DbHandle,
    reference: &str,
    fetched: Option<Vec<CiCheck>>,
) -> Vec<CiCheck> {
    match fetched {
        Some(checks) => {
            let checks: Vec<_> = (checks.into_iter())
                .map(|check| CiCheck {
                    reference: reference.to_owned(),
                    ..check
                })
                .collect();
            crate::db::cache_ci_checks(db, reference, &checks).ok();
            checks
        }
        None => Vec::new(),
    }
}

/// `None` means the ref did not resolve.
fn ci_checks_for_ref(
    preferred_forge_user: Option<crate::ForgeUser>,
    forge_repo_info: &crate::forge::ForgeRepoInfo,
    storage: &but_forge_storage::Controller,
    reference: &str,
    review_number: Option<i64>,
) -> anyhow::Result<Option<Vec<CiCheck>>> {
    let crate::forge::ForgeRepoInfo {
        forge, owner, repo, ..
    } = forge_repo_info;
    let preferred_forge_user =
        crate::resolve_account(&preferred_forge_user, forge_repo_info, storage)?;
    match forge {
        ForgeName::GitHub => {
            let preferred_account = preferred_forge_user
                .as_ref()
                .and_then(|user| user.github().cloned());

            let owner = owner.clone();
            let repo = repo.clone();
            let storage = storage.clone();
            let reference = reference.to_string();
            let reference_for_checks = reference.clone();

            let checks = std::thread::spawn(move || {
                tokio::runtime::Runtime::new()
                    .unwrap()
                    .block_on(but_github::checks::list_for_ref(
                        preferred_account.as_ref(),
                        &owner,
                        &repo,
                        &reference,
                        &storage,
                    ))
            })
            .join()
            .map_err(|e| anyhow::anyhow!("Failed to join thread: {e:?}"))?;
            checks.map(|maybe_runs| {
                maybe_runs.map(|runs| {
                    runs.into_iter()
                        .map(|check| {
                            let mut ci_check = CiCheck::from(check);
                            ci_check.reference = reference_for_checks.to_string();
                            ci_check
                        })
                        .collect()
                })
            })
        }
        ForgeName::GitLab => {
            let preferred_account = preferred_forge_user
                .as_ref()
                .and_then(|user| user.gitlab().cloned());

            let project_id = but_gitlab::GitLabProjectId::new(owner, repo);
            let storage = storage.clone();
            let reference = reference.to_string();
            let reference_for_checks = reference.clone();

            let pipelines = std::thread::spawn(move || -> anyhow::Result<_> {
                let runtime = tokio::runtime::Runtime::new()
                    .map_err(|err| anyhow::anyhow!("Failed to create tokio runtime: {err}"))?;
                runtime.block_on(but_gitlab::checks::list_pipeline_jobs_for_ref(
                    preferred_account.as_ref(),
                    project_id,
                    &reference,
                    &storage,
                ))
            })
            .join()
            .map_err(|e| anyhow::anyhow!("Failed to join thread: {e:?}"))??;
            Ok(Some(
                pipelines
                    .into_iter()
                    .map(|pipeline| {
                        let mut ci_check = CiCheck::from(pipeline);
                        ci_check.reference = reference_for_checks.to_string();
                        ci_check
                    })
                    .collect(),
            ))
        }
        ForgeName::Bitbucket => {
            let preferred_account = preferred_forge_user
                .as_ref()
                .and_then(|user| user.bitbucket().cloned());

            let workspace = owner.clone();
            let repo_slug = repo.clone();
            let storage = storage.clone();
            let reference = reference.to_string();
            let reference_for_checks = reference.clone();

            let statuses = std::thread::spawn(move || -> anyhow::Result<_> {
                let runtime = tokio::runtime::Runtime::new()
                    .map_err(|err| anyhow::anyhow!("Failed to create tokio runtime: {err}"))?;
                runtime.block_on(but_bitbucket::checks::list_for_ref(
                    preferred_account.as_ref(),
                    &workspace,
                    &repo_slug,
                    &reference,
                    &storage,
                ))
            })
            .join()
            .map_err(|e| anyhow::anyhow!("Failed to join thread: {e:?}"))??;

            Ok(statuses.map(|statuses| {
                statuses
                    .into_iter()
                    .map(|status| {
                        let mut ci_check = CiCheck::from(status);
                        ci_check.reference = reference_for_checks.to_string();
                        ci_check
                    })
                    .collect()
            }))
        }
        ForgeName::Azure => {
            let preferred_account = preferred_forge_user
                .as_ref()
                .and_then(|user| user.azure().cloned());

            let azure_repo = but_azure::AzureRepoRef::from_owner_and_repo(owner, repo)?;
            let storage = storage.clone();
            let reference = reference.to_string();
            let reference_for_checks = reference.clone();

            let checks = std::thread::spawn(move || -> anyhow::Result<_> {
                let runtime = tokio::runtime::Runtime::new()
                    .map_err(|err| anyhow::anyhow!("Failed to create tokio runtime: {err}"))?;
                runtime.block_on(but_azure::pr::list_checks_for_ref(
                    preferred_account.as_ref(),
                    &azure_repo,
                    &reference,
                    review_number,
                    &storage,
                ))
            })
            .join()
            .map_err(|e| anyhow::anyhow!("Failed to join thread: {e:?}"))??;

            Ok(checks.map(|checks| {
                checks
                    .into_iter()
                    .map(|check| CiCheck::from_azure(check, reference_for_checks.clone()))
                    .collect()
            }))
        }
        ForgeName::GitButler => Err(anyhow::anyhow!(
            "Listing ci checks for forge {forge:?} is not implemented yet."
        )),
    }
}

#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "export-schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct CiCheck {
    pub id: i64,
    pub name: String,
    pub output: CiOutput,
    pub started_at: Option<chrono::DateTime<chrono::Utc>>,
    pub status: CiStatus,
    pub head_sha: String,
    pub url: String,
    pub html_url: String,
    pub details_url: String,
    pub pull_requests: Vec<PullRequestMinimal>,
    #[serde(skip_serializing)]
    pub reference: String,
    #[serde(skip_serializing)]
    pub last_sync_at: chrono::NaiveDateTime,
}

#[cfg(feature = "export-schema")]
but_schemars::register_sdk_type!(CiCheck);

impl CiCheck {
    /// The struct version for persistence compatibility purposes
    pub fn struct_version() -> i32 {
        1
    }
}

#[derive(Debug, Clone, Serialize, Default)]
#[cfg_attr(feature = "export-schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct CiOutput {
    pub summary: String,
    pub text: String,
    pub title: String,
}

#[cfg(feature = "export-schema")]
but_schemars::register_sdk_type!(CiOutput);

#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "export-schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub enum CiStatus {
    Complete {
        conclusion: CiConclusion,
        completed_at: Option<chrono::DateTime<chrono::Utc>>,
    },
    InProgress,
    Queued,
    Unknown,
}

#[cfg(feature = "export-schema")]
but_schemars::register_sdk_type!(CiStatus);

#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "export-schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub enum CiConclusion {
    ActionRequired,
    Cancelled,
    Failure,
    Neutral,
    Skipped,
    Success,
    TimedOut,
    Unknown,
}

#[cfg(feature = "export-schema")]
but_schemars::register_sdk_type!(CiConclusion);

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "export-schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct PullRequestMinimal {
    pub id: i64,
    pub number: i64,
    pub url: String,
    pub base_ref: String,
    pub base_repo_url: Option<String>,
    pub head_ref: String,
    pub head_repo_url: Option<String>,
}

#[cfg(feature = "export-schema")]
but_schemars::register_sdk_type!(PullRequestMinimal);

impl From<but_gitlab::GitLabPipelineJob> for CiCheck {
    fn from(job: but_gitlab::GitLabPipelineJob) -> Self {
        let started_at = job
            .started_at
            .as_deref()
            .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
            .map(|dt| dt.with_timezone(&chrono::Utc));

        let completed_at = job
            .finished_at
            .as_deref()
            .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
            .map(|dt| dt.with_timezone(&chrono::Utc));

        let status = match job.status.as_str() {
            "success" => CiStatus::Complete {
                conclusion: CiConclusion::Success,
                completed_at,
            },
            "failed" => CiStatus::Complete {
                conclusion: if job.allow_failure {
                    CiConclusion::Neutral
                } else {
                    CiConclusion::Failure
                },
                completed_at,
            },
            "canceled" => CiStatus::Complete {
                conclusion: CiConclusion::Cancelled,
                completed_at,
            },
            "skipped" => CiStatus::Complete {
                conclusion: CiConclusion::Skipped,
                completed_at,
            },
            "manual" => CiStatus::Complete {
                conclusion: if job.allow_failure {
                    CiConclusion::Neutral
                } else {
                    CiConclusion::ActionRequired
                },
                completed_at,
            },
            "running" | "canceling" => CiStatus::InProgress,
            "pending"
            | "created"
            | "waiting_for_resource"
            | "waiting_for_callback"
            | "preparing"
            | "scheduled" => CiStatus::Queued,
            _ => CiStatus::Unknown,
        };

        let job_url = job.web_url.clone().unwrap_or_default();
        let pipeline_url = job
            .pipeline
            .web_url
            .clone()
            .unwrap_or_else(|| job_url.clone());

        CiCheck {
            id: job.id,
            name: job.name,
            output: CiOutput::default(),
            started_at,
            status,
            head_sha: String::new(),
            url: job_url.clone(),
            html_url: job_url,
            details_url: pipeline_url,
            pull_requests: Vec::new(),
            reference: String::new(),
            last_sync_at: chrono::Local::now().naive_local(),
        }
    }
}

impl From<but_github::CheckRun> for CiCheck {
    fn from(value: but_github::CheckRun) -> Self {
        let completed_at = value
            .completed_at
            .and_then(|s| chrono::DateTime::parse_from_rfc3339(&s).ok())
            .map(|dt| dt.with_timezone(&chrono::Utc));

        let status = if value.status == "completed" {
            if let Some(conclusion) = value.conclusion {
                CiStatus::Complete {
                    conclusion: match conclusion.as_str() {
                        "action_required" => CiConclusion::ActionRequired,
                        "cancelled" => CiConclusion::Cancelled,
                        "failure" => CiConclusion::Failure,
                        "neutral" => CiConclusion::Neutral,
                        "skipped" => CiConclusion::Skipped,
                        "success" => CiConclusion::Success,
                        "timed_out" => CiConclusion::TimedOut,
                        _ => CiConclusion::Unknown,
                    },
                    completed_at,
                }
            } else {
                CiStatus::Unknown
            }
        } else if value.status == "in_progress" {
            CiStatus::InProgress
        } else if value.status == "queued" {
            CiStatus::Queued
        } else {
            CiStatus::Unknown
        };

        let started_at = value
            .started_at
            .and_then(|s| chrono::DateTime::parse_from_rfc3339(&s).ok())
            .map(|dt| dt.with_timezone(&chrono::Utc));

        CiCheck {
            id: value.id,
            name: value.name,
            output: CiOutput::default(),
            started_at,
            status,
            head_sha: value.head_sha.unwrap_or_default(),
            url: value
                .url
                .or_else(|| value.html_url.clone())
                .unwrap_or_default(),
            html_url: value.html_url.clone().unwrap_or_default(),
            details_url: value.details_url.or(value.html_url).unwrap_or_default(),
            pull_requests: Vec::new(),
            reference: String::new(), // Will be set by the caller
            last_sync_at: chrono::Local::now().naive_local(),
        }
    }
}

impl From<but_bitbucket::BitbucketBuildStatus> for CiCheck {
    fn from(status: but_bitbucket::BitbucketBuildStatus) -> Self {
        let started_at = status
            .created_on
            .as_deref()
            .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
            .map(|dt| dt.with_timezone(&chrono::Utc));
        let completed_at = status
            .updated_on
            .as_deref()
            .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
            .map(|dt| dt.with_timezone(&chrono::Utc));

        let ci_status = match status.state.as_str() {
            "SUCCESSFUL" => CiStatus::Complete {
                conclusion: CiConclusion::Success,
                completed_at,
            },
            "FAILED" => CiStatus::Complete {
                conclusion: CiConclusion::Failure,
                completed_at,
            },
            "STOPPED" => CiStatus::Complete {
                conclusion: CiConclusion::Cancelled,
                completed_at,
            },
            "INPROGRESS" => CiStatus::InProgress,
            _ => CiStatus::Unknown,
        };

        let url = status.url.unwrap_or_default();
        CiCheck {
            id: but_bitbucket::stable_id_hash(&format!(
                "{}\u{1f}{}",
                status.commit_hash, status.key
            )),
            name: status.name,
            output: CiOutput {
                summary: status.description.unwrap_or_default(),
                ..Default::default()
            },
            started_at,
            status: ci_status,
            head_sha: status.commit_hash,
            url: url.clone(),
            html_url: url.clone(),
            details_url: url,
            pull_requests: Vec::new(),
            reference: String::new(), // Will be set by the caller
            last_sync_at: chrono::Local::now().naive_local(),
        }
    }
}

impl CiCheck {
    /// The cache keys checks by `id` across all references, while Azure statuses
    /// belong to a commit that several branches can share, so the reference is part of the id.
    fn from_azure(check: but_azure::AzureCheck, reference: String) -> Self {
        use but_azure::AzureCheckState as State;

        let parse = |s: Option<&str>| {
            s.and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
                .map(|dt| dt.with_timezone(&chrono::Utc))
        };
        let started_at = parse(check.started_at.as_deref());
        let completed_at = parse(check.completed_at.as_deref());
        let complete = |conclusion| CiStatus::Complete {
            conclusion,
            completed_at,
        };
        let status = match check.state {
            State::Queued => CiStatus::Queued,
            State::InProgress => CiStatus::InProgress,
            State::Succeeded => complete(CiConclusion::Success),
            State::PartiallySucceeded => complete(CiConclusion::Neutral),
            State::Failed => complete(CiConclusion::Failure),
            State::Cancelled => complete(CiConclusion::Cancelled),
            State::NotApplicable => complete(CiConclusion::Skipped),
            State::Unknown => CiStatus::Unknown,
        };

        let url = check.url.unwrap_or_default();
        CiCheck {
            id: but_azure::stable_id_hash(&format!(
                "{reference}\u{1f}{}\u{1f}{}",
                check.commit_hash, check.key
            )),
            name: check.name,
            output: CiOutput {
                summary: check.description.unwrap_or_default(),
                ..Default::default()
            },
            started_at,
            status,
            head_sha: check.commit_hash,
            url: url.clone(),
            html_url: url.clone(),
            details_url: url,
            pull_requests: Vec::new(),
            reference,
            last_sync_at: chrono::Local::now().naive_local(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        CiCheck, CiOutput, CiStatus, ci_checks_for_ref, ci_checks_for_ref_with_cache,
        refresh_cache_with_fetched,
    };
    use crate::{
        CacheConfig, ForgeName,
        test_support::{accounts, assert_auth_error, repo},
    };

    const REFERENCE: &str = "refs/heads/feature";

    fn cache_check(id: i64) -> CiCheck {
        CiCheck {
            id,
            name: format!("check-{id}"),
            output: CiOutput::default(),
            started_at: None,
            status: CiStatus::InProgress,
            head_sha: "deadbeef".into(),
            url: String::new(),
            html_url: String::new(),
            details_url: String::new(),
            pull_requests: Vec::new(),
            reference: REFERENCE.to_string(),
            last_sync_at: chrono::Local::now().naive_local(),
        }
    }

    fn test_db() -> (tempfile::TempDir, but_db::DbHandle) {
        let tmp = tempfile::tempdir().unwrap();
        let db = but_db::DbHandle::new_in_directory(tmp.path()).unwrap();
        (tmp, db)
    }

    #[test]
    fn live_ci_requires_matching_accounts_but_cached_ci_does_not() {
        let (_tmp, storage, accounts) = accounts();
        let (_db_tmp, mut db) = test_db();
        let file = tempfile::NamedTempFile::new().unwrap();
        let cache_storage = but_forge_storage::Controller::from_path(file.path());
        refresh_cache_with_fetched(&mut db, REFERENCE, Some(vec![cache_check(1)]));
        for account in &accounts {
            let repo = repo(account.forge_name(), "forge.example.com");
            for preferred in std::iter::once(None).chain(accounts.iter().cloned().map(Some)) {
                assert_auth_error(
                    ci_checks_for_ref(preferred.clone(), &repo, &storage, REFERENCE, None)
                        .unwrap_err(),
                );
                for config in [
                    CacheConfig::CacheOnly,
                    CacheConfig::CacheWithFallback {
                        max_age_seconds: 300,
                    },
                ] {
                    let checks = ci_checks_for_ref_with_cache(
                        preferred.clone(),
                        &repo,
                        &cache_storage,
                        REFERENCE,
                        None,
                        &mut db,
                        Some(config),
                    )
                    .unwrap();
                    assert_eq!(
                        checks.iter().map(|check| check.id).collect::<Vec<_>>(),
                        vec![1],
                        "cache-only and fresh-cache reads must not touch account storage"
                    );
                }
            }
        }
        let gitbutler = repo(ForgeName::GitButler, "code.gitbutler.com");
        let error =
            ci_checks_for_ref(None, &gitbutler, &cache_storage, REFERENCE, None).unwrap_err();
        assert_eq!(
            error.to_string(),
            "Listing ci checks for forge GitButler is not implemented yet.",
            "unsupported forges must not touch account storage"
        );
    }

    fn cached_ids(db: &but_db::DbHandle) -> Vec<i64> {
        let mut ids: Vec<i64> = crate::db::ci_checks_from_cache(db, REFERENCE)
            .unwrap()
            .into_iter()
            .map(|c| c.id)
            .collect();
        ids.sort_unstable();
        ids
    }

    #[test]
    fn some_non_empty_result_replaces_the_cache() {
        let (_tmp, mut db) = test_db();
        refresh_cache_with_fetched(&mut db, REFERENCE, Some(vec![cache_check(1)]));

        let displayed = refresh_cache_with_fetched(
            &mut db,
            REFERENCE,
            Some(vec![cache_check(2), cache_check(3)]),
        );

        assert_eq!(displayed.len(), 2);
        assert_eq!(cached_ids(&db), vec![2, 3]);
    }

    #[test]
    fn some_empty_result_clears_the_cache() {
        let (_tmp, mut db) = test_db();
        refresh_cache_with_fetched(&mut db, REFERENCE, Some(vec![cache_check(1)]));

        // An authoritative empty list (e.g. a force-push to a commit with no CI)
        // replaces the cache.
        let displayed = refresh_cache_with_fetched(&mut db, REFERENCE, Some(Vec::new()));

        assert!(displayed.is_empty());
        assert!(
            cached_ids(&db).is_empty(),
            "an authoritative empty list should clear the cache"
        );
    }

    #[test]
    fn none_result_preserves_the_cache() {
        let (_tmp, mut db) = test_db();
        refresh_cache_with_fetched(&mut db, REFERENCE, Some(vec![cache_check(1)]));

        // An unresolvable ref shows "no checks" for display but must not wipe
        // the previously-good cache.
        let displayed = refresh_cache_with_fetched(&mut db, REFERENCE, None);

        assert!(displayed.is_empty(), "an unresolvable ref shows no checks");
        assert_eq!(
            cached_ids(&db),
            vec![1],
            "a transient unresolvable ref must not wipe the cache"
        );
    }

    #[test]
    fn checks_fetched_for_a_commit_are_cached_under_the_reference() {
        let (_tmp, mut db) = test_db();
        let fetched = CiCheck {
            reference: "deadbeef".into(),
            ..cache_check(1)
        };

        refresh_cache_with_fetched(&mut db, REFERENCE, Some(vec![fetched]));

        assert_eq!(
            cached_ids(&db),
            vec![1],
            "a fork review's checks, fetched by its head commit, must be found by its branch"
        );
    }

    #[test]
    fn azure_check_ids_differ_between_branches_sharing_a_commit() {
        let check = || but_azure::AzureCheck {
            key: "status/ci\u{1f}build".into(),
            name: "build".into(),
            description: None,
            state: but_azure::AzureCheckState::Succeeded,
            url: None,
            commit_hash: "deadbeef".into(),
            started_at: None,
            completed_at: None,
        };
        let first = CiCheck::from_azure(check(), "refs/heads/a".into());
        let second = CiCheck::from_azure(check(), "refs/heads/b".into());

        assert_ne!(
            first.id, second.id,
            "the cache's ids are unique across references, so a shared status needs one per branch"
        );
        assert_eq!(
            first.id,
            CiCheck::from_azure(check(), "refs/heads/a".into()).id
        );
    }
}

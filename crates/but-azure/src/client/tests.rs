use but_secret::Sensitive;

use super::*;

fn repo() -> AzureRepoRef {
    AzureRepoRef::from_owner_and_repo("contoso/Web App", "site").unwrap()
}

fn client() -> AzureClient {
    AzureClient::with_base_url(
        &crate::credential::AzureCredential::pat(Sensitive("token".to_owned())),
        "https://dev.azure.com/",
    )
    .unwrap()
}

#[test]
fn repo_ref_needs_organization_and_project() {
    let repo = repo();
    assert_eq!(repo.organization, "contoso");
    assert_eq!(repo.project, "Web App");
    assert_eq!(repo.repository, "site");
    assert!(AzureRepoRef::from_owner_and_repo("contoso", "site").is_err());
    assert!(AzureRepoRef::from_owner_and_repo("/project", "site").is_err());
    assert!(AzureRepoRef::from_owner_and_repo("org/project", "").is_err());
}

#[test]
fn urls_encode_each_segment() {
    let client = client();
    assert_eq!(
        client.git_url(&repo(), "/pullrequests"),
        "https://dev.azure.com/contoso/Web%20App/_apis/git/repositories/site/pullrequests"
    );
    assert_eq!(
        client.web_url(&repo()),
        "https://dev.azure.com/contoso/Web%20App/_git/site"
    );
}

#[test]
fn branch_names_become_full_refs() {
    assert_eq!(branch_ref("feature/x"), "refs/heads/feature/x");
    assert_eq!(branch_ref("refs/heads/feature/x"), "refs/heads/feature/x");
    assert_eq!(short_branch("refs/heads/feature/x"), "feature/x");
    assert_eq!(short_branch("refs/pull/1/merge"), "refs/pull/1/merge");
}

#[test]
fn long_descriptions_are_clamped() {
    assert!(matches!(clamp_description("short"), Cow::Borrowed("short")));
    let exact = "é".repeat(MAX_DESCRIPTION_CHARS);
    assert!(matches!(clamp_description(&exact), Cow::Borrowed(_)));
    let clamped = clamp_description(&"é".repeat(MAX_DESCRIPTION_CHARS + 1)).into_owned();
    assert_eq!(clamped.chars().count(), MAX_DESCRIPTION_CHARS);
    assert!(clamped.ends_with('…'));
}

#[test]
fn clamping_keeps_the_stack_footer_intact() {
    let footer = format!("{FOOTER_BOUNDARY_TOP}\nstack\n{FOOTER_BOUNDARY_BOTTOM}");
    let user = "u".repeat(MAX_DESCRIPTION_CHARS);
    for description in [format!("{user}\n\n{footer}"), format!("{footer}\n\n{user}")] {
        let clamped = clamp_description(&description).into_owned();
        assert_eq!(clamped.chars().count(), MAX_DESCRIPTION_CHARS);
        assert!(clamped.contains(&footer), "{clamped}");
        assert!(clamped.contains('…'));
    }
}

#[test]
fn only_the_newest_status_per_context_is_kept() {
    let statuses: Vec<ApiStatus> = serde_json::from_value(serde_json::json!([
        { "id": 1, "state": "pending", "context": { "name": "lint", "genre": "ci" } },
        { "id": 3, "state": "succeeded", "context": { "name": "lint", "genre": "ci" } },
        { "id": 2, "state": "failed", "context": { "name": "lint", "genre": "other" } },
    ]))
    .unwrap();
    let ids: Vec<_> = latest_statuses(statuses).iter().map(|s| s.id).collect();
    assert_eq!(ids, [2, 3]);
}

#[test]
fn reviews_with_the_same_source_branch_have_distinct_validation() {
    let pr = |number: i64, target: &str| -> ApiPullRequest {
        serde_json::from_value(serde_json::json!({
            "pullRequestId": number, "title": "change", "status": "active",
            "sourceRefName": "refs/heads/topic", "targetRefName": target
        }))
        .unwrap()
    };
    let prs = [pr(41, "refs/heads/main"), pr(42, "refs/heads/release")];
    assert_eq!(unique_pr(&prs), None);
    assert_eq!(unique_pr(&prs[..1]), Some(41));
    for number in [41, 42] {
        let reference = format!("refs/pull/{number}/merge");
        assert_eq!(validation_pr(&reference), Some(number));
        assert_eq!(
            build_refs(Some("refs/heads/topic"), Some(number))[1],
            reference
        );
    }
    assert_eq!(validation_pr("refs/heads/topic"), None);
}

#[test]
fn fork_builds_only_use_the_linked_validation_ref() {
    assert_eq!(build_refs(None, Some(42)), ["refs/pull/42/merge"]);
    assert_eq!(
        build_refs(Some("refs/heads/topic"), Some(42)),
        ["refs/heads/topic", "refs/pull/42/merge"]
    );
}

#[test]
fn builds_match_the_head_they_validated() {
    let pr_build: ApiBuild = serde_json::from_value(serde_json::json!({
        "id": 7,
        "sourceVersion": "mergecommit",
        "triggerInfo": { "pr.sourceSha": "ABC123" },
    }))
    .unwrap();
    assert!(pr_build.built_head("abc123"));
    assert!(!pr_build.built_head("mergecommit"));

    let branch_build: ApiBuild = serde_json::from_value(serde_json::json!({
        "id": 8,
        "sourceVersion": "abc123",
        "status": "completed",
        "result": "partiallySucceeded",
        "definition": { "id": 1, "name": "CI" },
        "_links": { "web": { "href": "https://example.com/build/8" } },
    }))
    .unwrap();
    assert!(branch_build.built_head("abc123"));
    let check = AzureCheck::from_build(branch_build, "abc123");
    assert_eq!(check.name, "CI");
    assert_eq!(check.state, AzureCheckState::PartiallySucceeded);
    assert_eq!(check.url.as_deref(), Some("https://example.com/build/8"));
}

#[test]
fn pull_requests_are_converted() {
    let api: ApiPullRequest = serde_json::from_value(serde_json::json!({
        "pullRequestId": 42,
        "title": "Add feature",
        "status": "completed",
        "isDraft": false,
        "closedDate": "2024-01-02T00:00:00Z",
        "createdBy": { "id": "guid-1", "displayName": "Ada", "uniqueName": "ada@contoso.com" },
        "reviewers": [{ "id": "guid-2", "displayName": "[Web App]\\Team", "uniqueName": "vstfs:///Classification/TeamProject/x\\Team", "isContainer": true }],
        "sourceRefName": "refs/heads/feature",
        "targetRefName": "refs/heads/main",
        "lastMergeSourceCommit": { "commitId": "abc" },
        "lastMergeCommit": { "commitId": "def" },
        "labels": [{ "name": "keep" }, { "name": "gone", "active": false }],
        "forkSource": { "repository": { "project": { "name": "Fork Project" } } },
    }))
    .unwrap();
    let pr = client().convert_pr(&repo(), api);
    assert_eq!(
        pr.html_url,
        "https://dev.azure.com/contoso/Web%20App/_git/site/pullrequest/42"
    );
    assert_eq!(pr.source_branch, "feature");
    assert_eq!(pr.target_branch, "main");
    assert_eq!(pr.source_commit, "abc");
    assert_eq!(pr.merge_commit.as_deref(), Some("def"));
    assert_eq!(pr.merged_at().as_deref(), Some("2024-01-02T00:00:00Z"));
    assert_eq!(pr.abandoned_at(), None);
    assert!(!pr.is_open());
    assert!(!pr.is_mergeable());
    assert_eq!(pr.labels, ["keep"]);
    assert!(pr.head_repo_is_fork);
    assert_eq!(pr.repo_owner.as_deref(), Some("contoso/Fork Project"));
    let author = pr.author.unwrap();
    assert_eq!(author.email.as_deref(), Some("ada@contoso.com"));
    assert_eq!(author.id, crate::stable_id_hash("guid-1"));
    assert!(pr.reviewers[0].is_group);
    assert_eq!(pr.reviewers[0].email, None);
}

#[test]
fn open_pull_requests_with_conflicts_or_drafts_are_not_mergeable() {
    let api = |merge_status: &str, draft: bool| -> ApiPullRequest {
        serde_json::from_value(serde_json::json!({
            "pullRequestId": 1,
            "title": "t",
            "status": "active",
            "isDraft": draft,
            "mergeStatus": merge_status,
            "sourceRefName": "refs/heads/a",
            "targetRefName": "refs/heads/main",
        }))
        .unwrap()
    };
    let client = client();
    assert!(
        client
            .convert_pr(&repo(), api("succeeded", false))
            .is_mergeable()
    );
    assert!(
        !client
            .convert_pr(&repo(), api("conflicts", false))
            .is_mergeable()
    );
    assert!(
        !client
            .convert_pr(&repo(), api("queued", false))
            .is_mergeable(),
        "the merge check is still running"
    );
    assert!(
        !client
            .convert_pr(&repo(), api("succeeded", true))
            .is_mergeable()
    );
}

#[test]
fn reruns_do_not_hide_a_failed_pipeline_on_the_next_page() -> Result<()> {
    let checks = paginated_builds(2, false)?;
    assert_eq!(checks.len(), 2);
    assert_eq!(checks[0].key, "build/102");
    assert_eq!(checks[1].state, AzureCheckState::Failed);
    Ok(())
}

#[test]
fn build_page_limit_preserves_results_and_marks_them_incomplete() -> Result<()> {
    let checks = paginated_builds(MAX_PAGES, true)?;
    assert_eq!(checks.len(), 3);
    assert_eq!(checks[0].state, AzureCheckState::Succeeded);
    assert_eq!(checks[1].state, AzureCheckState::Failed);
    assert_eq!(checks[2].state, AzureCheckState::Unknown);
    Ok(())
}

fn paginated_builds(pages: usize, more: bool) -> Result<Vec<AzureCheck>> {
    use std::{
        io::{BufRead, BufReader, Write},
        net::TcpListener,
    };
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let mut client = client();
    client.base_url = format!("http://{}", listener.local_addr()?);
    client.client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(5))
        .build()?;
    let server = std::thread::spawn(move || -> Result<()> {
        for page in 0..pages {
            let (mut socket, _) = listener.accept()?;
            socket.set_read_timeout(Some(Duration::from_secs(5)))?;
            let mut lines = BufReader::new(&socket).lines();
            let request = lines.next().unwrap()?;
            assert!(request.contains("minTime=2026-01-01T00%3A00%3A00Z"));
            if page > 0 {
                assert!(request.contains(&format!("continuationToken={page}")));
            }
            for line in lines {
                if line?.is_empty() {
                    break;
                }
            }
            let build = |id: i64, pipeline: i64, result: &str| {
                serde_json::json!({
                    "id": id, "definition": {"id": pipeline}, "sourceVersion": "abc",
                    "status": "completed", "result": result
                })
            };
            let header = if page + 1 < pages || more {
                format!("x-ms-continuationtoken: {}\r\n", page + 1)
            } else {
                String::new()
            };
            let builds = if page == 0 {
                (3..103)
                    .rev()
                    .map(|id| build(id, 1, "succeeded"))
                    .collect::<Vec<_>>()
            } else if page + 1 == pages {
                vec![build(2, 1, "failed"), build(1, 2, "failed")]
            } else {
                Vec::new()
            };
            let body = serde_json::json!({"value": builds}).to_string();
            write!(
                socket,
                "HTTP/1.1 200 OK\r\n{header}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )?;
        }
        Ok(())
    });
    let checks = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(client.builds_for_head(
            &repo(),
            "repo",
            Some("refs/heads/topic"),
            "abc",
            None,
            Some("2026-01-01T00:00:00Z"),
        ))?;
    server.join().unwrap()?;
    Ok(checks)
}

fn merge_policy(settings: serde_json::Value) -> ApiPolicyConfiguration {
    serde_json::from_value(serde_json::json!({
        "isEnabled": true, "isBlocking": true, "settings": settings
    }))
    .unwrap()
}

#[test]
fn default_merge_strategy_is_a_merge_commit_without_enforced_policy() {
    assert_eq!(permitted_merge_strategy(&[]), MergeStrategy::NoFastForward);
    let mut optional = merge_policy(serde_json::json!({"allowSquash": true}));
    optional.is_blocking = false;
    assert_eq!(
        permitted_merge_strategy(&[optional]),
        MergeStrategy::NoFastForward
    );
}

#[test]
fn default_merge_strategy_follows_the_policy() {
    let squash_or_rebase = merge_policy(serde_json::json!({
        "allowNoFastForward": false, "allowSquash": true, "allowRebase": true
    }));
    assert_eq!(
        permitted_merge_strategy(&[squash_or_rebase]),
        MergeStrategy::Squash
    );
    let rebase_only = merge_policy(serde_json::json!({"allowRebase": true}));
    let squash_or_rebase =
        merge_policy(serde_json::json!({"allowSquash": true, "allowRebase": true}));
    assert_eq!(
        permitted_merge_strategy(&[squash_or_rebase, rebase_only]),
        MergeStrategy::Rebase
    );
    let legacy_squash = merge_policy(serde_json::json!({"useSquashMerge": true}));
    assert_eq!(
        permitted_merge_strategy(&[legacy_squash]),
        MergeStrategy::Squash
    );
}

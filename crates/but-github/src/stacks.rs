//! GitHub's native stacked-pull-requests REST API.
//!
//! Native stacks are enabled per repository. Their API models a stack as pull request numbers
//! ordered from the review closest to the target branch to the review at the top.

use std::collections::BTreeMap;

use anyhow::{Context as _, Result, bail};
use serde::{Deserialize, Serialize};

use crate::client::{GitHubClient, MergePullRequestParams, response_error};

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct Stack {
    /// The repository-scoped number used to address the stack.
    pub number: i64,
    /// Member pull requests ordered bottom-to-top.
    pub pull_requests: Vec<StackPullRequest>,
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct StackPullRequest {
    pub number: i64,
    /// `open` or `closed`. GitHub keeps closed pull requests as stack members but refuses to
    /// register a new stack containing one.
    #[serde(default)]
    pub state: Option<String>,
}

impl StackPullRequest {
    pub fn is_closed(&self) -> bool {
        self.state.as_deref() == Some("closed")
    }
}

/// Whether the repository exposes GitHub's native stacks preview.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Availability<T> {
    Unsupported,
    Supported(T),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreparedPlan {
    pub plan: ReconcilePlan,
    /// Desired PRs that remain stack members after [`unstack_conflicting`]. GitHub rejects
    /// base-branch updates for them (HTTP 422), even when the requested base is unchanged.
    pub locked: Vec<i64>,
}

/// The native-stack membership mutation needed to reach a desired reviewed stack.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReconcilePlan {
    Noop,
    Create {
        desired: Vec<i64>,
    },
    Append {
        stack_number: i64,
        pull_requests: Vec<i64>,
    },
    Rebuild {
        stack_numbers: Vec<i64>,
        desired: Vec<i64>,
    },
    Dissolve {
        stack_numbers: Vec<i64>,
    },
}

impl ReconcilePlan {
    /// Native stack numbers that must be dissolved before PR targets are updated.
    pub fn stack_numbers_to_unstack(&self) -> &[i64] {
        match self {
            ReconcilePlan::Rebuild { stack_numbers, .. }
            | ReconcilePlan::Dissolve { stack_numbers } => stack_numbers,
            ReconcilePlan::Noop | ReconcilePlan::Create { .. } | ReconcilePlan::Append { .. } => {
                &[]
            }
        }
    }
}

/// Inspect native membership for every desired PR and calculate the required mutation.
///
/// Looking up every member is necessary when GitButler combines reviews that currently belong to
/// separate native stacks.
pub async fn prepare(
    preferred_account: Option<&crate::GithubAccountIdentifier>,
    owner: &str,
    repo: &str,
    desired: &[i64],
    storage: &but_forge_storage::Controller,
) -> Result<Availability<PreparedPlan>> {
    let gh = GitHubClient::from_storage(storage, preferred_account)?;
    let Some(existing) = gh.existing_stacks(owner, repo, desired).await? else {
        return Ok(Availability::Unsupported);
    };
    let plan = reconcile_plan(existing.clone(), desired);
    let locked = locked_members(&existing, &plan);
    Ok(Availability::Supported(PreparedPlan { plan, locked }))
}

/// Dissolve every native stack containing any of `pull_requests`.
///
/// Returns the dissolved stacks so callers can restore their membership if a
/// follow-up operation fails.
pub async fn dissolve(
    preferred_account: Option<&crate::GithubAccountIdentifier>,
    owner: &str,
    repo: &str,
    pull_requests: &[i64],
    storage: &but_forge_storage::Controller,
) -> Result<Availability<Vec<Stack>>> {
    let gh = GitHubClient::from_storage(storage, preferred_account)?;
    let Some(existing) = gh.existing_stacks(owner, repo, pull_requests).await? else {
        return Ok(Availability::Unsupported);
    };
    for stack in &existing {
        gh.unstack(owner, repo, stack.number)
            .await
            .with_context(|| format!("Failed to dissolve GitHub stack #{}", stack.number))?;
    }
    Ok(Availability::Supported(existing))
}

/// Register `pull_requests` (ordered bottom-to-top) as a native stack.
///
/// Used to restore membership removed by [`dissolve`] after a failed push. The PR bases must
/// already form the stacked chain.
pub async fn create(
    preferred_account: Option<&crate::GithubAccountIdentifier>,
    owner: &str,
    repo: &str,
    pull_requests: &[i64],
    storage: &but_forge_storage::Controller,
) -> Result<()> {
    let gh = GitHubClient::from_storage(storage, preferred_account)?;
    gh.create_stack(owner, repo, pull_requests)
        .await
        .context("Failed to create GitHub native stack")
}

/// Merge the native stack up to the pull request in `params`, which GitHub merges together with
/// every open one below it. `pull_requests` are the ones expected to merge, ordered
/// bottom-to-top and ending with that one.
///
/// Refuses unless GitHub has exactly these as a stack: it would merge a pull request outside of
/// one into the branch below it instead, and one in another stack along with others.
pub async fn merge(
    preferred_account: Option<&crate::GithubAccountIdentifier>,
    params: MergePullRequestParams<'_>,
    pull_requests: &[i64],
    storage: &but_forge_storage::Controller,
) -> Result<()> {
    GitHubClient::from_storage(storage, preferred_account)?
        .merge_stack(&params, pull_requests)
        .await
}

/// Whether merging `top` merges exactly `expected`, ordered bottom-to-top, by what GitHub has
/// as its `stacks`. The ones already closed or merged stay members, and don't merge again.
fn merges_exactly(stacks: &[Stack], top: i64, expected: &[i64]) -> bool {
    stacks.iter().any(|stack| {
        let members = &stack.pull_requests;
        (members.iter().position(|review| review.number == top)).is_some_and(|at| {
            (members.iter().take(at + 1))
                .filter(|review| !review.is_closed())
                .map(|review| review.number)
                .eq(expected.iter().copied())
        })
    })
}

impl GitHubClient {
    pub(crate) async fn merge_stack(
        &self,
        params: &MergePullRequestParams<'_>,
        pull_requests: &[i64],
    ) -> Result<()> {
        let stacks = self
            .stacks_for_pull_request(params.owner, params.repo, params.pr_number)
            .await?;
        let Some(stacks) = stacks else {
            bail!(
                "This repository doesn't have GitHub's stacked pull requests, so merge them one \
                 at a time from the bottom"
            );
        };
        if !merges_exactly(&stacks, params.pr_number, pull_requests) {
            bail!(
                "GitHub doesn't have these pull requests as one stack, so nothing was merged. \
                 Push the stack to update it there"
            );
        }
        self.merge_pull_request(params).await
    }

    async fn existing_stacks(
        &self,
        owner: &str,
        repo: &str,
        pull_requests: &[i64],
    ) -> Result<Option<Vec<Stack>>> {
        let mut existing = BTreeMap::new();
        for review_number in pull_requests {
            let Some(stacks) = self
                .stacks_for_pull_request(owner, repo, *review_number)
                .await
                .with_context(|| {
                    format!("Failed to inspect native stack membership for PR #{review_number}")
                })?
            else {
                return Ok(None);
            };
            for stack in stacks {
                existing.entry(stack.number).or_insert(stack);
            }
        }
        Ok(Some(existing.into_values().collect()))
    }
}

/// Dissolve native stacks that conflict with the desired stack shape.
pub async fn unstack_conflicting(
    preferred_account: Option<&crate::GithubAccountIdentifier>,
    owner: &str,
    repo: &str,
    plan: &ReconcilePlan,
    storage: &but_forge_storage::Controller,
) -> Result<()> {
    if plan.stack_numbers_to_unstack().is_empty() {
        return Ok(());
    }
    let gh = GitHubClient::from_storage(storage, preferred_account)?;
    for stack_number in plan.stack_numbers_to_unstack() {
        gh.unstack(owner, repo, *stack_number)
            .await
            .with_context(|| format!("Failed to dissolve GitHub stack #{stack_number}"))?;
    }
    Ok(())
}

/// Apply the create or append portion of a prepared plan after PR targets are correct.
pub async fn finish(
    preferred_account: Option<&crate::GithubAccountIdentifier>,
    owner: &str,
    repo: &str,
    plan: &ReconcilePlan,
    storage: &but_forge_storage::Controller,
) -> Result<()> {
    let gh = GitHubClient::from_storage(storage, preferred_account)?;
    match plan {
        ReconcilePlan::Noop | ReconcilePlan::Dissolve { .. } => Ok(()),
        ReconcilePlan::Create { desired } | ReconcilePlan::Rebuild { desired, .. } => gh
            .create_stack(owner, repo, desired)
            .await
            .context("Failed to create GitHub native stack"),
        ReconcilePlan::Append {
            stack_number,
            pull_requests,
        } => gh
            .add_to_stack(owner, repo, *stack_number, pull_requests)
            .await
            .with_context(|| format!("Failed to extend GitHub stack #{stack_number}")),
    }
}

/// Members of stacks the plan leaves in place; their bases cannot be changed on GitHub.
fn locked_members(existing: &[Stack], plan: &ReconcilePlan) -> Vec<i64> {
    let unstacked = plan.stack_numbers_to_unstack();
    existing
        .iter()
        .filter(|stack| !unstacked.contains(&stack.number))
        .flat_map(|stack| stack.pull_requests.iter().map(|review| review.number))
        .collect()
}

fn reconcile_plan(mut existing: Vec<Stack>, desired: &[i64]) -> ReconcilePlan {
    existing.sort_by_key(|stack| stack.number);
    let stack_numbers = existing
        .iter()
        .map(|stack| stack.number)
        .collect::<Vec<_>>();
    if desired.len() < 2 {
        return if stack_numbers.is_empty() {
            ReconcilePlan::Noop
        } else {
            ReconcilePlan::Dissolve { stack_numbers }
        };
    }
    if existing.is_empty() {
        return ReconcilePlan::Create {
            desired: desired.to_vec(),
        };
    }
    if existing.len() == 1 {
        let stack = &existing[0];
        let members = stack
            .pull_requests
            .iter()
            .map(|review| review.number)
            .collect::<Vec<_>>();
        if members == desired {
            return ReconcilePlan::Noop;
        }
        if desired.starts_with(&members) {
            return ReconcilePlan::Append {
                stack_number: stack.number,
                pull_requests: desired[members.len()..].to_vec(),
            };
        }
    }
    ReconcilePlan::Rebuild {
        stack_numbers,
        desired: desired.to_vec(),
    }
}

#[derive(Serialize)]
struct StackMembersBody<'a> {
    pull_requests: &'a [i64],
}

impl GitHubClient {
    /// `Ok(None)` means the repository does not expose the native stacks endpoint.
    async fn stacks_for_pull_request(
        &self,
        owner: &str,
        repo: &str,
        review_number: i64,
    ) -> Result<Option<Vec<Stack>>> {
        let response = self
            .client
            .get(format!("{}/repos/{owner}/{repo}/stacks", self.base_url))
            .query(&[("pull_request", review_number)])
            .send()
            .await?;
        if response.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(None);
        }
        if !response.status().is_success() {
            bail!(
                "Failed to list GitHub stacks: {}",
                response_error(response).await
            );
        }
        Ok(Some(response.json().await?))
    }

    async fn create_stack(&self, owner: &str, repo: &str, desired: &[i64]) -> Result<()> {
        let response = self
            .client
            .post(format!("{}/repos/{owner}/{repo}/stacks", self.base_url))
            .json(&StackMembersBody {
                pull_requests: desired,
            })
            .send()
            .await?;
        if !response.status().is_success() {
            bail!(
                "Failed to create GitHub stack: {}",
                response_error(response).await
            );
        }
        Ok(())
    }

    async fn add_to_stack(
        &self,
        owner: &str,
        repo: &str,
        stack_number: i64,
        pull_requests: &[i64],
    ) -> Result<()> {
        let response = self
            .client
            .post(format!(
                "{}/repos/{owner}/{repo}/stacks/{stack_number}/add",
                self.base_url
            ))
            .json(&StackMembersBody { pull_requests })
            .send()
            .await?;
        if !response.status().is_success() {
            bail!(
                "Failed to add to GitHub stack: {}",
                response_error(response).await
            );
        }
        Ok(())
    }

    async fn unstack(&self, owner: &str, repo: &str, stack_number: i64) -> Result<()> {
        let response = self
            .client
            .post(format!(
                "{}/repos/{owner}/{repo}/stacks/{stack_number}/unstack",
                self.base_url
            ))
            .send()
            .await?;
        if !response.status().is_success() {
            bail!(
                "Failed to unstack GitHub stack: {}",
                response_error(response).await
            );
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stack(number: i64, members: &[i64]) -> Stack {
        Stack {
            number,
            pull_requests: members
                .iter()
                .map(|number| StackPullRequest {
                    number: *number,
                    state: None,
                })
                .collect(),
        }
    }

    #[test]
    fn a_stack_merges_only_as_github_has_it() {
        let stacks = [stack(7, &[1, 2, 3])];
        assert!(merges_exactly(&stacks, 3, &[1, 2, 3]));
        assert!(
            merges_exactly(&stacks, 2, &[1, 2]),
            "the ones above it stay open"
        );
        assert!(
            !merges_exactly(&stacks, 3, &[2, 3]),
            "it would merge one that wasn't asked about"
        );
        assert!(!merges_exactly(&stacks, 3, &[2, 1, 3]), "another order");
        assert!(!merges_exactly(&[], 3, &[1, 2, 3]), "not a stack there");

        let mut landed = stack(7, &[1, 2, 3]);
        landed.pull_requests[0].state = Some("closed".into());
        assert!(
            merges_exactly(&[landed], 3, &[2, 3]),
            "one merged before stays a member"
        );
    }

    #[test]
    fn plans_creation_for_an_unregistered_stack() {
        assert_eq!(
            reconcile_plan(Vec::new(), &[1, 2, 3]),
            ReconcilePlan::Create {
                desired: vec![1, 2, 3]
            }
        );
    }

    #[test]
    fn exact_membership_is_a_noop() {
        assert_eq!(
            reconcile_plan(vec![stack(7, &[1, 2, 3])], &[1, 2, 3]),
            ReconcilePlan::Noop
        );
    }

    #[test]
    fn only_a_top_suffix_can_be_appended() {
        assert_eq!(
            reconcile_plan(vec![stack(7, &[1, 2])], &[1, 2, 3, 4]),
            ReconcilePlan::Append {
                stack_number: 7,
                pull_requests: vec![3, 4]
            }
        );
    }

    #[test]
    fn insertion_removal_and_reorder_rebuild_the_stack() {
        for (existing, desired) in [
            (vec![stack(7, &[1, 3])], vec![1, 2, 3]),
            (vec![stack(7, &[1, 2, 3])], vec![1, 3]),
            (vec![stack(7, &[1, 2, 3])], vec![3, 2, 1]),
        ] {
            assert_eq!(
                reconcile_plan(existing, &desired),
                ReconcilePlan::Rebuild {
                    stack_numbers: vec![7],
                    desired
                }
            );
        }
    }

    #[test]
    fn combining_native_stacks_dissolves_all_of_them() {
        assert_eq!(
            reconcile_plan(vec![stack(7, &[1, 2]), stack(9, &[3, 4])], &[1, 2, 3, 4]),
            ReconcilePlan::Rebuild {
                stack_numbers: vec![7, 9],
                desired: vec![1, 2, 3, 4]
            }
        );
    }

    #[test]
    fn surviving_members_stay_base_locked() {
        // Noop keeps the whole stack registered, so every member's base stays locked.
        let existing = vec![stack(7, &[1, 2, 3])];
        let plan = reconcile_plan(existing.clone(), &[1, 2, 3]);
        assert_eq!(
            locked_members(&existing, &plan),
            vec![1, 2, 3],
            "an unchanged native stack keeps every base locked"
        );

        // Append keeps the existing prefix registered; only the new suffix may be retargeted.
        let existing = vec![stack(7, &[1, 2])];
        let plan = reconcile_plan(existing.clone(), &[1, 2, 3, 4]);
        assert_eq!(
            locked_members(&existing, &plan),
            vec![1, 2],
            "appending locks only the pre-existing members"
        );
    }

    #[test]
    fn dissolved_and_unregistered_members_are_not_locked() {
        // Rebuild dissolves every conflicting stack first, freeing all bases.
        let existing = vec![stack(7, &[1, 2, 3])];
        let plan = reconcile_plan(existing.clone(), &[3, 2, 1]);
        assert_eq!(
            locked_members(&existing, &plan),
            Vec::<i64>::new(),
            "a rebuild dissolves membership before bases change"
        );

        // No registered stacks means nothing is locked, including singletons.
        assert_eq!(
            locked_members(&[], &reconcile_plan(Vec::new(), &[1])),
            Vec::<i64>::new(),
            "unregistered reviews have no base lock"
        );
    }

    #[test]
    fn singleton_reviews_are_not_native_stacks() {
        assert_eq!(
            reconcile_plan(vec![stack(7, &[1, 2])], &[1]),
            ReconcilePlan::Dissolve {
                stack_numbers: vec![7]
            }
        );
        assert_eq!(reconcile_plan(Vec::new(), &[1]), ReconcilePlan::Noop);
    }
}

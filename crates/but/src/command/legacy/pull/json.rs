use serde::Serialize;

/// The output of `but pull --check --json` and `but fetch --json`.
#[derive(Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PullCheckOutput {
    /// The target branch the workspace is based on.
    pub base_branch: BaseBranchInfo,
    /// The commits on the target branch that the workspace doesn't have yet.
    pub upstream_commits: UpstreamInfo,
    /// The branches that pulling would update, and how.
    pub branch_statuses: Vec<BranchStatusInfo>,
    /// Whether pulling would change nothing.
    pub up_to_date: bool,
    /// Whether pulling would cause conflicts in the worktree.
    pub has_worktree_conflicts: bool,
}

/// The target branch in the output of `but pull --check --json`.
#[derive(Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub(crate) struct BaseBranchInfo {
    /// The name of the target branch.
    pub name: String,
    /// The name of the remote of the target branch, null when it has no upstream.
    pub remote_name: Option<String>,
    /// The full hash of the commit the workspace is based on.
    pub base_sha: String,
    /// The full hash of the current tip of the target branch.
    pub current_sha: String,
}

/// The incoming commits in the output of `but pull --check --json`.
#[derive(Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub(crate) struct UpstreamInfo {
    /// The number of incoming commits.
    pub count: usize,
    /// The incoming commits.
    pub commits: Vec<UpstreamCommit>,
}

/// An incoming commit in the output of `but pull --check --json`.
#[derive(Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub(crate) struct UpstreamCommit {
    /// The full hash of the commit.
    pub id: String,
    /// The full commit message.
    pub description: String,
    /// The name of the commit author.
    pub author_name: String,
}

/// A branch in the output of `but pull --check --json`.
#[derive(Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub(crate) struct BranchStatusInfo {
    /// The name of the branch.
    pub name: String,
    /// What pulling would do to the branch: `updatable`, `integrated` or `conflicted`.
    pub status: String,
    /// Whether the branch can still be rebased, set only for conflicted branches.
    pub rebasable: Option<bool>,
}

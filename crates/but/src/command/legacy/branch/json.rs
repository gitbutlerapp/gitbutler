use serde::Serialize;

/// The output of `but branch list --json`.
#[derive(Debug, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct BranchListOutput {
    /// The stacks applied in the workspace.
    pub applied_stacks: Vec<StackOutput>,
    /// The branches not applied in the workspace, most recently changed first.
    pub branches: Vec<BranchOutput>,
    /// Whether the list of unapplied branches was truncated. Pass `--all` to see them all.
    pub has_more_branches: bool,
}

/// A stack applied in the workspace.
#[derive(Debug, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct StackOutput {
    /// The stack ID, omitted when the stack has none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub heads: Vec<BranchHeadOutput>,
}

/// A branch in an applied stack.
#[derive(Debug, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct BranchHeadOutput {
    pub name: String,
    pub reviews: Vec<ReviewOutput>,
    /// Last commit timestamp in milliseconds since epoch
    pub last_commit_at: u128,
    /// Number of commits ahead of the base branch, null with `--no-ahead`
    pub commits_ahead: Option<usize>,
    pub last_author: AuthorOutput,
    /// Whether the branch merges cleanly into upstream, omitted with `--no-check`
    #[serde(skip_serializing_if = "Option::is_none")]
    pub merges_cleanly: Option<bool>,
}

/// A branch not applied in the workspace.
#[derive(Debug, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct BranchOutput {
    pub name: String,
    pub reviews: Vec<ReviewOutput>,
    /// Whether the branch exists locally, as opposed to only on a remote.
    pub has_local: bool,
    /// Last commit timestamp in milliseconds since epoch
    pub last_commit_at: u128,
    /// Number of commits ahead of the base branch, null with `--no-ahead`
    pub commits_ahead: Option<usize>,
    pub last_author: AuthorOutput,
    /// Whether the branch merges cleanly into upstream, omitted with `--no-check`
    #[serde(skip_serializing_if = "Option::is_none")]
    pub merges_cleanly: Option<bool>,
}

/// The author of the last commit of a branch.
#[derive(Debug, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AuthorOutput {
    pub name: Option<String>,
    pub email: Option<String>,
}

/// A review, such as a pull request, of a branch.
#[derive(Debug, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ReviewOutput {
    pub number: u64,
    pub url: String,
}

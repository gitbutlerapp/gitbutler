use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result};
use but_api_macros::but_api;
use but_askpass as askpass;
use but_core::DiffSpec;
use but_ctx::Context;

pub use gitbutler_git::{clone_directory_name, git_failure};
use gitbutler_repo::{
    FileInfo, RepoCommands,
    hooks::{self, HookResult, MessageHookResult},
};
use tracing::instrument;

pub mod json {
    use serde::Serialize;

    /// File contents and metadata suitable for display in a frontend.
    #[derive(Debug, Serialize)]
    #[cfg_attr(feature = "export-schema", derive(schemars::JsonSchema))]
    #[serde(rename_all = "camelCase")]
    pub struct FileInfo {
        /// File content, base64 encoded when `mime_type` is present.
        pub content: Option<String>,
        /// The basename derived from the relative path.
        pub file_name: String,
        /// The decoded content size in bytes.
        pub size: Option<usize>,
        /// The inferred MIME type for binary displayable content.
        pub mime_type: Option<String>,
    }

    #[cfg(feature = "export-schema")]
    but_schemars::register_sdk_type!(FileInfo);

    impl From<gitbutler_repo::FileInfo> for FileInfo {
        fn from(value: gitbutler_repo::FileInfo) -> Self {
            Self {
                content: value.content,
                file_name: value.file_name,
                size: value.size,
                mime_type: value.mime_type,
            }
        }
    }
}

#[but_api]
#[instrument(err(Debug))]
pub fn check_signing_settings(ctx: &Context) -> Result<bool> {
    ctx.check_signing_settings()
}

/// NOTE: this function currently needs a tokio runtime to work.
#[but_api]
#[instrument(err(Debug))]
pub async fn git_clone_repository(repository_url: String, target_dir: PathBuf) -> Result<()> {
    let work_dir = target_dir.parent().unwrap_or(Path::new("."));
    git_clone_repository_from(&repository_url, &target_dir, work_dir, false).await
}

/// Like [`git_clone_repository()`], but resolve a relative `repository_url` against `work_dir`.
/// With `inherit_stderr`, Git writes to this process's stderr, to show its progress in a terminal.
pub async fn git_clone_repository_from(
    repository_url: &str,
    target_dir: &Path,
    work_dir: &Path,
    inherit_stderr: bool,
) -> Result<()> {
    let handle_prompt = if askpass::get_broker().is_some() {
        Some(|prompt: String| handle_git_prompt_clone(prompt, repository_url.to_owned()))
    } else {
        None
    };

    gitbutler_git::clone(
        repository_url,
        target_dir,
        work_dir,
        gitbutler_git::tokio::TokioExecutor { inherit_stderr },
        handle_prompt,
    )
    .await?;
    Ok(())
}

async fn handle_git_prompt_clone(prompt: String, url: String) -> Option<String> {
    tracing::info!("received prompt for clone of {url}: {prompt:?}");
    askpass::get_broker()
        .expect("askpass broker must be initialized")
        .submit_prompt(prompt, askpass::Context::Clone { url })
        .await
}

#[but_api(json::FileInfo)]
#[instrument(err(Debug))]
pub fn get_workspace_file(ctx: &Context, relative_path: String) -> Result<FileInfo> {
    ctx.read_file_from_workspace(relative_path.as_ref())
}

/// Retrieves file content directly from a Git blob object by its blob ID.
///
/// This function is used for displaying image diff previews when the file
/// isn't available in the current workspace or a specific commit (e.g., for
/// deleted files or when comparing against a previous state).
///
/// # Arguments
/// * `blob_id` - Git blob object ID as a hexadecimal string
#[but_api(json::FileInfo)]
#[instrument(err(Debug))]
pub fn get_blob_file(
    ctx: &but_ctx::Context,
    relative_path: String,
    blob_id: gix::ObjectId,
) -> Result<FileInfo> {
    let repo = ctx.repo.get()?;
    let object = repo.find_object(blob_id).context("Failed to find blob")?;
    let blob = object.try_into_blob().context("Object is not a blob")?;
    Ok(FileInfo::from_content(relative_path.as_ref(), &blob.data))
}

#[but_api]
#[instrument(err(Debug))]
pub fn pre_commit_hook_diffspecs(
    ctx: &but_ctx::Context,
    changes: Vec<DiffSpec>,
) -> Result<HookResult> {
    // Building the tree and swapping the index cost time, so do neither without a hook.
    if !hooks::has_pre_commit(ctx)? {
        return Ok(HookResult::NotConfigured);
    }
    let repo = ctx.repo.get()?;
    let head = repo
        .head_tree_id_or_empty()
        .context("Failed to get head tree")?;

    let context_lines = ctx.settings.context_lines;

    let mut changes = changes.into_iter().map(Ok).collect::<Vec<_>>();

    let (new_tree, ..) =
        but_core::tree::apply_worktree_changes(head.detach(), &repo, &mut changes, context_lines)?;

    hooks::pre_commit_with_tree(ctx, new_tree.detach())
}
#[but_api]
#[instrument(err(Debug))]
pub fn post_commit_hook(ctx: &but_ctx::Context) -> Result<HookResult> {
    gitbutler_repo::hooks::post_commit(ctx)
}

#[but_api]
#[instrument(err(Debug))]
pub fn message_hook(ctx: &but_ctx::Context, message: String) -> Result<MessageHookResult> {
    gitbutler_repo::hooks::commit_msg(ctx, message)
}

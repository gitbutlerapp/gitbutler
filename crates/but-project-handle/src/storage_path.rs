use std::{
    borrow::Cow,
    path::{Component, Path, PathBuf},
};

use anyhow::{Context as _, bail};
use but_path::AppChannel;

use crate::ProjectHandle;

/// Return the config key used to customize the GitButler storage path for the current app channel.
pub fn storage_path_config_key() -> &'static str {
    storage_path_config_key_for_channel(&AppChannel::new())
}

/// Return the config key used to customize the GitButler storage path for `channel`.
pub fn storage_path_config_key_for_app_channel(channel: AppChannel) -> &'static str {
    storage_path_config_key_for_channel(&channel)
}

/// Return the path where per-project GitButler data should be stored for `repo`.
pub fn gitbutler_storage_path(repo: &gix::Repository) -> anyhow::Result<PathBuf> {
    gitbutler_storage_path_for_channel(repo, AppChannel::new())
}

/// Return the path where per-project GitButler data should be stored for `repo` and `channel`.
pub fn gitbutler_storage_path_for_channel(
    repo: &gix::Repository,
    channel: AppChannel,
) -> anyhow::Result<PathBuf> {
    let git_dir = repo.git_dir();
    let storage_key = storage_path_config_key_for_channel(&channel);

    match repo.config_snapshot().trusted_path(storage_key) {
        Ok(Some(path)) => resolve_configured_storage_path(git_dir, path.as_ref()),
        Err(err) => Err(err).with_context(|| format!("{storage_key} contains an invalid path")),
        Ok(None) => Ok(git_dir.join(DEFAULT_STORAGE_DIR_NAME)),
    }
}

fn resolve_configured_storage_path(
    git_dir: &Path,
    configured_path: &Path,
) -> anyhow::Result<PathBuf> {
    let mut storage_path = gix::path::normalize(configured_path.into(), git_dir)
        .unwrap_or(Cow::Borrowed(configured_path))
        .into_owned();
    if storage_path.is_relative() {
        storage_path = git_dir.join(storage_path);
    }
    if let Some(relative_to_git_dir) = storage_path_relative_to_git_dir(git_dir, &storage_path)? {
        validate_in_git_storage_path(&relative_to_git_dir, &storage_path)?;
        return Ok(storage_path);
    }

    let project_handle = ProjectHandle::from_path(git_dir)?;
    let storage_path = storage_path.join(project_handle.to_string());
    tracing::trace!(
        storage_path = %storage_path.display(),
        config_key = %storage_path_config_key(),
        "Resolved GitButler storage path; set this config key to override"
    );
    Ok(storage_path)
}

/// Return the `storage_path` as relative to `git_dir` if it is contained inside of it.
fn storage_path_relative_to_git_dir(
    git_dir: &Path,
    storage_path: &Path,
) -> anyhow::Result<Option<PathBuf>> {
    if let Ok(relative) = storage_path.strip_prefix(git_dir) {
        return Ok(Some(relative.to_owned()));
    }

    let gitdir_real = gix::path::realpath(git_dir)?;
    Ok(storage_path
        .strip_prefix(&gitdir_real)
        .ok()
        .map(Path::to_owned))
}

/// Only accept `storage_path_relative_to_git_dir` if it's a top-level `gitbutler` directory.
/// Use `storage_path` to format error messages.
fn validate_in_git_storage_path(
    storage_path_relative_to_git_dir: &Path,
    storage_path: &Path,
) -> anyhow::Result<()> {
    let Some(Component::Normal(top_level_dir)) =
        storage_path_relative_to_git_dir.components().next()
    else {
        bail!(
            "configured storage path '{}' resolves to '.git' itself; choose a dedicated GitButler directory instead",
            storage_path.display()
        );
    };

    if !top_level_dir
        .to_string_lossy()
        .get(..DEFAULT_STORAGE_DIR_NAME.len())
        .is_some_and(|name| name.eq_ignore_ascii_case(DEFAULT_STORAGE_DIR_NAME))
    {
        bail!(
            "configured storage path '{}' resolves inside '.git' but not under a top-level 'gitbutler*' directory",
            storage_path.display()
        );
    }

    Ok(())
}

/// Name of the default GitButler storage directory inside the git dir.
pub const DEFAULT_STORAGE_DIR_NAME: &str = "gitbutler";

/// Application files observed directly in the project storage directory.
pub const COMMENTS_FILE: &str = "comments.json";
/// Metadata for the active edit-mode session.
pub const EDIT_MODE_FILE: &str = "edit_mode_metadata.toml";

/// Changes without a reliably observable local file. SQLite WAL writes need not
/// produce an event at commit time, and remote mutations need not touch Git at all.
#[derive(Clone, Copy, Debug)]
pub enum ProjectSignal {
    /// Persisted workspace metadata or branch order.
    Workspace,
    /// The active set of linked worktrees changed without a Git registration change.
    Worktrees,
    /// A review changed on the forge.
    Forge,
}

/// Identity written into project signals so a watcher can skip its own writes.
pub fn process_sentinel_token() -> String {
    std::process::id().to_string()
}

impl ProjectSignal {
    /// File in the configured project storage directory.
    pub fn file_name(self) -> &'static str {
        match self {
            Self::Workspace => "WORKSPACE_CHANGED",
            Self::Worktrees => "WORKTREES_CHANGED",
            Self::Forge => "FORGE_CHANGED",
        }
    }

    /// Notify watchers after a successful mutation. Never initialize project storage
    /// or fail a completed operation just to deliver a notification.
    pub fn write(self, storage_dir: &Path) {
        let path = storage_dir.join(self.file_name());
        let mut token = process_sentinel_token();
        if matches!(self, Self::Forge) {
            // Recovery and ancestor events can replay the path. Only a new token
            // should cause another network request, even for the same writer.
            token.push(':');
            token.push_str(&uuid::Uuid::new_v4().to_string());
        }
        if let Err(err) = std::fs::write(&path, token) {
            tracing::warn!(?path, %err, "failed to write project signal");
        }
    }
}

fn storage_path_config_key_for_channel(channel: &AppChannel) -> &'static str {
    match channel {
        AppChannel::Release => "gitbutler.storagePath",
        AppChannel::Nightly => "gitbutler.nightly.storagePath",
        AppChannel::Dev => "gitbutler.dev.storagePath",
    }
}

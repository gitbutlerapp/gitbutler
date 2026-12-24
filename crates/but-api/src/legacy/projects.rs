use std::path::{Path, PathBuf};

use anyhow::{Result, anyhow};
use but_api_macros::but_api;
use but_ctx::{Context, ProjectHandleOrLegacyProjectId};
use but_error::Code;
use tracing::instrument;

#[but_api]
#[instrument(err(Debug))]
pub fn update_project(
    project: gitbutler_project::UpdateRequest,
) -> Result<gitbutler_project::api::Project> {
    Ok(gitbutler_project::update(project)?.into())
}

/// The stored project fields a settings UI can change. An absent field is left alone.
///
/// A transport DTO rather than [`gitbutler_project::UpdateRequest`], which reaches into
/// `ApiProject`, `FetchResult` and `ForgeUser` and carries fetch bookkeeping no settings
/// screen should be able to write.
#[derive(Debug, Clone, Default, serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", default)]
pub struct ProjectSettingsUpdate {
    pub title: Option<String>,
    pub description: Option<String>,
    pub force_push_protection: Option<bool>,
    pub omit_certificate_check: Option<bool>,
}
but_schemars::register_sdk_type!(ProjectSettingsUpdate);

/// Change the stored settings of a project, leaving absent fields as they were.
#[but_api]
#[instrument(err(Debug))]
pub fn update_project_settings(
    project_id: ProjectHandleOrLegacyProjectId,
    settings: ProjectSettingsUpdate,
) -> Result<()> {
    gitbutler_project::update(gitbutler_project::UpdateRequest {
        title: settings.title,
        description: settings.description,
        force_push_protection: settings.force_push_protection,
        omit_certificate_check: settings.omit_certificate_check,
        ..gitbutler_project::UpdateRequest::default_with_id(project_id)
    })?;
    Ok(())
}

/// Adds an existing git repository as a GitButler project.
/// `path` is the Git repository to remember as project.
#[but_api(json::AddProjectOutcome)]
#[instrument(err(Debug))]
pub fn add_project(path: String) -> Result<gitbutler_project::AddProjectOutcome> {
    gitbutler_project::add(&path)
}

/// Add a project by a given path.
/// It will look for other existing projects and try to match the path
/// to them, allowing to open projects from paths within the repository.
#[but_api]
#[instrument(err(Debug))]
pub fn add_project_best_effort(path: PathBuf) -> Result<gitbutler_project::AddProjectOutcome> {
    gitbutler_project::add_with_best_effort(&path)
}

#[but_api]
#[instrument(err(Debug))]
pub fn get_project(
    project_id: ProjectHandleOrLegacyProjectId,
    no_validation: Option<bool>,
) -> Result<gitbutler_project::api::Project> {
    let no_validation = no_validation.unwrap_or(false);
    match project_id {
        ProjectHandleOrLegacyProjectId::ProjectHandle(handle) => {
            if no_validation {
                let project = gitbutler_project::get_raw(
                    ProjectHandleOrLegacyProjectId::ProjectHandle(handle),
                )?
                .migrated()?
                .into();
                Ok(project)
            } else {
                Ok(gitbutler_project::get_validated(
                    ProjectHandleOrLegacyProjectId::ProjectHandle(handle),
                )?
                .into())
            }
        }
        ProjectHandleOrLegacyProjectId::LegacyProjectId(project_id) => Ok(if no_validation {
            gitbutler_project::get_raw(ProjectHandleOrLegacyProjectId::LegacyProjectId(project_id))?
                .migrated()?
                .into()
        } else {
            gitbutler_project::get_validated(ProjectHandleOrLegacyProjectId::LegacyProjectId(
                project_id,
            ))?
            .into()
        }),
    }
}

/// List all stored projects, skipping those that fail to migrate.
/// Deleted temporary repositories are removed from the stored projects first.
#[but_api]
#[instrument(err(Debug))]
pub fn list_projects() -> Result<Vec<gitbutler_project::api::Project>> {
    if let Err(err) = gitbutler_project::forget_deleted_temp_projects() {
        tracing::warn!(?err, "Failed to remove deleted temporary repositories");
    }
    gitbutler_project::assure_app_can_startup_or_fix_it(
        gitbutler_project::dangerously_list_projects_without_migration(),
    )
    .map(|projects| {
        projects
            .into_iter()
            .map(|project| project.migrated().map(Into::into))
            .filter_map(|res| match res {
                Ok(p) => Some(p),
                Err(err) => {
                    tracing::warn!(?err, "Skipping over project as it failed migration");
                    None
                }
            })
            .collect()
    })
}

#[but_api]
#[instrument(err(Debug))]
pub fn delete_project(project_id: ProjectHandleOrLegacyProjectId) -> Result<()> {
    delete_project_at_app_data_dir(but_path::app_data_dir()?, project_id)
}

fn delete_project_at_app_data_dir(
    app_data_dir: impl AsRef<Path>,
    project_id: ProjectHandleOrLegacyProjectId,
) -> Result<()> {
    gitbutler_project::delete_with_path(app_data_dir, project_id)
}

/// Prepare an already-known project for activation in the UI or server.
///
/// This repairs missing target metadata in freshly selected storage locations.
pub fn prepare_project_for_activation(ctx: &mut Context) -> Result<()> {
    assure_repo_ownership(&*ctx.repo.get()?)?;
    let _guard = ctx.exclusive_worktree_access();
    gitbutler_branch_actions::base::bootstrap_default_target_if_missing(ctx)?;
    Ok(())
}

// TODO(gix): remove this once there is no `git2` as `gix` provides safety by not trusting Git configuration instead.
fn assure_repo_ownership(repo: &gix::Repository) -> Result<()> {
    if repo.git_dir_trust() == gix::sec::Trust::Full {
        return Ok(());
    }

    let path = repo.workdir().unwrap_or(repo.git_dir());
    Err(anyhow!(
        "The git directory is considered unsafe as it's not owned by the current user. Use `git config --global --add safe.directory '{}'` to allow it",
        path.display()
    )
    .context(Code::RepoOwnership))
}

#[but_api]
#[instrument(err(Debug))]
pub fn is_gerrit(ctx: &but_ctx::Context) -> Result<bool> {
    let repo = ctx.repo.get()?;
    Ok(
        gitbutler_project::gerrit::is_used_by_default_remote(&repo).unwrap_or_else(|err| {
            tracing::debug!(?err, "Gerrit detection failed");
            false
        }),
    )
}

pub mod json {
    /// Result of adding a local repository as a project.
    #[derive(serde::Serialize)]
    #[cfg_attr(feature = "export-schema", derive(schemars::JsonSchema))]
    #[serde(rename_all = "camelCase", tag = "type", content = "subject")]
    pub enum AddProjectOutcome {
        /// The repository was added.
        Added(gitbutler_project::api::Project),
        /// The repository was already configured.
        AlreadyExists(gitbutler_project::api::Project),
        /// The selected path does not exist.
        PathNotFound,
        /// The selected path is not a directory.
        NotADirectory,
        /// Bare repositories are not supported.
        BareRepository,
        /// Only main worktrees are supported.
        NonMainWorktree,
        /// The repository has no worktree.
        NoWorkdir,
        /// The repository has no `.git` directory.
        NoDotGitDirectory,
        /// Reftable reference storage is not supported.
        ReftableRefFormatUnsupported,
        /// The selected directory is not a Git repository.
        NotAGitRepository(String),
    }
    #[cfg(feature = "export-schema")]
    but_schemars::register_sdk_type!(AddProjectOutcome);

    impl From<gitbutler_project::AddProjectOutcome> for AddProjectOutcome {
        fn from(value: gitbutler_project::AddProjectOutcome) -> Self {
            use gitbutler_project::AddProjectOutcome as Domain;

            match value {
                Domain::Added(project) => Self::Added(project.into()),
                Domain::AlreadyExists(project) => Self::AlreadyExists(project.into()),
                Domain::PathNotFound => Self::PathNotFound,
                Domain::NotADirectory => Self::NotADirectory,
                Domain::BareRepository => Self::BareRepository,
                Domain::NonMainWorktree => Self::NonMainWorktree,
                Domain::NoWorkdir => Self::NoWorkdir,
                Domain::NoDotGitDirectory => Self::NoDotGitDirectory,
                Domain::ReftableRefFormatUnsupported => Self::ReftableRefFormatUnsupported,
                Domain::NotAGitRepository(error) => Self::NotAGitRepository(error),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delete_project_is_idempotent() -> Result<()> {
        but_testsupport::isolated_app_data_dir(|| -> Result<()> {
            let app_data_dir = but_path::app_data_dir()?;
            let repo_dir = tempfile::tempdir()?;
            gix::init(repo_dir.path())?;
            let project = gitbutler_project::add_at_app_data_dir(&app_data_dir, repo_dir.path())?
                .unwrap_project();
            let project_id = project.id;

            delete_project_at_app_data_dir(&app_data_dir, project_id.clone())?;
            delete_project_at_app_data_dir(&app_data_dir, project_id.clone())?;

            assert!(gitbutler_project::get(project_id).is_err());
            Ok(())
        })
    }

    #[test]
    fn list_projects_removes_deleted_temp_repos_only() -> Result<()> {
        but_testsupport::isolated_app_data_dir(|| -> Result<()> {
            let add = |repo: &gix::Repository| -> Result<_> {
                let worktree_dir = repo.workdir().expect("non-bare");
                Ok(gitbutler_project::add(worktree_dir)?.unwrap_project())
            };
            let (deleted, deleted_dir) = but_testsupport::writable_scenario("checkout-head-info");
            add(&deleted)?;
            deleted_dir.close()?;
            let (present, _present_dir) = but_testsupport::writable_scenario("checkout-head-info");
            let present = add(&present)?;

            let unplugged = "00000000-0000-0000-0000-000000000001";
            let projects_file = but_path::app_data_dir()?.join("projects.json");
            let mut projects: Vec<serde_json::Value> =
                serde_json::from_slice(&std::fs::read(&projects_file)?)?;
            projects.push(serde_json::json!({
                "id": unplugged,
                "title": "unplugged",
                "path": "/unplugged-drive/repo",
                "git_dir": "/unplugged-drive/repo/.git",
            }));
            std::fs::write(&projects_file, serde_json::to_vec(&projects)?)?;

            let listed: Vec<_> = list_projects()?
                .into_iter()
                .map(|project| gitbutler_project::Project::from(project).id.to_string())
                .collect();
            assert_eq!(
                listed,
                [present.id.to_string(), unplugged.into()],
                "a repository missing outside of temporary directories may come back"
            );
            let stored: Vec<_> = gitbutler_project::dangerously_list_projects_without_migration()?
                .into_iter()
                .map(|project| project.id.to_string())
                .collect();
            assert_eq!(stored, listed, "what isn't listed isn't stored anymore");
            Ok(())
        })
    }
}

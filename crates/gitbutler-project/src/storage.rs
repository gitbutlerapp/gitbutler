use std::path::PathBuf;

use anyhow::{Context as _, Result};
use but_core::sync::LockFile;
use serde::Deserialize;

use crate::{
    ApiProject, FetchResult, Project, ProjectHandleOrLegacyProjectId,
    controller::find_existing_project_by_git_dir,
};

const PROJECTS_FILE: &str = "projects.json";

#[derive(Debug, Clone)]
pub(crate) struct Storage {
    inner: but_utils::Storage,
    data_dir: PathBuf,
}

#[derive(Debug, Deserialize, Clone)]
pub struct UpdateRequest {
    pub id: ProjectHandleOrLegacyProjectId,
    pub title: Option<String>,
    pub description: Option<String>,
    pub git_dir: Option<PathBuf>,
    pub path: Option<PathBuf>,
    pub api: Option<ApiProject>,
    #[serde(default = "default_false")]
    pub unset_api: bool,
    pub gitbutler_data_last_fetched: Option<FetchResult>,
    pub ok_with_force_push: Option<bool>,
    pub force_push_protection: Option<bool>,
    pub husky_hooks_enabled: Option<bool>,
    pub project_data_last_fetched: Option<FetchResult>,
    pub omit_certificate_check: Option<bool>,
    pub use_diff_context: Option<bool>,
    pub snapshot_lines_threshold: Option<usize>,
    pub forge_override: Option<String>,
    #[serde(default = "default_false")]
    pub unset_forge_override: bool,
    pub preferred_forge_user: Option<but_forge::ForgeUser>,
}

impl UpdateRequest {
    /// A way to default the project data, while making its project ID explicit.
    pub fn default_with_id(id: ProjectHandleOrLegacyProjectId) -> Self {
        Self {
            id,
            title: None,
            description: None,
            git_dir: None,
            path: None,
            api: None,
            unset_api: false,
            gitbutler_data_last_fetched: None,
            ok_with_force_push: None,
            force_push_protection: None,
            husky_hooks_enabled: None,
            project_data_last_fetched: None,
            omit_certificate_check: None,
            use_diff_context: None,
            snapshot_lines_threshold: None,
            forge_override: None,
            unset_forge_override: false,
            preferred_forge_user: None,
        }
    }
}

impl From<Project> for UpdateRequest {
    fn from(
        Project {
            id,
            title,
            description,
            worktree_dir,
            git_dir,
            ok_with_force_push,
            force_push_protection,
            husky_hooks_enabled,
            api,
            gitbutler_data_last_fetch,
            project_data_last_fetch,
            omit_certificate_check,
            snapshot_lines_threshold,
            forge_override,
            preferred_forge_user,
        }: Project,
    ) -> Self {
        UpdateRequest {
            id,
            title: Some(title),
            description,
            path: Some(worktree_dir),
            git_dir: Some(git_dir),
            api,
            unset_api: false,
            gitbutler_data_last_fetched: gitbutler_data_last_fetch,
            ok_with_force_push: Some(ok_with_force_push.into()),
            force_push_protection: Some(force_push_protection),
            husky_hooks_enabled: Some(husky_hooks_enabled),
            project_data_last_fetched: project_data_last_fetch,
            omit_certificate_check,
            use_diff_context: None,
            snapshot_lines_threshold,
            forge_override,
            unset_forge_override: false,
            preferred_forge_user,
        }
    }
}

fn default_false() -> bool {
    false
}

impl Storage {
    pub fn from_path(path: impl Into<PathBuf>) -> Self {
        let data_dir = path.into();
        Storage {
            inner: but_utils::Storage::new(&data_dir),
            data_dir,
        }
    }

    /// Keep others, in this process or another, from changing the projects until the lock is
    /// dropped. Take it before reading what will be changed, and only once, as a second one
    /// waits for the first forever.
    ///
    /// Changes go ahead without it if the filesystem can't provide it.
    fn lock(&self) -> Option<LockFile> {
        self.open_lock()
            .and_then(|mut lock| Ok(lock.lock().map(|()| lock)?))
            .inspect_err(|err| tracing::warn!(?err, "Changing projects without a lock"))
            .ok()
    }

    fn open_lock(&self) -> Result<LockFile> {
        std::fs::create_dir_all(&self.data_dir)?;
        Ok(LockFile::open(self.data_dir.join("projects.lock"))?)
    }

    fn write(&self, projects: &[Project]) -> Result<()> {
        self.inner
            .write(PROJECTS_FILE, &serde_json::to_string_pretty(projects)?)?;
        Ok(())
    }

    pub fn list(&self) -> Result<Vec<Project>> {
        match self.inner.read(PROJECTS_FILE)? {
            Some(projects) => {
                let all_projects: Vec<Project> = serde_json::from_str(&projects)?;
                let mut all_projects: Vec<_> = all_projects
                    .into_iter()
                    .map(|mut p| {
                        // backwards compatibility for description field
                        if let Some(api_description) =
                            p.api.as_ref().and_then(|api| api.description.as_ref())
                        {
                            p.description = Some(api_description.to_string());
                        }
                        p
                    })
                    .collect();

                all_projects.sort_by_cached_key(|p| p.title.to_lowercase());
                Ok(all_projects)
            }
            None => Ok(vec![]),
        }
    }

    pub fn get(&self, id: ProjectHandleOrLegacyProjectId) -> Result<Project> {
        self.try_get(id.clone())?
            .with_context(|| format!("project {id} not found"))
    }

    pub fn try_get(&self, id: ProjectHandleOrLegacyProjectId) -> Result<Option<Project>> {
        let projects = self.list()?;
        Ok(projects.into_iter().find(|p| p.id == id))
    }

    pub fn update(
        &self,
        UpdateRequest {
            id,
            title,
            description,
            git_dir,
            path,
            api,
            unset_api,
            gitbutler_data_last_fetched,
            ok_with_force_push,
            force_push_protection,
            husky_hooks_enabled,
            project_data_last_fetched,
            omit_certificate_check,
            use_diff_context: _, /* seemingly not used for a while */
            snapshot_lines_threshold,
            forge_override,
            unset_forge_override,
            preferred_forge_user,
        }: UpdateRequest,
    ) -> Result<Project> {
        // Open the repository first, as a slow drive would keep everyone else waiting for the lock.
        let relocated = path
            .map(|path| -> Result<_> {
                let mut project = Project::default_with_id(id.clone());
                project.set_worktree_dir(path)?;
                Ok(project)
            })
            .transpose()?;
        let _lock = self.lock();
        let mut projects = self.list()?;
        let project = projects
            .iter_mut()
            .find(|p| p.id == id)
            .with_context(|| format!("project {id} not found for update"))?;

        if let Some(title) = title {
            project.title = title;
        }

        if let Some(description) = description {
            project.description = Some(description);
        }

        if let Some(path) = git_dir {
            project.git_dir = path;
        }

        if let Some(relocated) = relocated {
            project.worktree_dir = relocated.worktree_dir;
            project.git_dir = relocated.git_dir;
        }

        if let Some(api) = api {
            project.api = Some(api);
        }

        if unset_api {
            project.api = None;
        }

        if let Some(forge_override) = forge_override {
            project.forge_override = Some(forge_override);
        }

        if let Some(preferred_forge_user) = preferred_forge_user {
            project.preferred_forge_user = Some(preferred_forge_user);
        }

        if unset_forge_override {
            project.forge_override = None;
        }

        if let Some(gitbutler_data_last_fetched) = gitbutler_data_last_fetched.as_ref() {
            project.gitbutler_data_last_fetch = Some(gitbutler_data_last_fetched.clone());
        }

        if let Some(project_data_last_fetched) = project_data_last_fetched.as_ref() {
            project.project_data_last_fetch = Some(project_data_last_fetched.clone());
        }

        if let Some(ok_with_force_push) = ok_with_force_push {
            *project.ok_with_force_push = ok_with_force_push;
        }

        if let Some(force_push_protection) = force_push_protection {
            project.force_push_protection = force_push_protection;
        }

        if let Some(husky_hooks_enabled) = husky_hooks_enabled {
            project.husky_hooks_enabled = husky_hooks_enabled;
        }

        if let Some(omit_certificate_check) = omit_certificate_check {
            project.omit_certificate_check = Some(omit_certificate_check);
        }

        if let Some(snapshot_lines_threshold) = snapshot_lines_threshold {
            project.snapshot_lines_threshold = Some(snapshot_lines_threshold);
        }

        self.write(&projects)?;

        Ok(projects.iter().find(|p| p.id == id).unwrap().clone())
    }

    /// Remove the first project with `id`. Others can have it too: the same one stored twice, or
    /// a new one at the old path of one that was relocated, which keeps its ID.
    pub fn purge(&self, id: &ProjectHandleOrLegacyProjectId) -> Result<()> {
        let _lock = self.lock();
        let mut projects = self.list()?;
        if let Some(index) = projects.iter().position(|p| p.id == *id) {
            projects.remove(index);
            self.write(&projects)?;
        }
        Ok(())
    }

    /// Remove the projects that are `gone`, unless others are being changed right now, as this
    /// can wait for the next time.
    pub fn forget(&self, gone: impl Fn(&Project) -> bool) -> Result<()> {
        if !self.list()?.iter().any(&gone) {
            return Ok(());
        }
        let mut lock = self.open_lock()?;
        if !lock.try_lock()? {
            return Ok(());
        }
        let mut projects = self.list()?;
        projects.retain(|p| !gone(p));
        self.write(&projects)
    }

    /// Add `project`, or return the one of the same repository if someone else added it since
    /// the caller looked for it.
    pub fn add(&self, project: &Project) -> Result<Option<Project>> {
        let _lock = self.lock();
        let mut projects = self.list()?;
        let existing = find_existing_project_by_git_dir(&projects, &project.git_dir)?;
        if existing.is_none() {
            projects.push(project.clone());
            self.write(&projects)?;
        }
        Ok(existing)
    }
}

use std::{path::PathBuf, sync::Arc};

use anyhow::{Context as _, Result};
use but_core::{TreeChange, sync::RepoExclusive};
use but_ctx::{Context, ProjectHandleOrLegacyProjectId};
use but_db::HunkAssignmentsHandleMut;
use but_filemonitor::{Checkout, Event};
use but_hunk_assignment::HunkAssignment;
use but_hunk_dependency::ui::hunk_dependencies_for_workspace_changes_by_worktree_dir;
use but_settings::{AppSettings, AppSettingsWithDiskSync};
use gitbutler_operating_modes::operating_mode;
use gix::bstr::{BStr, ByteSlice as _};
use tracing::instrument;

use crate::Change;

/// A type that contains enough state to make decisions based on changes in the filesystem, which themselves
/// may trigger [Changes](Change)
// NOTE: This is `Clone` as each incoming event is spawned onto a thread for processing.
#[derive(Clone)]
pub struct Handler {
    // The following fields our currently required state as we are running in the background
    // and access it as filesystem events are processed. It's still to be decided how granular it
    // should be, and I can imagine having a top-level `app` handle that keeps the application state of
    // the tauri app, assuming that such application would not be `Send + Sync` everywhere and thus would
    // need extra protection.
    /// A function to send events - decoupled from app-handle for testing purposes.
    send_event: Arc<dyn Fn(Change) -> Result<()> + Send + Sync + 'static>,
}

impl Handler {
    /// A constructor whose primary use is the test-suite.
    pub fn new(send_event: impl Fn(Change) -> Result<()> + Send + Sync + 'static) -> Self {
        Handler {
            send_event: Arc::new(send_event),
        }
    }

    /// Handle the events that come in from the filesystem, or the public API.
    #[instrument(skip(self, app_settings), err(Debug))]
    pub(super) fn handle(
        &self,
        project_id: ProjectHandleOrLegacyProjectId,
        event: Event,
        app_settings: AppSettingsWithDiskSync,
    ) -> Result<()> {
        match event {
            Event::Worktree(Checkout::Main, paths) => {
                let mut ctx =
                    self.open_command_context(project_id.clone(), app_settings.get()?.clone())?;
                let mut guard = ctx.exclusive_worktree_access();
                self.project_files_change(project_id, paths, &mut ctx, guard.write_permission())
            }

            Event::Worktree(Checkout::Linked(worktree), paths) => self
                .emit_linked_worktree_changes(
                    project_id,
                    worktree.as_bstr(),
                    paths,
                    app_settings.get()?.clone(),
                ),

            Event::Git(changes) => {
                if changes.fetch {
                    self.emit_app_event(Change::GitFetch(project_id.clone()))?;
                }
                if changes.head {
                    let ctx =
                        self.open_command_context(project_id.clone(), app_settings.get()?.clone())?;
                    let guard = ctx.shared_worktree_access();
                    let head = ctx
                        .repo
                        .get()?
                        .head_name()?
                        .map(|name| name.as_bstr().to_str_lossy().into_owned());
                    self.emit_app_event(Change::GitHead {
                        project_id: project_id.clone(),
                        head,
                        operating_mode: operating_mode(&ctx, guard.read_permission())?,
                    })?;
                }
                if let Some(id) = changes.head_commit {
                    self.emit_app_event(Change::GitActivity {
                        project_id: project_id.clone(),
                        head_sha: id.to_string(),
                    })?;
                }
                if changes.workspace {
                    self.emit_app_event(Change::WorkspaceActivity {
                        project_id,
                        forge: changes.forge,
                    })?;
                }
                Ok(())
            }
        }
    }

    fn emit_app_event(&self, event: Change) -> Result<()> {
        (self.send_event)(event).context("failed to send event")
    }

    fn open_command_context(
        &self,
        project_id: ProjectHandleOrLegacyProjectId,
        app_settings: AppSettings,
    ) -> Result<Context> {
        let mut ctx: Context = project_id.try_into()?;
        ctx.settings = app_settings;
        Ok(ctx)
    }

    #[instrument(skip_all, fields(paths = paths.len()))]
    fn project_files_change(
        &self,
        project_id: ProjectHandleOrLegacyProjectId,
        paths: Vec<PathBuf>,
        ctx: &mut Context,
        perm: &mut RepoExclusive,
    ) -> Result<()> {
        _ = self.emit_worktree_changes(project_id, ctx, perm, paths);
        Ok(())
    }

    fn emit_worktree_changes(
        &self,
        project_id: ProjectHandleOrLegacyProjectId,
        ctx: &mut Context,
        perm: &mut RepoExclusive,
        paths: Vec<PathBuf>,
    ) -> Result<()> {
        let context_lines = ctx.settings.context_lines;
        let (repo, ws, mut db) = ctx.workspace_and_db_mut_with_perm(perm.read_permission())?;

        let wt_changes = but_core::diff::worktree_changes(&repo)?;

        let dependencies = hunk_dependencies_for_workspace_changes_by_worktree_dir(
            &repo,
            &ws,
            Some(wt_changes.changes.clone()),
        );

        let (assignments, assignments_error) = assignments_and_errors(
            db.hunk_assignments_mut()?,
            &repo,
            &ws,
            wt_changes.changes.clone(),
            context_lines,
        )?;

        let mut worktree_changes: but_core::ui::WorktreeChanges = wt_changes.into();
        worktree_changes.modification_times =
            but_core::diff::ui::modification_times(&repo, &worktree_changes);

        let changes = but_hunk_assignment::WorktreeChanges {
            worktree_changes,
            assignments,
            assignments_error,
            dependencies: dependencies.as_ref().ok().cloned(),
            dependencies_error: dependencies
                .as_ref()
                .err()
                .map(|err| serde_error::Error::new(&**err)),
        };
        let _ = self.emit_app_event(Change::WorktreeChanges {
            project_id,
            changes,
            changed_paths: Arc::from(paths),
        });
        Ok(())
    }

    fn emit_linked_worktree_changes(
        &self,
        project_id: ProjectHandleOrLegacyProjectId,
        worktree: &BStr,
        paths: Vec<PathBuf>,
        app_settings: AppSettings,
    ) -> Result<()> {
        let ctx = self.open_command_context(project_id.clone(), app_settings)?;
        let _guard = ctx.shared_worktree_access();
        let repo = ctx
            .repo
            .get()?
            .worktree_proxy_by_id(worktree)?
            .with_context(|| format!("linked worktree {worktree} does not exist"))?
            .into_repo()?;

        let wt_changes = but_core::diff::worktree_changes(&repo)?;
        let assignments = but_hunk_assignment::unassigned(
            &repo,
            wt_changes.changes.clone(),
            ctx.settings.context_lines,
        );
        let mut changes: but_core::ui::WorktreeChanges = wt_changes.into();
        changes.modification_times = but_core::diff::ui::modification_times(&repo, &changes);

        self.emit_app_event(Change::LinkedWorktreeChanges {
            project_id,
            worktree: worktree.to_str_lossy().into_owned(),
            changes: but_hunk_assignment::WorktreeChanges {
                assignments,
                ..changes.into()
            },
            changed_paths: Arc::from(paths),
        })
    }
}

fn assignments_and_errors(
    db: HunkAssignmentsHandleMut,
    repo: &gix::Repository,
    workspace: &but_graph::Workspace,
    tree_changes: Vec<TreeChange>,
    context_lines: u32,
) -> Result<(Vec<HunkAssignment>, Option<serde_error::Error>)> {
    let (assignments, assignments_error) = {
        but_hunk_assignment::assignments_with_fallback(
            db,
            repo,
            workspace,
            Some(tree_changes),
            context_lines,
        )?
    };
    Ok((
        assignments,
        assignments_error.map(|err| serde_error::Error::new(&*err)),
    ))
}

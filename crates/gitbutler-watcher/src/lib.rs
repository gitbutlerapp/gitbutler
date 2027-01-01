//! Turn but-filemonitor invalidations into frontend events with diffs and hunk assignments.
//!
//! This crate is due for removal once all downstream users are ported to `but-filemonitor`.
#![deny(unsafe_code)]
#![allow(clippy::doc_markdown, clippy::missing_errors_doc)]

use anyhow::Result;
use but_ctx::{Context, ProjectHandleOrLegacyProjectId};
use but_filemonitor::FileMonitorHandle;
use but_settings::AppSettingsWithDiskSync;
pub use handler::Handler;
use tokio::task;
use tokio_util::sync::CancellationToken;

mod events;

pub use events::Change;

mod handler;

pub struct WatcherHandle {
    /// Keeps the repository monitor alive.
    _file_monitor: FileMonitorHandle,
    /// A way to tell the async event-dispatch task to stop.
    cancellation_token: CancellationToken,
}

impl Drop for WatcherHandle {
    fn drop(&mut self) {
        self.cancellation_token.cancel();
    }
}

/// Run our file watcher processing loop in the background and let `handler` deal with them.
/// Return a handle to the watcher to allow interactions while it's running in the background.
/// Drop the handle to stop the watcher.
pub fn watch_in_background(
    handler: handler::Handler,
    project_id: ProjectHandleOrLegacyProjectId,
    app_settings: AppSettingsWithDiskSync,
) -> Result<WatcherHandle> {
    let ctx: Context = project_id.clone().try_into()?;
    let (file_monitor, mut events_in) = but_filemonitor::spawn(&ctx)?;

    let cancellation_token = CancellationToken::new();
    let handle = WatcherHandle {
        _file_monitor: file_monitor,
        cancellation_token: cancellation_token.clone(),
    };
    tokio::spawn(async move {
        loop {
            let event = tokio::select! {
                biased;
                () = cancellation_token.cancelled() => break,
                event = events_in.recv() => match event {
                    Some(event) => event,
                    None => break,
                }
            };
            let handler = handler.clone();
            let app_settings = app_settings.clone();
            let project_id = project_id.clone();
            task::spawn_blocking(move || {
                let _: Result<()> = handler.handle(project_id, event, app_settings);
            });
        }
        tracing::debug!(%project_id, "stopped watcher");
    });

    Ok(handle)
}

#[cfg(test)]
mod tests;

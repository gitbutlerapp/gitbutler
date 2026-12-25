//! File watching, so the UI follows changes made by editors, agents and other GitButler clients.

use anyhow::Result;
use but_filemonitor::{Checkout, Event, FileMonitorHandle};

use super::{Project, open, runtime};

/// Keeps a project's watcher alive; dropping it stops watching.
pub struct Watcher {
    _monitor: FileMonitorHandle,
}

/// Call `on_change` whenever files change in `project`'s worktree or git directory, with
/// whether the git directory was among them, the checkout whose files changed, and the
/// worktree's files that changed, by their path in it. It runs on a background task, so it
/// should only signal.
///
/// This uses the file monitor alone, not `gitbutler_watcher`, which works out status and
/// hunk assignments under the exclusive repository lock on every event: the app reloads
/// what it shows itself, and the lock would hold up the user's own commits while an
/// agent keeps saving.
pub fn watch(
    project: &Project,
    on_change: impl Fn(bool, super::Checkout, Vec<std::sync::Arc<str>>) + Send + Sync + 'static,
) -> Result<Watcher> {
    let ctx = open(&project.path)?;
    let _tokio = runtime().enter();
    let (monitor, mut received) = but_filemonitor::spawn(&ctx)?;
    // Ends when the monitor is dropped, with the sender it holds.
    runtime().spawn(async move {
        while let Some(event) = received.recv().await {
            let (git, checkout, paths) = match event {
                Event::Git(_) => (true, Checkout::Main, Vec::new()),
                Event::Worktree(checkout, paths) => (false, checkout, paths),
            };
            let paths = (paths.iter())
                .map(|path| path.to_string_lossy().into())
                .collect();
            let checkout = match checkout {
                Checkout::Main => super::Checkout::Main,
                Checkout::Linked(name) => super::Checkout::Linked(name),
            };
            on_change(git, checkout, paths);
        }
    });
    Ok(Watcher { _monitor: monitor })
}

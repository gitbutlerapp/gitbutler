#![cfg(windows)]

use std::time::Duration;

use anyhow::Result;
use but_filemonitor::{FileMonitor, WORKSPACE};
use but_project_handle::ProjectSignal;
use gix::notify::{InvalidationId, Outcome};
use tokio::sync::mpsc;

async fn signals(events: &mut mpsc::UnboundedReceiver<Outcome>) -> Vec<InvalidationId> {
    let mut out = Vec::new();
    while let Ok(Some(outcome)) =
        tokio::time::timeout(Duration::from_millis(700), events.recv()).await
    {
        out.extend(outcome.additional_invalidations);
    }
    out
}

#[tokio::test]
async fn only_a_written_signal_is_reported() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let repo = gix::init(tmp.path())?;
    let storage = but_project_handle::gitbutler_storage_path(&repo)?;
    std::fs::create_dir_all(&storage)?;
    let monitor = FileMonitor::new(
        &repo,
        Default::default(),
        |_| Ok(Default::default()),
        |_| Ok(None),
    )?;
    let (_control, requested) = mpsc::unbounded_channel();
    let (send, mut events) = mpsc::unbounded_channel();
    tokio::spawn(monitor.run(
        requested,
        move |outcome| {
            send.send(outcome).ok();
        },
        |_| {},
    ));
    events.recv().await;
    signals(&mut events).await;

    drop(but_db::DbHandle::new_in_directory(&storage)?);
    assert_eq!(
        signals(&mut events).await,
        [],
        "every reload opens the database, so it must not cause another"
    );
    for _ in 0..2 {
        ProjectSignal::Workspace.write(&storage);
        let mut reported = signals(&mut events).await;
        reported.dedup();
        assert_eq!(
            reported,
            [WORKSPACE],
            "the same process can signal repeatedly"
        );
    }
    Ok(())
}

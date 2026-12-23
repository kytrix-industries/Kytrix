use std::{
    fs,
    time::{Duration, Instant},
};

use smol_str::SmolStr;
use tempfile::tempdir;

use crate::persistence::{
    WorkspaceStore, WorkspaceStoreError, WorkspacesDocument, load_or_recover,
};

#[test]
fn workspace_store_trailing_edge_debounce_resets_and_persists_once_after_quiet() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("rt");
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("workspaces.json");
    let debounce = Duration::from_millis(80);
    let (store, recovery) =
        WorkspaceStore::open_at(path.clone(), rt.handle(), "Init", debounce).expect("open");
    assert!(recovery.is_none());

    rt.block_on(async {
        for idx in 1..=4 {
            let doc = WorkspacesDocument::single_default(SmolStr::new(format!("Burst {idx}")));
            store.schedule_save(doc).expect("schedule");
            if idx < 4 {
                tokio::time::sleep(Duration::from_millis(35)).await;
            }
        }
        assert!(
            !path.exists(),
            "burst saves spaced under debounce must reset trailing-edge timer before writing"
        );

        let wait_start = Instant::now();
        let deadline = wait_start + Duration::from_millis(500);
        while !path.exists() && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(
            path.exists(),
            "trailing-edge debounce must persist after quiet window"
        );
        let elapsed = wait_start.elapsed();
        assert!(
            elapsed < Duration::from_millis(260),
            "debounce must fire after 1x window without sleeping 2x: elapsed={elapsed:?}"
        );
    });

    let reloaded = load_or_recover(&path, "Fallback").expect("reload");
    assert_eq!(reloaded.document.entries[0].name.as_str(), "Burst 4");
    assert_eq!(store.current().entries[0].name.as_str(), "Burst 4");
}

#[test]
fn workspace_store_flush_wakes_immediately_during_long_debounce() {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .expect("rt");
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("instant_flush.json");
    let (store, _) =
        WorkspaceStore::open_at(path.clone(), rt.handle(), "Init", Duration::from_secs(10))
            .expect("open");

    let doc = WorkspacesDocument::single_default("Flushed Now");
    store.schedule_save(doc.clone()).expect("schedule");

    rt.block_on(async {
        tokio::time::sleep(Duration::from_millis(20)).await;
        let start = Instant::now();
        store.flush().await.expect("flush");
        let elapsed = start.elapsed();
        assert!(
            elapsed < Duration::from_millis(500),
            "flush must break debounce sleep immediately, elapsed={elapsed:?}"
        );

        store.flush().await.expect("idle flush");
    });

    let reloaded = load_or_recover(&path, "Fallback").expect("reload");
    assert_eq!(reloaded.document, doc);
}

#[test]
fn workspace_store_flush_reports_io_error_and_drop_exits_cleanly() {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .expect("rt");
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("blocked.json");
    let (store, _) =
        WorkspaceStore::open_at(path.clone(), rt.handle(), "Init", Duration::from_secs(10))
            .expect("open");

    fs::create_dir(&path).expect("blocking dir");
    store
        .schedule_save(WorkspacesDocument::single_default("Should Fail"))
        .expect("schedule");

    rt.block_on(async {
        let err = store.flush().await.unwrap_err();
        assert!(matches!(err, WorkspaceStoreError::Io(_)));
    });

    store
        .schedule_save(WorkspacesDocument::single_default("Pending On Drop"))
        .expect("schedule before drop");
    let start = Instant::now();
    drop(store);
    assert!(start.elapsed() < Duration::from_millis(200));
}

#[test]
fn workspace_store_handles_closed_state_and_zero_debounce() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("rt");
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("zero_debounce.json");
    let (store, _) =
        WorkspaceStore::open_at(path.clone(), rt.handle(), "Init", Duration::ZERO).expect("open");

    let doc = WorkspacesDocument::single_default("Immediate");
    store.schedule_save(doc.clone()).expect("schedule");
    rt.block_on(async {
        store.flush().await.expect("flush");
    });
    let reloaded = load_or_recover(&path, "Fallback").expect("reload");
    assert_eq!(reloaded.document, doc);

    store.close();
    assert!(matches!(
        store.schedule_save(doc),
        Err(WorkspaceStoreError::WorkerStopped)
    ));
    rt.block_on(async {
        assert!(matches!(
            store.flush().await,
            Err(WorkspaceStoreError::WorkerStopped)
        ));
    });
}

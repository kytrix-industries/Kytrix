use std::{
    collections::BTreeMap,
    fs,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use data_core::download::{
    BoxFuture, DownloadFailure, DownloadId, DownloadManager, DownloadRequest, DownloadStatus,
    DownloadTask, ReleaseFetchError, ReleaseFetcher, ReleaseFormat, ReleaseManifest,
    ReleasePlatformAsset,
};
use parking_lot::Mutex;
use semver::Version;
use smol_str::SmolStr;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;
use url::Url;

use super::{
    controller::{UpdaterController, UpdaterPhase, current_platform_key},
    install::{InstallError, InstallerBackend},
};

struct NoopReleaseFetcher;

impl ReleaseFetcher for NoopReleaseFetcher {
    fn fetch_latest<'a>(
        &'a self,
        _current_version: &'a Version,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Option<ReleaseManifest>, ReleaseFetchError>> {
        Box::pin(async { Ok(None) })
    }
}

struct StubDownloadManager {
    tasks: Mutex<Vec<DownloadTask>>,
    tx: watch::Sender<Arc<[DownloadTask]>>,
}

impl StubDownloadManager {
    fn new() -> Self {
        let (tx, _) = watch::channel(Arc::from(Vec::<DownloadTask>::new()));
        Self {
            tasks: Mutex::new(Vec::new()),
            tx,
        }
    }

    fn publish(&self) {
        let snap: Arc<[DownloadTask]> = Arc::from(self.tasks.lock().clone());
        let _ = self.tx.send(snap);
    }

    fn complete_all(&self) {
        let mut guard = self.tasks.lock();
        for task in guard.iter_mut() {
            fs::write(&task.destination, b"staged-installer").expect("write staged file");
            task.status = DownloadStatus::Completed;
            task.downloaded_bytes = 16;
            task.total_bytes = Some(16);
        }
        drop(guard);
        self.publish();
    }
}

impl DownloadManager for StubDownloadManager {
    fn enqueue(&self, request: DownloadRequest) -> BoxFuture<'_, Result<(), DownloadFailure>> {
        self.tasks.lock().push(DownloadTask {
            id: request.id,
            url: request.url,
            destination: request.destination,
            status: DownloadStatus::Downloading,
            downloaded_bytes: 0,
            total_bytes: Some(16),
            bytes_per_second: 1_048_576,
        });
        self.publish();
        Box::pin(async { Ok(()) })
    }

    fn pause(&self, _id: DownloadId) -> BoxFuture<'_, ()> {
        Box::pin(async {})
    }

    fn resume(&self, _id: DownloadId) -> BoxFuture<'_, ()> {
        Box::pin(async {})
    }

    fn delete(&self, id: DownloadId) -> BoxFuture<'_, ()> {
        self.tasks.lock().retain(|t| t.id != id);
        self.publish();
        Box::pin(async {})
    }

    fn tasks(&self) -> Vec<DownloadTask> {
        self.tasks.lock().clone()
    }

    fn subscribe(&self) -> watch::Receiver<Arc<[DownloadTask]>> {
        self.tx.subscribe()
    }
}

struct StubInstaller;

impl InstallerBackend for StubInstaller {
    fn is_supported(&self, _format: ReleaseFormat) -> bool {
        true
    }

    fn install(&self, _installer_path: &Path, _format: ReleaseFormat) -> Result<(), InstallError> {
        Ok(())
    }
}

#[test]
fn cancel_ready_to_install_transitions_immediately_and_deletes_staged_file_off_thread() {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .expect("rt");

    let downloads = Arc::new(StubDownloadManager::new());
    let controller = UpdaterController::new(
        rt.handle().clone(),
        Version::new(0, 1, 0),
        Arc::new(NoopReleaseFetcher),
        Arc::clone(&downloads) as Arc<dyn DownloadManager>,
        Arc::new(StubInstaller),
    );

    let mut platforms = BTreeMap::new();
    platforms.insert(
        SmolStr::new_static(current_platform_key()),
        ReleasePlatformAsset {
            url: Url::parse("https://releases.kytrix.xyz/kytrix-0.2.0.bin").expect("url"),
            format: ReleaseFormat::Nsis,
            sha256: None,
        },
    );
    let manifest = ReleaseManifest {
        version: Version::new(0, 2, 0),
        notes: BTreeMap::new(),
        pub_date: None,
        platforms,
    };

    controller.start_download(manifest.clone());
    let wait_enqueued = Instant::now() + Duration::from_secs(2);
    while downloads.tasks().is_empty() && Instant::now() < wait_enqueued {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(!downloads.tasks().is_empty());

    downloads.complete_all();
    let wait_ready = Instant::now() + Duration::from_secs(2);
    let staged_path = loop {
        if let UpdaterPhase::ReadyToInstall { staged_path, .. } = controller.phase() {
            break staged_path;
        }
        assert!(
            Instant::now() < wait_ready,
            "timed out waiting for ReadyToInstall"
        );
        std::thread::sleep(Duration::from_millis(5));
    };
    assert!(staged_path.exists());

    controller.cancel_download_or_ready();
    assert_eq!(
        controller.phase(),
        UpdaterPhase::Available(Arc::new(manifest))
    );

    let wait_removed = Instant::now() + Duration::from_secs(2);
    while staged_path.exists() && Instant::now() < wait_removed {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(
        !staged_path.exists(),
        "cancel_download_or_ready must remove staged installer asynchronously"
    );
    controller.shutdown();
}

#[test]
fn dispatcher_woken_and_speed_smoothed_on_download_progress() {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .expect("rt");

    let downloads = Arc::new(StubDownloadManager::new());
    let controller = UpdaterController::new(
        rt.handle().clone(),
        Version::new(0, 1, 0),
        Arc::new(NoopReleaseFetcher),
        Arc::clone(&downloads) as Arc<dyn DownloadManager>,
        Arc::new(StubInstaller),
    );
    let wakes = Arc::new(AtomicUsize::new(0));
    let wakes_cb = Arc::clone(&wakes);
    let disp = ui::runtime::types::Dispatcher::new();
    disp.attach_waker(Arc::new(move || {
        wakes_cb.fetch_add(1, Ordering::AcqRel);
    }));
    controller.set_dispatcher(disp);

    let mut platforms = BTreeMap::new();
    platforms.insert(
        SmolStr::new_static(current_platform_key()),
        ReleasePlatformAsset {
            url: Url::parse("https://releases.kytrix.xyz/kytrix-0.2.1.bin").expect("url"),
            format: ReleaseFormat::Nsis,
            sha256: None,
        },
    );
    let manifest = Arc::new(ReleaseManifest {
        version: Version::new(0, 2, 1),
        notes: BTreeMap::new(),
        pub_date: None,
        platforms,
    });

    controller.start_download(Arc::clone(&manifest));
    let wait_enqueued = Instant::now() + Duration::from_secs(2);
    while downloads.tasks().is_empty() && Instant::now() < wait_enqueued {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(wakes.load(Ordering::Acquire) >= 1);

    {
        let mut guard = downloads.tasks.lock();
        guard[0].downloaded_bytes = 4;
        guard[0].total_bytes = Some(16);
        guard[0].bytes_per_second = 10 * 1_048_576;
    }
    downloads.publish();
    let deadline = Instant::now() + Duration::from_secs(2);
    let first_speed = loop {
        if let UpdaterPhase::Downloading {
            percent: Some(25),
            speed_mb_s: sp,
            ..
        } = controller.phase()
        {
            break sp;
        }
        assert!(Instant::now() < deadline, "timed out waiting for 25%");
        std::thread::sleep(Duration::from_millis(5));
    };
    assert!((first_speed - 10.0).abs() < 0.02);

    let wakes_before = wakes.load(Ordering::Acquire);
    {
        let mut guard = downloads.tasks.lock();
        guard[0].downloaded_bytes = 8;
        guard[0].bytes_per_second = 20 * 1_048_576;
    }
    downloads.publish();
    let deadline2 = Instant::now() + Duration::from_secs(2);
    let second_speed = loop {
        if let UpdaterPhase::Downloading {
            percent: Some(50),
            speed_mb_s: sp,
            ..
        } = controller.phase()
        {
            break sp;
        }
        assert!(Instant::now() < deadline2, "timed out waiting for 50%");
        std::thread::sleep(Duration::from_millis(5));
    };
    assert!(
        second_speed > 10.0 && second_speed < 20.0,
        "EMA speed smoothing expected intermediate value, got {second_speed}"
    );
    assert!(wakes.load(Ordering::Acquire) > wakes_before);

    controller.cancel_download_or_ready();
    controller.shutdown();
}

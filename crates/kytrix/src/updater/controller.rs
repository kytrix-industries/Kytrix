use std::{path::PathBuf, sync::Arc, time::Duration};

use data_core::download::{
    DownloadId, DownloadManager, DownloadRequest, DownloadStatus, ReleaseFetcher, ReleaseManifest,
};
use parking_lot::Mutex;
use semver::Version;
use smol_str::{SmolStr, format_smolstr};
use tokio::{runtime::Handle, sync::watch};
use tokio_util::sync::CancellationToken;
use ui::runtime::types::Dispatcher;

use crate::updater::install::InstallerBackend;

pub const ROUTE_UPDATER: &str = "updater";
const INITIAL_CHECK_DELAY: Duration = Duration::from_secs(5);
const RETRY_DELAYS: [Duration; 3] = [
    Duration::from_secs(60),
    Duration::from_secs(300),
    Duration::from_secs(900),
];
const MAX_UPDATE_BYTES: usize = 512 * 1024 * 1024;
const SPEED_EMA_ALPHA: f64 = 0.35;

#[derive(Clone, Debug, PartialEq)]
pub enum UpdaterPhase {
    Idle,
    Checking,
    UpToDate,
    Available(Arc<ReleaseManifest>),
    Downloading {
        manifest: Arc<ReleaseManifest>,
        task_id: DownloadId,
        staged_path: PathBuf,
        percent: Option<u8>,
        speed_mb_s: f64,
        paused: bool,
        pausing: bool,
    },
    ReadyToInstall {
        manifest: Arc<ReleaseManifest>,
        staged_path: PathBuf,
    },
    Installing(Arc<ReleaseManifest>),
    Failed {
        manifest: Option<Arc<ReleaseManifest>>,
        reason: SmolStr,
    },
}

impl UpdaterPhase {
    pub fn has_actionable_update(&self) -> bool {
        matches!(
            self,
            Self::Available(_)
                | Self::Downloading { .. }
                | Self::ReadyToInstall { .. }
                | Self::Failed {
                    manifest: Some(_),
                    ..
                }
        )
    }

    pub fn version_label(&self) -> Option<SmolStr> {
        match self {
            Self::Available(m)
            | Self::Downloading { manifest: m, .. }
            | Self::ReadyToInstall { manifest: m, .. }
            | Self::Installing(m)
            | Self::Failed {
                manifest: Some(m), ..
            } => Some(format_smolstr!("v{}", m.version)),
            _ => None,
        }
    }
}

pub struct UpdaterController {
    runtime: Handle,
    current_version: Version,
    fetcher: Arc<dyn ReleaseFetcher>,
    downloads: Arc<dyn DownloadManager>,
    installer: Arc<dyn InstallerBackend>,
    phase_tx: watch::Sender<UpdaterPhase>,
    dispatcher: Mutex<Option<Dispatcher>>,
    check_cancel: Mutex<Option<CancellationToken>>,
    shutdown: CancellationToken,
    quit_requested: Arc<std::sync::atomic::AtomicBool>,
}

impl UpdaterController {
    pub fn new(
        runtime: Handle,
        current_version: Version,
        fetcher: Arc<dyn ReleaseFetcher>,
        downloads: Arc<dyn DownloadManager>,
        installer: Arc<dyn InstallerBackend>,
    ) -> Arc<Self> {
        let (phase_tx, _) = watch::channel(UpdaterPhase::Idle);
        Arc::new(Self {
            runtime,
            current_version,
            fetcher,
            downloads,
            installer,
            phase_tx,
            dispatcher: Mutex::new(None),
            check_cancel: Mutex::new(None),
            shutdown: CancellationToken::new(),
            quit_requested: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        })
    }

    pub fn set_dispatcher(&self, dispatcher: Dispatcher) {
        *self.dispatcher.lock() = Some(dispatcher);
    }

    fn wake_ui(&self) {
        if let Some(disp) = self.dispatcher.lock().as_ref() {
            disp.wake();
        }
    }

    fn publish_phase(&self, phase: UpdaterPhase) {
        let _ = self.phase_tx.send_replace(phase);
        self.wake_ui();
    }

    pub fn current_version(&self) -> &Version {
        &self.current_version
    }

    pub fn phase(&self) -> UpdaterPhase {
        self.phase_tx.borrow().clone()
    }

    pub fn subscribe(&self) -> watch::Receiver<UpdaterPhase> {
        self.phase_tx.subscribe()
    }

    pub fn quit_requested(&self) -> bool {
        self.quit_requested
            .load(std::sync::atomic::Ordering::Acquire)
    }

    pub fn is_install_supported(&self, manifest: &ReleaseManifest) -> bool {
        manifest
            .asset_for(current_platform_key())
            .is_some_and(|asset| self.installer.is_supported(asset.format))
    }

    pub fn start_background_schedule(self: &Arc<Self>) {
        let this = Arc::clone(self);
        self.runtime.spawn(async move {
            tokio::select! {
                biased;
                _ = this.shutdown.cancelled() => return,
                _ = tokio::time::sleep(INITIAL_CHECK_DELAY) => {}
            }
            for attempt in 0..=RETRY_DELAYS.len() {
                if this.shutdown.is_cancelled() {
                    return;
                }
                let cancel = this.shutdown.child_token();
                match this
                    .fetcher
                    .fetch_latest(&this.current_version, &cancel)
                    .await
                {
                    Ok(Some(manifest)) => {
                        this.publish_phase(UpdaterPhase::Available(Arc::new(manifest)));
                        return;
                    }
                    Ok(None) => {
                        this.publish_phase(UpdaterPhase::UpToDate);
                        return;
                    }
                    Err(_) => {
                        if let Some(delay) = RETRY_DELAYS.get(attempt) {
                            tokio::select! {
                                biased;
                                _ = this.shutdown.cancelled() => return,
                                _ = tokio::time::sleep(*delay) => {}
                            }
                        }
                    }
                }
            }
        });
    }

    pub fn check_now(self: &Arc<Self>) {
        if let Some(prev) = self.check_cancel.lock().take() {
            prev.cancel();
        }
        let cancel = self.shutdown.child_token();
        *self.check_cancel.lock() = Some(cancel.clone());
        self.publish_phase(UpdaterPhase::Checking);

        let this = Arc::clone(self);
        self.runtime.spawn(async move {
            match this
                .fetcher
                .fetch_latest(&this.current_version, &cancel)
                .await
            {
                Ok(Some(manifest)) => {
                    this.publish_phase(UpdaterPhase::Available(Arc::new(manifest)));
                }
                Ok(None) => {
                    this.publish_phase(UpdaterPhase::UpToDate);
                }
                Err(err) => {
                    if !cancel.is_cancelled() {
                        this.publish_phase(UpdaterPhase::Failed {
                            manifest: None,
                            reason: SmolStr::new(err.to_string()),
                        });
                    }
                }
            }
        });
    }

    pub fn start_download(self: &Arc<Self>, manifest: impl Into<Arc<ReleaseManifest>>) {
        let manifest = manifest.into();
        let Some(asset) = manifest.asset_for(current_platform_key()).cloned() else {
            self.publish_phase(UpdaterPhase::Failed {
                manifest: Some(manifest),
                reason: SmolStr::new_static("no release asset for this platform"),
            });
            return;
        };
        let task_id = DownloadId::new_v4();
        let staged_path = std::env::temp_dir().join(format!(
            "kytrix-update-{}.bin",
            task_id.as_uuid().as_simple()
        ));
        let req = DownloadRequest {
            id: task_id,
            url: asset.url,
            destination: staged_path.clone(),
            route_key: SmolStr::new_static(ROUTE_UPDATER),
            expected_size: None,
            expected_sha256: None,
            max_bytes: MAX_UPDATE_BYTES,
        };
        self.publish_phase(UpdaterPhase::Downloading {
            manifest: Arc::clone(&manifest),
            task_id,
            staged_path: staged_path.clone(),
            percent: Some(0),
            speed_mb_s: 0.0,
            paused: false,
            pausing: false,
        });

        let this = Arc::clone(self);
        self.runtime.spawn(async move {
            if let Err(err) = this.downloads.enqueue(req).await {
                this.publish_phase(UpdaterPhase::Failed {
                    manifest: Some(manifest),
                    reason: SmolStr::new(err.to_string()),
                });
                return;
            }
            let mut rx = this.downloads.subscribe();
            let mut smoothed_speed: Option<f64> = None;
            let mut last_published: Option<(Option<u8>, u32, bool, bool)> =
                Some((Some(0), 0, false, false));
            loop {
                let task = rx.borrow().iter().find(|t| t.id == task_id).cloned();
                if let Some(t) = task {
                    let percent = t
                        .total_bytes
                        .filter(|&tot| tot > 0)
                        .map(|tot| ((t.downloaded_bytes.saturating_mul(100)) / tot).min(100) as u8);
                    match t.status {
                        DownloadStatus::Downloading => {
                            let raw = f64::from(t.mb_per_second);
                            let clean_raw = if raw.is_finite() && raw > 0.0 {
                                raw
                            } else {
                                0.0
                            };
                            let smoothed = match smoothed_speed {
                                Some(prev) => {
                                    prev * (1.0 - SPEED_EMA_ALPHA) + clean_raw * SPEED_EMA_ALPHA
                                }
                                None => clean_raw,
                            };
                            smoothed_speed = Some(smoothed);
                            let speed_x100 = (smoothed * 100.0).round().max(0.0) as u32;
                            let next_key = (percent, speed_x100, false, false);
                            if last_published != Some(next_key) {
                                last_published = Some(next_key);
                                this.publish_phase(UpdaterPhase::Downloading {
                                    manifest: Arc::clone(&manifest),
                                    task_id,
                                    staged_path: staged_path.clone(),
                                    percent,
                                    speed_mb_s: f64::from(speed_x100) / 100.0,
                                    paused: false,
                                    pausing: false,
                                });
                            }
                        }
                        DownloadStatus::Pausing => {
                            smoothed_speed = None;
                            let next_key = (percent, 0, false, true);
                            if last_published != Some(next_key) {
                                last_published = Some(next_key);
                                this.publish_phase(UpdaterPhase::Downloading {
                                    manifest: Arc::clone(&manifest),
                                    task_id,
                                    staged_path: staged_path.clone(),
                                    percent,
                                    speed_mb_s: 0.0,
                                    paused: false,
                                    pausing: true,
                                });
                            }
                        }
                        DownloadStatus::Paused => {
                            smoothed_speed = None;
                            let next_key = (percent, 0, true, false);
                            if last_published != Some(next_key) {
                                last_published = Some(next_key);
                                this.publish_phase(UpdaterPhase::Downloading {
                                    manifest: Arc::clone(&manifest),
                                    task_id,
                                    staged_path: staged_path.clone(),
                                    percent,
                                    speed_mb_s: 0.0,
                                    paused: true,
                                    pausing: false,
                                });
                            }
                        }
                        DownloadStatus::Completed => {
                            this.publish_phase(UpdaterPhase::ReadyToInstall {
                                manifest,
                                staged_path,
                            });
                            return;
                        }
                        DownloadStatus::Failed(err) => {
                            this.publish_phase(UpdaterPhase::Failed {
                                manifest: Some(manifest),
                                reason: SmolStr::new(err.to_string()),
                            });
                            return;
                        }
                        DownloadStatus::Deleting => return,
                    }
                }
                tokio::select! {
                    biased;
                    _ = this.shutdown.cancelled() => return,
                    changed = rx.changed() => {
                        if changed.is_err() {
                            return;
                        }
                    }
                }
            }
        });
    }

    pub fn pause_download(self: &Arc<Self>) {
        if let UpdaterPhase::Downloading { task_id, .. } = self.phase() {
            let downloads = Arc::clone(&self.downloads);
            self.runtime.spawn(async move {
                let _ = downloads.pause(task_id).await;
            });
        }
    }

    pub fn resume_download(self: &Arc<Self>) {
        if let UpdaterPhase::Downloading { task_id, .. } = self.phase() {
            let downloads = Arc::clone(&self.downloads);
            self.runtime.spawn(async move {
                let _ = downloads.resume(task_id).await;
            });
        }
    }

    pub fn cancel_download_or_ready(self: &Arc<Self>) {
        match self.phase() {
            UpdaterPhase::Downloading {
                manifest, task_id, ..
            } => {
                let downloads = Arc::clone(&self.downloads);
                self.publish_phase(UpdaterPhase::Available(manifest));
                self.runtime.spawn(async move {
                    let _ = downloads.delete(task_id).await;
                });
            }
            UpdaterPhase::ReadyToInstall {
                manifest,
                staged_path,
            } => {
                self.publish_phase(UpdaterPhase::Available(manifest));
                self.runtime.spawn_blocking(move || {
                    let _ = std::fs::remove_file(staged_path);
                });
            }
            UpdaterPhase::Failed {
                manifest: Some(manifest),
                ..
            } => {
                self.publish_phase(UpdaterPhase::Available(manifest));
            }
            UpdaterPhase::Failed { manifest: None, .. } => {
                self.publish_phase(UpdaterPhase::Idle);
            }
            _ => {}
        }
    }

    pub fn install_ready(self: &Arc<Self>) {
        let UpdaterPhase::ReadyToInstall {
            manifest,
            staged_path,
        } = self.phase()
        else {
            return;
        };
        let Some(asset) = manifest.asset_for(current_platform_key()).cloned() else {
            self.publish_phase(UpdaterPhase::Failed {
                manifest: Some(manifest),
                reason: SmolStr::new_static("unsupported platform"),
            });
            return;
        };
        self.publish_phase(UpdaterPhase::Installing(Arc::clone(&manifest)));
        let this = Arc::clone(self);
        let installer = Arc::clone(&self.installer);
        let quit_flag = Arc::clone(&self.quit_requested);
        self.runtime.spawn_blocking(
            move || match installer.install(&staged_path, asset.format) {
                Ok(()) => {
                    quit_flag.store(true, std::sync::atomic::Ordering::Release);
                    this.wake_ui();
                }
                Err(err) => {
                    this.publish_phase(UpdaterPhase::Failed {
                        manifest: Some(manifest),
                        reason: SmolStr::new(err.to_string()),
                    });
                }
            },
        );
    }

    pub fn shutdown(&self) {
        self.shutdown.cancel();
    }
}

pub fn current_platform_key() -> &'static str {
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    {
        "windows-x86_64"
    }
    #[cfg(all(target_os = "windows", target_arch = "aarch64"))]
    {
        "windows-aarch64"
    }
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        "macos-aarch64"
    }
    #[cfg(all(target_os = "macos", target_arch = "x86_64"))]
    {
        "macos-x86_64"
    }
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    {
        "linux-x86_64"
    }
    #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
    {
        "linux-aarch64"
    }
    #[cfg(not(any(
        all(target_os = "windows", target_arch = "x86_64"),
        all(target_os = "windows", target_arch = "aarch64"),
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "macos", target_arch = "x86_64"),
        all(target_os = "linux", target_arch = "x86_64"),
        all(target_os = "linux", target_arch = "aarch64"),
    )))]
    {
        "unknown"
    }
}

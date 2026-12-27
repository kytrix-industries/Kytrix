use std::{
    path::{Component, Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

use data_core::download::{
    BoxFuture, DownloadFailure, DownloadId, DownloadManager, DownloadRequest, DownloadStatus,
    DownloadTask,
};
use parking_lot::Mutex;
use smol_str::SmolStr;
use tokio::{
    runtime::Handle,
    sync::{oneshot, watch},
    time::MissedTickBehavior,
};
use tokio_util::sync::CancellationToken;
use transport::hub::TransportHub;

use crate::{
    fetch::{DownloadAttemptError, TransferProgress, execute_download_attempt},
    partial::{partial_meta_path, partial_path},
};

const DEFAULT_PROGRESS_INTERVAL: Duration = Duration::from_secs(1);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DownloadRetryPolicy {
    pub max_retries: u32,
    pub initial_delay: Duration,
    pub max_delay: Duration,
    pub max_retry_after: Duration,
}

impl Default for DownloadRetryPolicy {
    fn default() -> Self {
        Self {
            max_retries: 3,
            initial_delay: Duration::from_millis(500),
            max_delay: Duration::from_secs(10),
            max_retry_after: Duration::from_secs(60),
        }
    }
}

impl DownloadRetryPolicy {
    pub const fn none() -> Self {
        Self {
            max_retries: 0,
            initial_delay: Duration::ZERO,
            max_delay: Duration::ZERO,
            max_retry_after: Duration::ZERO,
        }
    }

    pub fn delay_for_attempt(self, attempt: u32, retry_after: Option<Duration>) -> Duration {
        if let Some(server_delay) = retry_after {
            return server_delay.min(self.max_retry_after);
        }
        let shift = attempt.min(16);
        let factor = 1u32 << shift;
        self.initial_delay
            .saturating_mul(factor)
            .min(self.max_delay)
    }
}

pub(crate) fn is_retryable_download_failure(failure: DownloadFailure) -> bool {
    matches!(
        failure,
        DownloadFailure::Network | DownloadFailure::HttpStatus(429 | 500 | 502 | 503 | 504)
    )
}

#[derive(Clone, Copy)]
enum ActiveIntent {
    Running,
    Pausing,
    Deleting,
}

enum TaskPhase {
    Active {
        cancel: CancellationToken,
        done: watch::Receiver<bool>,
        intent: ActiveIntent,
    },
    Paused,
    Deleting,
    Completed,
    Failed(DownloadFailure),
}

impl TaskPhase {
    fn status(&self) -> DownloadStatus {
        match self {
            Self::Active {
                intent: ActiveIntent::Running,
                ..
            } => DownloadStatus::Downloading,
            Self::Active {
                intent: ActiveIntent::Pausing,
                ..
            } => DownloadStatus::Pausing,
            Self::Active {
                intent: ActiveIntent::Deleting,
                ..
            }
            | Self::Deleting => DownloadStatus::Deleting,
            Self::Paused => DownloadStatus::Paused,
            Self::Completed => DownloadStatus::Completed,
            Self::Failed(failure) => DownloadStatus::Failed(*failure),
        }
    }
}

struct ManagedTask {
    request: DownloadRequest,
    destination_key: PathBuf,
    partial: PathBuf,
    partial_key: PathBuf,
    meta_path: PathBuf,
    phase: TaskPhase,
    downloaded_bytes: u64,
    total_bytes: Option<u64>,
    bytes_per_second: u64,
    validator: Option<SmolStr>,
}

impl ManagedTask {
    fn to_task(&self) -> DownloadTask {
        DownloadTask {
            id: self.request.id,
            url: self.request.url.clone(),
            destination: self.request.destination.clone(),
            status: self.phase.status(),
            downloaded_bytes: self.downloaded_bytes,
            total_bytes: self.total_bytes,
            bytes_per_second: self.bytes_per_second,
        }
    }
}

struct TaskRegistry {
    entries: Vec<ManagedTask>,
}

impl TaskRegistry {
    fn find_mut(&mut self, id: DownloadId) -> Option<&mut ManagedTask> {
        self.entries.iter_mut().find(|entry| entry.request.id == id)
    }

    fn has_path_conflict(&self, dest_key: &Path, partial_key: &Path) -> bool {
        self.entries.iter().any(|entry| {
            entry.destination_key == dest_key
                || entry.partial_key == partial_key
                || entry.destination_key == partial_key
                || entry.partial_key == dest_key
        })
    }
}

pub(crate) struct ProviderInner {
    runtime: Handle,
    transport: Arc<TransportHub>,
    progress_interval: Duration,
    retry_policy: DownloadRetryPolicy,
    root_cancel: CancellationToken,
    registry: Mutex<TaskRegistry>,
    watch_tx: watch::Sender<Arc<[DownloadTask]>>,
}

impl ProviderInner {
    fn publish_locked(&self, registry: &TaskRegistry) {
        let snapshot: Arc<[DownloadTask]> =
            registry.entries.iter().map(ManagedTask::to_task).collect();
        self.watch_tx.send_replace(snapshot);
    }

    fn spawn_run(inner: &Arc<Self>, entry: &mut ManagedTask) {
        let run_cancel = inner.root_cancel.child_token();
        let (done_tx, done_rx) = watch::channel(false);
        entry.phase = TaskPhase::Active {
            cancel: run_cancel.clone(),
            done: done_rx,
            intent: ActiveIntent::Running,
        };
        entry.bytes_per_second = 0;

        let request = entry.request.clone();
        let progress = Arc::new(TransferProgress::new(
            entry.downloaded_bytes,
            entry.total_bytes,
            entry.validator.clone(),
        ));
        let worker_inner = Arc::clone(inner);
        inner.runtime.spawn(async move {
            run_download_worker(worker_inner, request, progress, run_cancel, done_tx).await;
        });
    }

    pub(crate) fn update_progress(
        &self,
        id: DownloadId,
        downloaded_bytes: u64,
        total_bytes: Option<u64>,
        bytes_per_second: u64,
    ) {
        let mut registry = self.registry.lock();
        if let Some(entry) = registry.find_mut(id)
            && matches!(
                entry.phase,
                TaskPhase::Active {
                    intent: ActiveIntent::Running,
                    ..
                }
            )
        {
            entry.downloaded_bytes = downloaded_bytes;
            entry.total_bytes = total_bytes;
            entry.bytes_per_second = bytes_per_second;
            self.publish_locked(&registry);
        }
    }

    pub(crate) fn finish_run(
        &self,
        id: DownloadId,
        progress: &TransferProgress,
        outcome: Result<(), DownloadFailure>,
    ) {
        let mut registry = self.registry.lock();
        if let Some(entry) = registry.find_mut(id)
            && let TaskPhase::Active { intent, .. } = entry.phase
        {
            entry.downloaded_bytes = progress.downloaded();
            entry.total_bytes = progress.total();
            entry.validator = progress.validator();
            entry.bytes_per_second = 0;
            entry.phase = match (intent, outcome) {
                (ActiveIntent::Deleting, _) => TaskPhase::Deleting,
                (_, Ok(())) => TaskPhase::Completed,
                (ActiveIntent::Pausing, Err(DownloadFailure::Cancelled)) => TaskPhase::Paused,
                (_, Err(failure)) => TaskPhase::Failed(failure),
            };
            self.publish_locked(&registry);
        }
    }
}

pub struct DownloadProvider {
    inner: Arc<ProviderInner>,
}

impl DownloadProvider {
    #[cfg(test)]
    pub(crate) fn inner(&self) -> &Arc<ProviderInner> {
        &self.inner
    }

    pub fn new(runtime: Handle, transport: Arc<TransportHub>) -> Self {
        Self::with_progress_interval(runtime, transport, DEFAULT_PROGRESS_INTERVAL)
    }

    pub fn with_progress_interval(
        runtime: Handle,
        transport: Arc<TransportHub>,
        progress_interval: Duration,
    ) -> Self {
        Self::with_options(
            runtime,
            transport,
            progress_interval,
            DownloadRetryPolicy::default(),
        )
    }

    pub fn with_options(
        runtime: Handle,
        transport: Arc<TransportHub>,
        progress_interval: Duration,
        retry_policy: DownloadRetryPolicy,
    ) -> Self {
        let (watch_tx, _) = watch::channel(Arc::from([]));
        let root_cancel = transport.lifecycle().token().child_token();
        let inner = Arc::new(ProviderInner {
            runtime,
            transport,
            progress_interval: progress_interval.max(Duration::from_millis(1)),
            retry_policy,
            root_cancel,
            registry: Mutex::new(TaskRegistry {
                entries: Vec::new(),
            }),
            watch_tx,
        });
        Self { inner }
    }

    pub fn with_retry_policy(mut self, retry_policy: DownloadRetryPolicy) -> Self {
        if let Some(inner) = Arc::get_mut(&mut self.inner) {
            inner.retry_policy = retry_policy;
        }
        self
    }

    pub fn bench_publish_tasks(&self, count: usize) -> usize {
        let mut registry = self.inner.registry.lock();
        if registry.entries.len() < count {
            for idx in registry.entries.len()..count {
                let dest = PathBuf::from(format!("bench_task_{idx}.bin"));
                let partial = PathBuf::from(format!("bench_task_{idx}.bin.part"));
                let meta_path = PathBuf::from(format!("bench_task_{idx}.bin.part.meta"));
                let url = url::Url::parse("https://example.com/model.gguf")
                    .unwrap_or_else(|_| unreachable!("static bench url must parse"));
                let request = DownloadRequest {
                    id: DownloadId::new_v4(),
                    url,
                    destination: dest.clone(),
                    route_key: SmolStr::new_static("download"),
                    expected_size: Some(1024),
                    expected_sha256: None,
                    max_bytes: 1024,
                };
                registry.entries.push(ManagedTask {
                    request,
                    destination_key: normalize_path_key(&dest),
                    partial: partial.clone(),
                    partial_key: normalize_path_key(&partial),
                    meta_path,
                    phase: TaskPhase::Paused,
                    downloaded_bytes: idx as u64,
                    total_bytes: Some(1024),
                    bytes_per_second: 0,
                    validator: None,
                });
            }
        }
        self.inner.publish_locked(&registry);
        registry.entries.len()
    }
}

impl Drop for DownloadProvider {
    fn drop(&mut self) {
        self.inner.root_cancel.cancel();
    }
}

impl DownloadManager for DownloadProvider {
    fn enqueue(&self, request: DownloadRequest) -> BoxFuture<'_, Result<(), DownloadFailure>> {
        Box::pin(async move {
            let partial =
                partial_path(&request.destination).ok_or(DownloadFailure::InvalidDestination)?;
            let meta_path = partial_meta_path(&request.destination)
                .ok_or(DownloadFailure::InvalidDestination)?;
            let destination_key = normalize_path_key(&request.destination);
            let partial_key = normalize_path_key(&partial);

            let mut registry = self.inner.registry.lock();
            if registry.entries.iter().any(|e| e.request.id == request.id) {
                return Err(DownloadFailure::DuplicateId);
            }
            if registry.has_path_conflict(&destination_key, &partial_key) {
                return Err(DownloadFailure::InvalidDestination);
            }
            let total_bytes = request.expected_size;
            let mut entry = ManagedTask {
                request,
                destination_key,
                partial,
                partial_key,
                meta_path,
                phase: TaskPhase::Paused,
                downloaded_bytes: 0,
                total_bytes,
                bytes_per_second: 0,
                validator: None,
            };
            ProviderInner::spawn_run(&self.inner, &mut entry);
            registry.entries.push(entry);
            self.inner.publish_locked(&registry);
            Ok(())
        })
    }

    fn pause(&self, id: DownloadId) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            let (cancel, mut done) = {
                let mut registry = self.inner.registry.lock();
                let Some(entry) = registry.find_mut(id) else {
                    return;
                };
                match &mut entry.phase {
                    TaskPhase::Active {
                        cancel,
                        done,
                        intent,
                    } => {
                        let target = (cancel.clone(), done.clone());
                        match intent {
                            ActiveIntent::Running => {
                                *intent = ActiveIntent::Pausing;
                                entry.bytes_per_second = 0;
                                self.inner.publish_locked(&registry);
                            }
                            ActiveIntent::Pausing => {}
                            ActiveIntent::Deleting => return,
                        }
                        target
                    }
                    _ => return,
                }
            };
            cancel.cancel();
            let _ = done.wait_for(|finished| *finished).await;
        })
    }

    fn resume(&self, id: DownloadId) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            let mut registry = self.inner.registry.lock();
            let Some(entry) = registry.find_mut(id) else {
                return;
            };
            if !matches!(entry.phase, TaskPhase::Paused | TaskPhase::Failed(_)) {
                return;
            }
            ProviderInner::spawn_run(&self.inner, entry);
            self.inner.publish_locked(&registry);
        })
    }

    fn delete(&self, id: DownloadId) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            let (wait_target, destination, partial, meta_path) = {
                let mut registry = self.inner.registry.lock();
                let Some(entry) = registry.find_mut(id) else {
                    return;
                };
                let destination = entry.request.destination.clone();
                let partial = entry.partial.clone();
                let meta_path = entry.meta_path.clone();
                let wait_target = match &mut entry.phase {
                    TaskPhase::Active {
                        cancel,
                        done,
                        intent,
                    } => {
                        *intent = ActiveIntent::Deleting;
                        entry.bytes_per_second = 0;
                        Some((cancel.clone(), done.clone()))
                    }
                    phase => {
                        *phase = TaskPhase::Deleting;
                        entry.bytes_per_second = 0;
                        None
                    }
                };
                self.inner.publish_locked(&registry);
                (wait_target, destination, partial, meta_path)
            };

            let (done_tx, done_rx) = oneshot::channel();
            let inner = Arc::clone(&self.inner);
            self.inner.runtime.spawn(async move {
                if let Some((cancel, mut done)) = wait_target {
                    cancel.cancel();
                    let _ = done.wait_for(|finished| *finished).await;
                }

                let _ = tokio::fs::remove_file(&partial).await;
                let _ = tokio::fs::remove_file(&meta_path).await;
                let _ = tokio::fs::remove_file(&destination).await;

                let mut registry = inner.registry.lock();
                if let Some(pos) = registry.entries.iter().position(|e| e.request.id == id) {
                    registry.entries.remove(pos);
                    inner.publish_locked(&registry);
                }
                let _ = done_tx.send(());
            });
            let _ = done_rx.await;
        })
    }

    fn tasks(&self) -> Vec<DownloadTask> {
        self.inner.watch_tx.borrow().to_vec()
    }

    fn subscribe(&self) -> watch::Receiver<Arc<[DownloadTask]>> {
        self.inner.watch_tx.subscribe()
    }
}

async fn execute_with_retries(
    inner: &ProviderInner,
    request: &DownloadRequest,
    progress: &TransferProgress,
    cancel: &CancellationToken,
) -> Result<(), DownloadFailure> {
    let mut attempt: u32 = 0;
    loop {
        match execute_download_attempt(&inner.runtime, &inner.transport, request, progress, cancel)
            .await
        {
            Ok(()) => return Ok(()),
            Err(DownloadAttemptError {
                failure,
                retry_after,
            }) => {
                if cancel.is_cancelled()
                    || !is_retryable_download_failure(failure)
                    || attempt >= inner.retry_policy.max_retries
                {
                    return Err(failure);
                }
                let delay = inner.retry_policy.delay_for_attempt(attempt, retry_after);
                attempt = attempt.saturating_add(1);
                if !delay.is_zero() {
                    tokio::select! {
                        biased;
                        _ = cancel.cancelled() => return Err(DownloadFailure::Cancelled),
                        _ = tokio::time::sleep(delay) => {}
                    }
                }
            }
        }
    }
}

async fn run_download_worker(
    inner: Arc<ProviderInner>,
    request: DownloadRequest,
    progress: Arc<TransferProgress>,
    run_cancel: CancellationToken,
    done_tx: watch::Sender<bool>,
) {
    let interval = inner.progress_interval;
    let mut ticker = tokio::time::interval_at(tokio::time::Instant::now() + interval, interval);
    ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut last_bytes = progress.downloaded();
    let mut last_tick = Instant::now();

    let download_fut = execute_with_retries(&inner, &request, &progress, &run_cancel);
    tokio::pin!(download_fut);

    let outcome = loop {
        tokio::select! {
            biased;
            res = &mut download_fut => break res,
            _ = ticker.tick() => {
                let now = Instant::now();
                let current = progress.downloaded();
                let total = progress.total();
                let speed = compute_bytes_per_second(
                    last_bytes,
                    current,
                    now.saturating_duration_since(last_tick),
                );
                last_bytes = current;
                last_tick = now;
                inner.update_progress(request.id, current, total, speed);
            }
        }
    };

    inner.finish_run(request.id, &progress, outcome);
    let _ = done_tx.send(true);
}

pub(crate) fn compute_bytes_per_second(prev_bytes: u64, curr_bytes: u64, elapsed: Duration) -> u64 {
    let secs = elapsed.as_secs_f64();
    if !(secs.is_finite() && secs > 0.0) || curr_bytes <= prev_bytes {
        return 0;
    }
    let rate = ((curr_bytes - prev_bytes) as f64) / secs;
    if !(rate.is_finite() && rate > 0.0) {
        return 0;
    }
    if rate >= u64::MAX as f64 {
        u64::MAX
    } else {
        rate.round() as u64
    }
}

pub(crate) fn normalize_path_key(path: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if !normalized.pop() {
                    normalized.push(component.as_os_str());
                }
            }
            other => normalized.push(other.as_os_str()),
        }
    }
    #[cfg(windows)]
    {
        if let Some(text) = normalized.to_str() {
            return PathBuf::from(text.to_ascii_lowercase());
        }
    }
    normalized
}

use std::{
    io,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use data_core::time::UnixMillis;
use futures::FutureExt;
use http::{
    HeaderMap, HeaderValue, Method, StatusCode,
    header::{ETAG, IF_NONE_MATCH},
};
use jiff::{Timestamp, tz::TimeZone};
use kytrix_model::{
    calendar::{
        CalendarSourceTier, CompiledMarketCalendar, MarketCalendarDocument, MarketCalendarState,
        fallback_default_calendar,
    },
    ports::MarketCalendarSource,
};
use serde::{Deserialize, Serialize};
use smol_str::{SmolStr, format_smolstr};
use tokio::{
    fs::{self, File},
    io::AsyncWriteExt,
    runtime::Handle,
    sync::{Notify, watch},
};
use tokio_util::sync::CancellationToken;
use transport::{
    http::{HttpProfile, HttpRequest},
    hub::TransportHub,
    proxy::router::RouteCheck,
};
use uuid::Uuid;

use crate::{
    endpoints::{KytrixEndpoints, ROUTE_KEY_KYTRIX},
    publish::{
        envelope::{CALENDAR_ARTIFACT_PATH, MAX_PUBLISH_ENVELOPE_BYTES, open_signed_envelope},
        keyring::PublishKeyring,
    },
};

pub const MARKET_CALENDAR_CACHE_SUBDIR: &str = "market_calendar";
const CALENDAR_FILE_NAME: &str = "calendar.json";
const META_FILE_NAME: &str = "meta.json";
const PERIODIC_REFRESH_INTERVAL: Duration = Duration::from_secs(2 * 3600);
const EMBEDDED_BASELINE_JSON: &[u8] = include_bytes!("../../assets/market_calendar_baseline.json");

pub(crate) type ClockFn = Arc<dyn Fn() -> Timestamp + Send + Sync>;

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
struct CacheMeta {
    etag: Option<String>,
    synced_at_ms: Option<i64>,
    #[serde(default)]
    revision: Option<u64>,
}

enum FetchOutcome {
    NotModified {
        new_etag: Option<String>,
        synced_at_ms: UnixMillis,
    },
    Fresh {
        raw_bytes: Vec<u8>,
        calendar: Arc<CompiledMarketCalendar>,
        new_etag: Option<String>,
        synced_at_ms: UnixMillis,
    },
    SameRevision {
        new_etag: Option<String>,
        synced_at_ms: UnixMillis,
    },
}

struct CalendarActor {
    endpoints: KytrixEndpoints,
    transport: Arc<TransportHub>,
    cache_dir: PathBuf,
    keyring: PublishKeyring,
    state_tx: watch::Sender<Arc<MarketCalendarState>>,
    refresh_notify: Arc<Notify>,
    shutdown: CancellationToken,
    clock: ClockFn,
}

pub struct MarketCalendarStore {
    state_tx: watch::Sender<Arc<MarketCalendarState>>,
    refresh_notify: Arc<Notify>,
    shutdown: CancellationToken,
}

impl MarketCalendarStore {
    pub fn new(endpoints: KytrixEndpoints, transport: Arc<TransportHub>, runtime: Handle) -> Self {
        let cache_dir = config::paths::cache_dir()
            .join("kytrix")
            .join(MARKET_CALENDAR_CACHE_SUBDIR);
        Self::with_options(
            endpoints,
            transport,
            runtime,
            cache_dir,
            PublishKeyring::default_for_build(),
        )
    }

    pub fn with_options(
        endpoints: KytrixEndpoints,
        transport: Arc<TransportHub>,
        runtime: Handle,
        cache_dir: PathBuf,
        keyring: PublishKeyring,
    ) -> Self {
        Self::with_options_and_clock(
            endpoints,
            transport,
            runtime,
            cache_dir,
            keyring,
            Arc::new(Timestamp::now),
        )
    }

    pub(crate) fn with_options_and_clock(
        endpoints: KytrixEndpoints,
        transport: Arc<TransportHub>,
        runtime: Handle,
        cache_dir: PathBuf,
        keyring: PublishKeyring,
        clock: ClockFn,
    ) -> Self {
        let initial_calendar = compile_baseline_bytes(EMBEDDED_BASELINE_JSON, &keyring);
        let initial_state = Arc::new(MarketCalendarState {
            calendar: initial_calendar,
            generation: 1,
            source_tier: CalendarSourceTier::EmbeddedBaseline,
            syncing: false,
            last_synced_at_ms: None,
            last_error: None,
        });
        let (state_tx, _) = watch::channel(initial_state);
        let refresh_notify = Arc::new(Notify::new());
        let shutdown = transport.lifecycle().token().child_token();

        let actor = CalendarActor {
            endpoints,
            transport,
            cache_dir,
            keyring,
            state_tx: state_tx.clone(),
            refresh_notify: Arc::clone(&refresh_notify),
            shutdown: shutdown.clone(),
            clock,
        };
        runtime.spawn(run_actor(actor));

        Self {
            state_tx,
            refresh_notify,
            shutdown,
        }
    }

    pub fn shutdown(&self) {
        self.shutdown.cancel();
    }
}

impl Drop for MarketCalendarStore {
    fn drop(&mut self) {
        self.shutdown.cancel();
    }
}

impl MarketCalendarSource for MarketCalendarStore {
    fn current(&self) -> Arc<MarketCalendarState> {
        Arc::clone(&self.state_tx.borrow())
    }

    fn subscribe(&self) -> watch::Receiver<Arc<MarketCalendarState>> {
        self.state_tx.subscribe()
    }

    fn refresh_now(&self) {
        self.refresh_notify.notify_one();
    }
}

impl CalendarActor {
    fn current_revision(&self) -> u64 {
        self.state_tx.borrow().calendar.revision()
    }

    fn set_syncing(&self, syncing: bool) {
        self.state_tx.send_if_modified(|current| {
            if current.syncing == syncing {
                return false;
            }
            let mut next = (**current).clone();
            next.syncing = syncing;
            *current = Arc::new(next);
            true
        });
    }

    fn publish_calendar(
        &self,
        calendar: Arc<CompiledMarketCalendar>,
        source_tier: CalendarSourceTier,
        synced_at_ms: Option<UnixMillis>,
    ) {
        self.state_tx.send_modify(|current| {
            let mut next = (**current).clone();
            let changed = !Arc::ptr_eq(&current.calendar, &calendar);
            next.calendar = calendar;
            if changed {
                next.generation += 1;
            }
            next.source_tier = source_tier;
            next.syncing = false;
            if synced_at_ms.is_some() {
                next.last_synced_at_ms = synced_at_ms;
            }
            next.last_error = None;
            *current = Arc::new(next);
        });
    }

    fn publish_not_modified(&self, synced_at_ms: UnixMillis) {
        self.state_tx.send_modify(|current| {
            let mut next = (**current).clone();
            next.syncing = false;
            next.last_synced_at_ms = Some(synced_at_ms);
            next.last_error = None;
            *current = Arc::new(next);
        });
    }

    fn publish_error(&self, err: SmolStr) {
        self.state_tx.send_modify(|current| {
            let mut next = (**current).clone();
            next.syncing = false;
            next.last_error = Some(err);
            *current = Arc::new(next);
        });
    }

    async fn load_l1_cache(&self) -> Option<String> {
        sweep_orphan_tmp_files(&self.cache_dir).await;
        let cal_path = self.cache_dir.join(CALENDAR_FILE_NAME);
        let meta_path = self.cache_dir.join(META_FILE_NAME);

        let Ok(raw_bytes) = fs::read(&cal_path).await else {
            return None;
        };

        let baseline_rev = self.current_revision();
        let Ok(opened) = open_signed_envelope::<MarketCalendarDocument>(
            &raw_bytes,
            CALENDAR_ARTIFACT_PATH,
            baseline_rev,
            &self.keyring,
        ) else {
            let _ = fs::remove_file(&cal_path).await;
            let _ = fs::remove_file(&meta_path).await;
            return None;
        };

        let meta = read_cache_meta(&meta_path).await;
        let meta_matches_revision = meta.revision == Some(opened.revision);

        if opened.revision > baseline_rev {
            let Ok(compiled) = CompiledMarketCalendar::compile(opened.revision, opened.payload)
            else {
                let _ = fs::remove_file(&cal_path).await;
                let _ = fs::remove_file(&meta_path).await;
                return None;
            };
            let synced_at = meta.synced_at_ms.and_then(UnixMillis::new);
            self.publish_calendar(
                Arc::new(compiled),
                CalendarSourceTier::DiskCached,
                synced_at,
            );
        }

        if meta_matches_revision {
            meta.etag
        } else {
            None
        }
    }

    async fn fetch_once(
        &self,
        etag: Option<&str>,
        current_revision: u64,
    ) -> Result<FetchOutcome, SmolStr> {
        let profile = HttpProfile {
            max_body_bytes: MAX_PUBLISH_ENVELOPE_BYTES,
            ..HttpProfile::metadata()
        };
        let mut headers = HeaderMap::new();
        if let Some(tag) = etag
            && let Ok(val) = HeaderValue::from_str(tag)
        {
            headers.insert(IF_NONE_MATCH, val);
        }

        let response = self
            .transport
            .http()
            .send(
                HttpRequest {
                    route_key: ROUTE_KEY_KYTRIX,
                    method: Method::GET,
                    url: self.endpoints.market_calendar_url(),
                    profile,
                    headers,
                    body: None,
                },
                &self.shutdown,
            )
            .await
            .map_err(|err| SmolStr::new(err.to_string()))?;

        let response_etag = response
            .headers()
            .get(ETAG)
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);

        let now_ms = timestamp_to_unix_millis((self.clock)());

        if response.status == StatusCode::NOT_MODIFIED {
            return Ok(FetchOutcome::NotModified {
                new_etag: response_etag,
                synced_at_ms: now_ms,
            });
        }

        if response.status != StatusCode::OK {
            return Err(format_smolstr!(
                "calendar fetch failed with HTTP {}",
                response.status.as_u16()
            ));
        }

        let body = response
            .read_bytes_limited(MAX_PUBLISH_ENVELOPE_BYTES, &self.shutdown)
            .await
            .map_err(|err| SmolStr::new(err.to_string()))?;

        let opened = open_signed_envelope::<MarketCalendarDocument>(
            &body,
            CALENDAR_ARTIFACT_PATH,
            current_revision,
            &self.keyring,
        )
        .map_err(|err| SmolStr::new(err.to_string()))?;

        if opened.revision > current_revision {
            let compiled = CompiledMarketCalendar::compile(opened.revision, opened.payload)
                .map_err(|err| SmolStr::new(err.to_string()))?;
            Ok(FetchOutcome::Fresh {
                raw_bytes: body.to_vec(),
                calendar: Arc::new(compiled),
                new_etag: response_etag,
                synced_at_ms: now_ms,
            })
        } else {
            Ok(FetchOutcome::SameRevision {
                new_etag: response_etag,
                synced_at_ms: now_ms,
            })
        }
    }

    async fn run_fetch_cycle(
        &self,
        etag: &mut Option<String>,
        failure_streak: &mut u32,
        next_retry: &mut Option<tokio::time::Instant>,
    ) {
        if self.shutdown.is_cancelled() {
            return;
        }
        self.set_syncing(true);
        let current_revision = self.current_revision();
        match self.fetch_once(etag.as_deref(), current_revision).await {
            Ok(FetchOutcome::NotModified {
                new_etag,
                synced_at_ms,
            }) => {
                if new_etag.is_some() {
                    *etag = new_etag;
                }
                let meta = CacheMeta {
                    etag: etag.clone(),
                    synced_at_ms: Some(synced_at_ms.as_i64()),
                    revision: Some(current_revision),
                };
                let _ = write_cache_meta(&self.cache_dir, &meta).await;
                self.publish_not_modified(synced_at_ms);
                *failure_streak = 0;
                *next_retry = None;
            }
            Ok(FetchOutcome::Fresh {
                raw_bytes,
                calendar,
                new_etag,
                synced_at_ms,
            }) => {
                let new_revision = calendar.revision();
                let persisted = write_atomic(
                    &self.cache_dir,
                    &self.cache_dir.join(CALENDAR_FILE_NAME),
                    &raw_bytes,
                )
                .await
                .is_ok();
                if persisted {
                    *etag = new_etag;
                    let meta = CacheMeta {
                        etag: etag.clone(),
                        synced_at_ms: Some(synced_at_ms.as_i64()),
                        revision: Some(new_revision),
                    };
                    let _ = write_cache_meta(&self.cache_dir, &meta).await;
                } else {
                    *etag = new_etag;
                }
                self.publish_calendar(
                    calendar,
                    CalendarSourceTier::RemoteFresh,
                    Some(synced_at_ms),
                );
                *failure_streak = 0;
                *next_retry = None;
            }
            Ok(FetchOutcome::SameRevision {
                new_etag,
                synced_at_ms,
            }) => {
                if new_etag.is_some() {
                    *etag = new_etag;
                }
                let meta = CacheMeta {
                    etag: etag.clone(),
                    synced_at_ms: Some(synced_at_ms.as_i64()),
                    revision: Some(current_revision),
                };
                let _ = write_cache_meta(&self.cache_dir, &meta).await;
                self.publish_not_modified(synced_at_ms);
                *failure_streak = 0;
                *next_retry = None;
            }
            Err(err) => {
                if !self.shutdown.is_cancelled() {
                    self.publish_error(err);
                    *failure_streak = failure_streak.saturating_add(1);
                    *next_retry =
                        Some(tokio::time::Instant::now() + backoff_duration(*failure_streak));
                }
            }
        }
    }
}

enum LoopTrigger {
    Immediate,
    Scheduled,
    Noop,
    Cancelled,
}

async fn run_actor(actor: CalendarActor) {
    let mut etag = actor.load_l1_cache().await;
    let calendar_url = actor.endpoints.market_calendar_url();
    let mut periodic = tokio::time::interval_at(
        tokio::time::Instant::now() + PERIODIC_REFRESH_INTERVAL,
        PERIODIC_REFRESH_INTERVAL,
    );
    periodic.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut route_rx = actor.transport.router().subscribe();
    let mut last_route = actor
        .transport
        .router()
        .resolve(&ROUTE_KEY_KYTRIX, &calendar_url)
        .ok();
    let mut failure_streak = 0u32;
    let mut next_retry: Option<tokio::time::Instant> = None;

    let _ = actor.refresh_notify.notified().now_or_never();
    actor
        .run_fetch_cycle(&mut etag, &mut failure_streak, &mut next_retry)
        .await;

    loop {
        let rollover_dur = duration_until_next_utc_rollover((actor.clock)());
        let rollover_sleep = tokio::time::sleep(rollover_dur);
        tokio::pin!(rollover_sleep);

        let retry_deadline = next_retry;
        let retry_sleep = async move {
            match retry_deadline {
                Some(deadline) => tokio::time::sleep_until(deadline).await,
                None => std::future::pending::<()>().await,
            }
        };
        tokio::pin!(retry_sleep);

        let trigger = tokio::select! {
            biased;
            _ = actor.shutdown.cancelled() => LoopTrigger::Cancelled,
            _ = actor.refresh_notify.notified() => LoopTrigger::Immediate,
            changed = route_rx.changed() => {
                if changed.is_err() {
                    LoopTrigger::Cancelled
                } else {
                    let _ = route_rx.borrow_and_update();
                    match &last_route {
                        Some(active) => match actor.transport.router().check_route(
                            &ROUTE_KEY_KYTRIX,
                            &calendar_url,
                            active,
                        ) {
                            RouteCheck::Unchanged => LoopTrigger::Noop,
                            RouteCheck::MetadataUpdated(next) => {
                                last_route = Some(next);
                                LoopTrigger::Noop
                            }
                            RouteCheck::Changed => {
                                last_route = actor
                                    .transport
                                    .router()
                                    .resolve(&ROUTE_KEY_KYTRIX, &calendar_url)
                                    .ok();
                                LoopTrigger::Immediate
                            }
                        },
                        None => {
                            let next = actor
                                .transport
                                .router()
                                .resolve(&ROUTE_KEY_KYTRIX, &calendar_url)
                                .ok();
                            if next.is_some() {
                                last_route = next;
                                LoopTrigger::Immediate
                            } else {
                                LoopTrigger::Noop
                            }
                        }
                    }
                }
            }
            _ = &mut retry_sleep => LoopTrigger::Scheduled,
            _ = periodic.tick() => LoopTrigger::Scheduled,
            _ = &mut rollover_sleep => LoopTrigger::Scheduled,
        };

        match trigger {
            LoopTrigger::Cancelled => break,
            LoopTrigger::Noop => {}
            LoopTrigger::Immediate => {
                actor
                    .run_fetch_cycle(&mut etag, &mut failure_streak, &mut next_retry)
                    .await;
            }
            LoopTrigger::Scheduled => {
                if next_retry.is_some_and(|deadline| tokio::time::Instant::now() < deadline) {
                    continue;
                }
                actor
                    .run_fetch_cycle(&mut etag, &mut failure_streak, &mut next_retry)
                    .await;
            }
        }
    }
}

pub(crate) fn compile_baseline_bytes(
    raw: &[u8],
    keyring: &PublishKeyring,
) -> Arc<CompiledMarketCalendar> {
    open_signed_envelope::<MarketCalendarDocument>(raw, CALENDAR_ARTIFACT_PATH, 0, keyring)
        .ok()
        .and_then(|opened| CompiledMarketCalendar::compile(opened.revision, opened.payload).ok())
        .map(Arc::new)
        .unwrap_or_else(fallback_default_calendar)
}

pub(crate) fn backoff_duration(attempt: u32) -> Duration {
    match attempt {
        0 | 1 => Duration::from_secs(30),
        2 => Duration::from_secs(60),
        3 => Duration::from_secs(300),
        _ => Duration::from_secs(900),
    }
}

pub(crate) fn duration_until_next_utc_rollover(now: Timestamp) -> Duration {
    let utc = now.to_zoned(TimeZone::UTC);
    let secs_into_day = u64::from(utc.hour() as u8) * 3600
        + u64::from(utc.minute() as u8) * 60
        + u64::from(utc.second() as u8);
    let remaining = 86_400u64.saturating_sub(secs_into_day).max(1);
    Duration::from_secs(remaining)
}

fn timestamp_to_unix_millis(ts: Timestamp) -> UnixMillis {
    UnixMillis::new(ts.as_millisecond()).unwrap_or(UnixMillis::ZERO)
}

async fn sweep_orphan_tmp_files(dir: &Path) {
    let Ok(mut read_dir) = fs::read_dir(dir).await else {
        return;
    };
    while let Ok(Some(entry)) = read_dir.next_entry().await {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) == Some("tmp") {
            let _ = fs::remove_file(&path).await;
        }
    }
}

async fn read_cache_meta(path: &Path) -> CacheMeta {
    let Ok(bytes) = fs::read(path).await else {
        return CacheMeta::default();
    };
    serde_json::from_slice(&bytes).unwrap_or_default()
}

async fn write_cache_meta(dir: &Path, meta: &CacheMeta) -> io::Result<()> {
    let Ok(bytes) = serde_json::to_vec(meta) else {
        return Ok(());
    };
    write_atomic(dir, &dir.join(META_FILE_NAME), &bytes).await
}

async fn write_atomic(dir: &Path, target: &Path, data: &[u8]) -> io::Result<()> {
    fs::create_dir_all(dir).await?;
    let tmp = dir.join(format!("{}.tmp", Uuid::new_v4()));
    let write_result = async {
        let mut file = File::create(&tmp).await?;
        file.write_all(data).await?;
        file.sync_all().await?;
        drop(file);
        fs::rename(&tmp, target).await
    }
    .await;
    if let Err(err) = write_result {
        let _ = fs::remove_file(&tmp).await;
        return Err(err);
    }
    Ok(())
}

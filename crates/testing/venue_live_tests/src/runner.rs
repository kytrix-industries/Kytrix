use std::{
    fmt, fs,
    future::Future,
    path::Path,
    process::ExitCode,
    sync::Arc,
    time::{Duration, Instant},
};

use config::{
    hub::VenuesSnapshot,
    schema::{LongbridgeRegion, VenueSettings},
    secret::{InMemorySecretStore, SecretStore},
};
use data_core::{
    decimal::Decimal,
    stream::{DataStream, StreamCloseReason, StreamEvent, StreamState},
    time::UnixMillis,
};
use market_model::{
    error::MarketError,
    instrument::{ListingInfo, ListingKey, ListingStatus},
    market::{
        Candle, ForceOrder, LongShortRatioPoint, MarketTrade, OpenInterestPoint, OrderBookLevel,
        OrderBookSnapshot, OrderBookUpdate, PerpMarketSnapshot, TakerVolumePoint, Ticker,
    },
    prediction::{
        PredictionCandle, PredictionEventCard, PredictionEventDetail, PredictionOrderBook,
        PredictionOrderBookUpdate, PredictionPricePoint, PredictionSeries, PredictionTrade,
    },
    venue::{VenueId, VenueRoute},
};
use market_runtime::{
    adapter::{LoadedCatalog, VenueContext},
    ws_pool::{ReconnectPolicy, WsConnectionPool},
};
use thiserror::Error;
use tokio::sync::watch;
use transport::{
    hub::{TransportHub, TransportPolicy},
    proxy::router::{DefaultSystemProxy, ProxyRouter, ProxyRule, ProxyTable},
};
use zeroize::Zeroizing;

use crate::{binance, hyperliquid, kalshi, longbridge, okx, polymarket};

pub const DEFAULT_RETRIES: u32 = 2;
pub const REST_TIMEOUT: Duration = Duration::from_secs(20);
pub const HEAVY_REST_TIMEOUT: Duration = Duration::from_secs(30);
pub const WS_ACTIVE_TIMEOUT: Duration = Duration::from_secs(15);
pub const WS_SPORADIC_CONNECT_TIMEOUT: Duration = Duration::from_secs(8);
pub const WS_SPORADIC_SETTLE_WINDOW: Duration = Duration::from_millis(1500);

pub const ENV_KALSHI_API_KEY: &str = "KYTRIX_LIVE_KALSHI_API_KEY";
pub const ENV_KALSHI_PRIVATE_KEY: &str = "KYTRIX_LIVE_KALSHI_PRIVATE_KEY";
pub const ENV_KALSHI_PRIVATE_KEY_PATH: &str = "KYTRIX_LIVE_KALSHI_PRIVATE_KEY_PATH";
pub const ENV_LONGBRIDGE_APP_KEY: &str = "KYTRIX_LIVE_LONGBRIDGE_APP_KEY";
pub const ENV_LONGBRIDGE_APP_SECRET: &str = "KYTRIX_LIVE_LONGBRIDGE_APP_SECRET";
pub const ENV_LONGBRIDGE_ACCESS_TOKEN: &str = "KYTRIX_LIVE_LONGBRIDGE_ACCESS_TOKEN";
pub const ENV_LONGBRIDGE_REGION: &str = "KYTRIX_LIVE_LONGBRIDGE_REGION";

pub const CANONICAL_VENUES: [VenueId; 6] = [
    VenueId::Binance,
    VenueId::Okx,
    VenueId::Hyperliquid,
    VenueId::Polymarket,
    VenueId::Kalshi,
    VenueId::Longbridge,
];

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CliOptions {
    pub venues: Vec<VenueId>,
    pub retries: u32,
    pub show_help: bool,
}

#[derive(Clone, Debug, Eq, PartialEq, Error)]
pub enum CliError {
    #[error("missing value for `{0}`")]
    MissingValue(&'static str),
    #[error(
        "invalid venue name `{0}` (expected one of: binance, okx, hyperliquid, polymarket, kalshi, longbridge, all)"
    )]
    InvalidVenue(String),
    #[error("empty venue list for `--venues`")]
    EmptyVenues,
    #[error("invalid retry count `{0}` (expected non-negative integer)")]
    InvalidRetries(String),
    #[error("unexpected argument `{0}`")]
    UnexpectedArgument(String),
}

#[derive(Clone, Debug, Eq, PartialEq, Error)]
pub enum CredentialEnvError {
    #[error("failed to read {var} file `{path}`: {detail}")]
    ReadFile {
        var: &'static str,
        path: String,
        detail: String,
    },
    #[error("empty private key file at {var} path `{path}`")]
    EmptyFile { var: &'static str, path: String },
    #[error("invalid {var} value `{value}` (expected one of: global, cn, hk, sg)")]
    InvalidRegion { var: &'static str, value: String },
}

#[derive(Clone)]
pub struct KalshiEnvCredentials {
    pub api_key: Zeroizing<String>,
    pub private_key: Zeroizing<String>,
}

#[derive(Clone)]
pub struct LongbridgeEnvCredentials {
    pub app_key: Zeroizing<String>,
    pub app_secret: Zeroizing<String>,
    pub access_token: Zeroizing<String>,
    pub region: LongbridgeRegion,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ProbeFailure {
    Market(MarketError),
    Assertion(String),
    StreamClosed {
        reason: StreamCloseReason,
        received_items: usize,
    },
    StepTimeout {
        timeout_ms: u64,
        phase: &'static str,
    },
}

impl ProbeFailure {
    pub const fn is_retryable(&self) -> bool {
        match self {
            Self::Market(err) => err.is_retryable(),
            Self::Assertion(_) => false,
            Self::StreamClosed { reason, .. } => matches!(reason, StreamCloseReason::Disconnected),
            Self::StepTimeout { .. } => true,
        }
    }

    pub fn assertion(msg: impl Into<String>) -> Self {
        Self::Assertion(msg.into())
    }
}

impl From<MarketError> for ProbeFailure {
    fn from(value: MarketError) -> Self {
        Self::Market(value)
    }
}

impl fmt::Display for ProbeFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Market(err) => write!(f, "{err}"),
            Self::Assertion(msg) => write!(f, "assertion failed: {msg}"),
            Self::StreamClosed {
                reason,
                received_items,
            } => write!(
                f,
                "stream closed with reason {reason:?} after {received_items} item(s)"
            ),
            Self::StepTimeout { timeout_ms, phase } => {
                write!(f, "timed out after {timeout_ms}ms during {phase}")
            }
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum VenueStatus {
    Passed { passed: usize },
    Failed { passed: usize, failed: usize },
    Skipped { reason: String },
}

#[derive(Clone, Debug)]
pub struct VenueReport {
    pub venue: VenueId,
    pub passed: usize,
    pub failed: usize,
    pub skipped_reason: Option<String>,
    pub elapsed: Duration,
}

impl VenueReport {
    pub fn new(venue: VenueId) -> Self {
        Self {
            venue,
            passed: 0,
            failed: 0,
            skipped_reason: None,
            elapsed: Duration::ZERO,
        }
    }

    pub fn skipped(venue: VenueId, reason: impl Into<String>) -> Self {
        let msg = reason.into();
        println!("[SKIP] {}: {msg}", venue.as_str());
        Self {
            venue,
            passed: 0,
            failed: 0,
            skipped_reason: Some(msg),
            elapsed: Duration::ZERO,
        }
    }

    pub fn status(&self) -> VenueStatus {
        if let Some(reason) = &self.skipped_reason {
            VenueStatus::Skipped {
                reason: reason.clone(),
            }
        } else if self.failed == 0 && self.passed > 0 {
            VenueStatus::Passed {
                passed: self.passed,
            }
        } else {
            VenueStatus::Failed {
                passed: self.passed,
                failed: self.failed,
            }
        }
    }

    pub fn is_ok(&self) -> bool {
        matches!(
            self.status(),
            VenueStatus::Passed { .. } | VenueStatus::Skipped { .. }
        )
    }

    pub fn record_pass(&mut self, step: &str, elapsed: Duration, detail: &str) {
        self.passed += 1;
        println!(
            "[PASS] {} :: {step} ({}ms) - {detail}",
            self.venue.as_str(),
            elapsed.as_millis()
        );
    }

    pub fn record_fail(&mut self, step: &str, elapsed: Duration, err: &ProbeFailure) {
        self.failed += 1;
        eprintln!(
            "[FAIL] {} :: {step} ({}ms) - {err}",
            self.venue.as_str(),
            elapsed.as_millis()
        );
    }
}

pub struct LiveHarness {
    pub ctx: VenueContext,
    pub retries: u32,
    venues_tx: watch::Sender<Arc<VenuesSnapshot>>,
}

impl LiveHarness {
    pub async fn new(
        runtime: tokio::runtime::Handle,
        retries: u32,
        kalshi_creds: Option<&KalshiEnvCredentials>,
        longbridge_creds: Option<&LongbridgeEnvCredentials>,
    ) -> Result<Self, String> {
        let proxy_table = ProxyTable::default().with_default(ProxyRule::System);
        let router = Arc::new(ProxyRouter::new(
            proxy_table,
            Arc::new(DefaultSystemProxy::default()),
        ));
        let transport = Arc::new(TransportHub::with_proxy_router(
            TransportPolicy::default(),
            router,
        ));
        let ws_pool = Arc::new(WsConnectionPool::new(
            runtime.clone(),
            Arc::clone(&transport),
            ReconnectPolicy {
                max_attempts: Some(1),
                ..ReconnectPolicy::default()
            },
        ));

        let secrets = Arc::new(InMemorySecretStore::new());
        let mut settings = VenueSettings::default();

        if let Some(creds) = kalshi_creds {
            secrets
                .set(
                    &venue_kalshi::credentials::api_key_id_secret_key(),
                    creds.api_key.clone(),
                )
                .await
                .map_err(|e| format!("failed to store kalshi api key: {e}"))?;
            secrets
                .set(
                    &venue_kalshi::credentials::rsa_private_key_secret_key(),
                    creds.private_key.clone(),
                )
                .await
                .map_err(|e| format!("failed to store kalshi private key: {e}"))?;
            settings.kalshi_has_credentials = true;
        }

        if let Some(creds) = longbridge_creds {
            secrets
                .set(
                    &venue_longbridge::credentials::app_key_secret_key(),
                    creds.app_key.clone(),
                )
                .await
                .map_err(|e| format!("failed to store longbridge app key: {e}"))?;
            secrets
                .set(
                    &venue_longbridge::credentials::app_secret_secret_key(),
                    creds.app_secret.clone(),
                )
                .await
                .map_err(|e| format!("failed to store longbridge app secret: {e}"))?;
            secrets
                .set(
                    &venue_longbridge::credentials::access_token_secret_key(),
                    creds.access_token.clone(),
                )
                .await
                .map_err(|e| format!("failed to store longbridge access token: {e}"))?;
            settings.longbridge_has_credentials = true;
            settings.longbridge_region = creds.region;
        }

        let snapshot = Arc::new(VenuesSnapshot {
            settings,
            generation: 1,
            longbridge_credentials_generation: 1,
            kalshi_credentials_generation: 1,
        });
        let (venues_tx, venues_rx) = watch::channel(snapshot);

        let ctx = VenueContext {
            runtime,
            transport,
            ws_pool,
            venues_config: venues_rx,
            secrets,
        };

        Ok(Self {
            ctx,
            retries,
            venues_tx,
        })
    }

    pub async fn run_step<T, F, Fut, V>(
        &self,
        report: &mut VenueReport,
        step: &str,
        timeout: Duration,
        mut op: F,
        mut validate: V,
    ) -> Option<T>
    where
        F: FnMut() -> Fut,
        Fut: Future<Output = Result<T, MarketError>>,
        V: FnMut(&T) -> Result<String, ProbeFailure>,
    {
        let venue = report.venue;
        let started = Instant::now();
        let outcome = execute_with_retries(
            self.retries,
            backoff_delay,
            || {
                let fut = op();
                async move {
                    match tokio::time::timeout(timeout, fut).await {
                        Ok(Ok(val)) => Ok(val),
                        Ok(Err(err)) => Err(ProbeFailure::Market(err)),
                        Err(_) => Err(ProbeFailure::StepTimeout {
                            timeout_ms: timeout.as_millis() as u64,
                            phase: "rest_call",
                        }),
                    }
                }
            },
            |val| validate(val),
            |attempt, max_retries, delay, err| {
                println!(
                    "[RETRY] {} :: {step} (attempt {attempt}/{max_retries}, backoff {}ms) - {err}",
                    venue.as_str(),
                    delay.as_millis()
                );
            },
        )
        .await;

        let elapsed = started.elapsed();
        match outcome {
            Ok((val, detail)) => {
                report.record_pass(step, elapsed, &detail);
                Some(val)
            }
            Err(err) => {
                report.record_fail(step, elapsed, &err);
                None
            }
        }
    }

    pub async fn run_ws_active<T, F, Fut, V>(
        &self,
        report: &mut VenueReport,
        step: &str,
        timeout: Duration,
        mut open: F,
        mut validate: V,
    ) -> bool
    where
        F: FnMut() -> Fut,
        Fut: Future<Output = Result<DataStream<T>, MarketError>>,
        V: FnMut(&T) -> Result<String, ProbeFailure>,
    {
        let venue = report.venue;
        let started = Instant::now();
        let outcome = execute_with_retries(
            self.retries,
            backoff_delay,
            || {
                let fut = open();
                async move {
                    let deadline = tokio::time::Instant::now() + timeout;
                    let mut stream = match tokio::time::timeout_at(deadline, fut).await {
                        Ok(Ok(s)) => s,
                        Ok(Err(err)) => return Err(ProbeFailure::Market(err)),
                        Err(_) => {
                            return Err(ProbeFailure::StepTimeout {
                                timeout_ms: timeout.as_millis() as u64,
                                phase: "ws_connect",
                            });
                        }
                    };
                    loop {
                        match tokio::time::timeout_at(deadline, stream.recv()).await {
                            Ok(Some(StreamEvent::Item(item))) => {
                                stream.cancel();
                                drop(stream);
                                return Ok(item);
                            }
                            Ok(Some(StreamEvent::Status(StreamState::Closed(reason)))) => {
                                return Err(ProbeFailure::StreamClosed {
                                    reason,
                                    received_items: 0,
                                });
                            }
                            Ok(Some(StreamEvent::Status(_) | StreamEvent::GapDetected)) => {}
                            Ok(None) => {
                                return Err(ProbeFailure::StreamClosed {
                                    reason: StreamCloseReason::Disconnected,
                                    received_items: 0,
                                });
                            }
                            Err(_) => {
                                stream.cancel();
                                drop(stream);
                                return Err(ProbeFailure::StepTimeout {
                                    timeout_ms: timeout.as_millis() as u64,
                                    phase: "ws_first_item",
                                });
                            }
                        }
                    }
                }
            },
            |item| validate(item),
            |attempt, max_retries, delay, err| {
                println!(
                    "[RETRY] {} :: {step} (attempt {attempt}/{max_retries}, backoff {}ms) - {err}",
                    venue.as_str(),
                    delay.as_millis()
                );
            },
        )
        .await;

        let elapsed = started.elapsed();
        match outcome {
            Ok((_, detail)) => {
                report.record_pass(step, elapsed, &detail);
                true
            }
            Err(err) => {
                report.record_fail(step, elapsed, &err);
                false
            }
        }
    }

    pub async fn run_ws_sporadic<T, F, Fut, V>(
        &self,
        report: &mut VenueReport,
        step: &str,
        connect_timeout: Duration,
        mut open: F,
        mut validate: V,
    ) -> bool
    where
        F: FnMut() -> Fut,
        Fut: Future<Output = Result<DataStream<T>, MarketError>>,
        V: FnMut(&T) -> Result<String, ProbeFailure>,
    {
        let venue = report.venue;
        let started = Instant::now();
        let outcome = execute_with_retries(
            self.retries,
            backoff_delay,
            || {
                let fut = open();
                async move {
                    let connect_deadline = tokio::time::Instant::now() + connect_timeout;
                    let mut stream = match tokio::time::timeout_at(connect_deadline, fut).await {
                        Ok(Ok(s)) => s,
                        Ok(Err(err)) => return Err(ProbeFailure::Market(err)),
                        Err(_) => {
                            return Err(ProbeFailure::StepTimeout {
                                timeout_ms: connect_timeout.as_millis() as u64,
                                phase: "ws_connect",
                            });
                        }
                    };

                    let mut reached_live = stream.state() == StreamState::Live;
                    while !reached_live {
                        match tokio::time::timeout_at(connect_deadline, stream.recv()).await {
                            Ok(Some(StreamEvent::Item(item))) => {
                                stream.cancel();
                                drop(stream);
                                return Ok(Some(item));
                            }
                            Ok(Some(StreamEvent::Status(StreamState::Live))) => {
                                reached_live = true;
                            }
                            Ok(Some(StreamEvent::Status(StreamState::Closed(reason)))) => {
                                return Err(ProbeFailure::StreamClosed {
                                    reason,
                                    received_items: 0,
                                });
                            }
                            Ok(Some(StreamEvent::Status(_) | StreamEvent::GapDetected)) => {}
                            Ok(None) => {
                                return Err(ProbeFailure::StreamClosed {
                                    reason: StreamCloseReason::Disconnected,
                                    received_items: 0,
                                });
                            }
                            Err(_) => {
                                stream.cancel();
                                drop(stream);
                                return Err(ProbeFailure::StepTimeout {
                                    timeout_ms: connect_timeout.as_millis() as u64,
                                    phase: "ws_live_handshake",
                                });
                            }
                        }
                    }

                    let settle_deadline = tokio::time::Instant::now() + WS_SPORADIC_SETTLE_WINDOW;
                    loop {
                        match tokio::time::timeout_at(settle_deadline, stream.recv()).await {
                            Ok(Some(StreamEvent::Item(item))) => {
                                stream.cancel();
                                drop(stream);
                                return Ok(Some(item));
                            }
                            Ok(Some(StreamEvent::Status(StreamState::Closed(reason)))) => {
                                return Err(ProbeFailure::StreamClosed {
                                    reason,
                                    received_items: 0,
                                });
                            }
                            Ok(Some(StreamEvent::Status(_) | StreamEvent::GapDetected)) => {}
                            Ok(None) => {
                                return Err(ProbeFailure::StreamClosed {
                                    reason: StreamCloseReason::Disconnected,
                                    received_items: 0,
                                });
                            }
                            Err(_) => {
                                stream.cancel();
                                drop(stream);
                                return Ok(None);
                            }
                        }
                    }
                }
            },
            |maybe_item| match maybe_item {
                Some(item) => {
                    let detail = validate(item)?;
                    Ok(format!("live + item ({detail})"))
                }
                None => Ok("connected/live, no protocol error".to_owned()),
            },
            |attempt, max_retries, delay, err| {
                println!(
                    "[RETRY] {} :: {step} (attempt {attempt}/{max_retries}, backoff {}ms) - {err}",
                    venue.as_str(),
                    delay.as_millis()
                );
            },
        )
        .await;

        let elapsed = started.elapsed();
        match outcome {
            Ok((_, detail)) => {
                report.record_pass(step, elapsed, &detail);
                true
            }
            Err(err) => {
                report.record_fail(step, elapsed, &err);
                false
            }
        }
    }

    pub async fn shutdown(self) {
        let _ = self.ctx.transport.shutdown(Duration::from_secs(3)).await;
        drop(self.venues_tx);
    }
}

pub async fn execute_with_retries<T, Op, Fut, Val, OnRetry>(
    max_retries: u32,
    delay_fn: fn(u32) -> Duration,
    mut op: Op,
    mut validate: Val,
    mut on_retry: OnRetry,
) -> Result<(T, String), ProbeFailure>
where
    Op: FnMut() -> Fut,
    Fut: Future<Output = Result<T, ProbeFailure>>,
    Val: FnMut(&T) -> Result<String, ProbeFailure>,
    OnRetry: FnMut(u32, u32, Duration, &ProbeFailure),
{
    let mut attempt = 0u32;
    loop {
        let result = match op().await {
            Ok(val) => match validate(&val) {
                Ok(detail) => return Ok((val, detail)),
                Err(err) => Err(err),
            },
            Err(err) => Err(err),
        };
        let err = match result {
            Ok(ok) => return Ok(ok),
            Err(err) => err,
        };
        if !err.is_retryable() || attempt >= max_retries {
            return Err(err);
        }
        let delay = delay_fn(attempt);
        attempt += 1;
        on_retry(attempt, max_retries, delay, &err);
        if !delay.is_zero() {
            tokio::time::sleep(delay).await;
        }
    }
}

pub const fn backoff_delay(retry_index: u32) -> Duration {
    let shift = if retry_index > 4 { 4 } else { retry_index };
    Duration::from_secs(1u64 << shift)
}

pub fn parse_cli_args(args: impl IntoIterator<Item = String>) -> Result<CliOptions, CliError> {
    let mut venues: Option<Vec<VenueId>> = None;
    let mut retries = DEFAULT_RETRIES;
    let mut show_help = false;
    let mut iter = args.into_iter();

    while let Some(arg) = iter.next() {
        if arg == "--help" || arg == "-h" {
            show_help = true;
            continue;
        }
        if arg == "--venues" {
            let raw = iter.next().ok_or(CliError::MissingValue("--venues"))?;
            venues = Some(parse_venues_csv(&raw)?);
            continue;
        }
        if let Some(raw) = arg.strip_prefix("--venues=") {
            venues = Some(parse_venues_csv(raw)?);
            continue;
        }
        if arg == "--retries" {
            let raw = iter.next().ok_or(CliError::MissingValue("--retries"))?;
            retries = raw
                .parse::<u32>()
                .map_err(|_| CliError::InvalidRetries(raw))?;
            continue;
        }
        if let Some(raw) = arg.strip_prefix("--retries=") {
            retries = raw
                .parse::<u32>()
                .map_err(|_| CliError::InvalidRetries(raw.to_owned()))?;
            continue;
        }
        return Err(CliError::UnexpectedArgument(arg));
    }

    Ok(CliOptions {
        venues: venues.unwrap_or_else(|| CANONICAL_VENUES.to_vec()),
        retries,
        show_help,
    })
}

pub fn parse_venues_csv(raw: &str) -> Result<Vec<VenueId>, CliError> {
    let mut out = Vec::new();
    let mut saw_all = false;

    for part in raw.split(',') {
        let token = part.trim();
        if token.is_empty() {
            continue;
        }
        let lower = token.to_ascii_lowercase();
        if lower == "all" {
            saw_all = true;
            continue;
        }
        let venue = match lower.as_str() {
            "binance" => VenueId::Binance,
            "okx" => VenueId::Okx,
            "hyperliquid" => VenueId::Hyperliquid,
            "polymarket" => VenueId::Polymarket,
            "kalshi" => VenueId::Kalshi,
            "longbridge" => VenueId::Longbridge,
            _ => return Err(CliError::InvalidVenue(token.to_owned())),
        };
        if !out.contains(&venue) {
            out.push(venue);
        }
    }

    if saw_all {
        return Ok(CANONICAL_VENUES.to_vec());
    }
    if out.is_empty() {
        return Err(CliError::EmptyVenues);
    }
    Ok(out)
}

pub fn load_kalshi_env_credentials_with<F>(
    mut get_env: F,
) -> Result<Option<KalshiEnvCredentials>, CredentialEnvError>
where
    F: FnMut(&str) -> Option<String>,
{
    let api_key = non_empty_trimmed(get_env(ENV_KALSHI_API_KEY));
    let inline_key = non_empty_trimmed(get_env(ENV_KALSHI_PRIVATE_KEY));
    let key_path = non_empty_trimmed(get_env(ENV_KALSHI_PRIVATE_KEY_PATH));

    let Some(api_key) = api_key else {
        return Ok(None);
    };
    let private_key = if let Some(inline) = inline_key {
        inline
    } else if let Some(path) = key_path {
        let content =
            fs::read_to_string(Path::new(&path)).map_err(|err| CredentialEnvError::ReadFile {
                var: ENV_KALSHI_PRIVATE_KEY_PATH,
                path: path.clone(),
                detail: err.to_string(),
            })?;
        if content.trim().is_empty() {
            return Err(CredentialEnvError::EmptyFile {
                var: ENV_KALSHI_PRIVATE_KEY_PATH,
                path,
            });
        }
        content
    } else {
        return Ok(None);
    };

    Ok(Some(KalshiEnvCredentials {
        api_key: Zeroizing::new(api_key),
        private_key: Zeroizing::new(private_key),
    }))
}

pub fn parse_longbridge_region(raw: &str) -> Result<LongbridgeRegion, CredentialEnvError> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "" | "global" | "hk" | "sg" => Ok(LongbridgeRegion::Global),
        "cn" | "china" => Ok(LongbridgeRegion::China),
        other => Err(CredentialEnvError::InvalidRegion {
            var: ENV_LONGBRIDGE_REGION,
            value: other.to_owned(),
        }),
    }
}

pub fn load_longbridge_env_credentials_with<F>(
    mut get_env: F,
) -> Result<Option<LongbridgeEnvCredentials>, CredentialEnvError>
where
    F: FnMut(&str) -> Option<String>,
{
    let app_key = non_empty_trimmed(get_env(ENV_LONGBRIDGE_APP_KEY));
    let app_secret = non_empty_trimmed(get_env(ENV_LONGBRIDGE_APP_SECRET));
    let access_token = non_empty_trimmed(get_env(ENV_LONGBRIDGE_ACCESS_TOKEN));

    let (Some(app_key), Some(app_secret), Some(access_token)) = (app_key, app_secret, access_token)
    else {
        return Ok(None);
    };

    let region = match get_env(ENV_LONGBRIDGE_REGION) {
        Some(raw) => parse_longbridge_region(&raw)?,
        None => LongbridgeRegion::Global,
    };

    Ok(Some(LongbridgeEnvCredentials {
        app_key: Zeroizing::new(app_key),
        app_secret: Zeroizing::new(app_secret),
        access_token: Zeroizing::new(access_token),
        region,
    }))
}

fn non_empty_trimmed(raw: Option<String>) -> Option<String> {
    let val = raw?;
    let trimmed = val.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

pub fn print_usage() {
    println!(concat!(
        "Usage: venue_live_tests [OPTIONS]\n",
        "\n",
        "Options:\n",
        "  --venues <csv>    Comma-separated venues from {{binance,okx,hyperliquid,polymarket,kalshi,longbridge}} or `all` (default: all)\n",
        "  --retries <u32>   Max retries per probe step on transient network errors (default: 2)\n",
        "  -h, --help        Print this help message\n",
        "\n",
        "Optional Credentials Environment Variables:\n",
        "  Kalshi:     KYTRIX_LIVE_KALSHI_API_KEY + (KYTRIX_LIVE_KALSHI_PRIVATE_KEY | KYTRIX_LIVE_KALSHI_PRIVATE_KEY_PATH)\n",
        "  Longbridge: KYTRIX_LIVE_LONGBRIDGE_APP_KEY + KYTRIX_LIVE_LONGBRIDGE_APP_SECRET + KYTRIX_LIVE_LONGBRIDGE_ACCESS_TOKEN\n",
        "              [optional] KYTRIX_LIVE_LONGBRIDGE_REGION=global|cn|hk|sg (default: global)\n",
    ));
}

pub fn run_main() -> ExitCode {
    let options = match parse_cli_args(std::env::args().skip(1)) {
        Ok(opts) => opts,
        Err(err) => {
            eprintln!("error: {err}");
            print_usage();
            return ExitCode::FAILURE;
        }
    };
    if options.show_help {
        print_usage();
        return ExitCode::SUCCESS;
    }

    let kalshi_creds = if options.venues.contains(&VenueId::Kalshi) {
        match load_kalshi_env_credentials_with(|k| std::env::var(k).ok()) {
            Ok(creds) => creds,
            Err(err) => {
                eprintln!("error: {err}");
                return ExitCode::FAILURE;
            }
        }
    } else {
        None
    };

    let longbridge_creds = if options.venues.contains(&VenueId::Longbridge) {
        match load_longbridge_env_credentials_with(|k| std::env::var(k).ok()) {
            Ok(creds) => creds,
            Err(err) => {
                eprintln!("error: {err}");
                return ExitCode::FAILURE;
            }
        }
    } else {
        None
    };

    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(err) => {
            eprintln!("error: failed to build tokio runtime: {err}");
            return ExitCode::FAILURE;
        }
    };

    let handle = runtime.handle().clone();
    let success = runtime.block_on(async move {
        let harness = match LiveHarness::new(
            handle,
            options.retries,
            kalshi_creds.as_ref(),
            longbridge_creds.as_ref(),
        )
        .await
        {
            Ok(h) => h,
            Err(err) => {
                eprintln!("error: {err}");
                return false;
            }
        };

        let suite_start = Instant::now();
        let mut reports = Vec::with_capacity(options.venues.len());

        for venue in options.venues {
            println!("=== Live Protocol Probe: {} ===", venue.as_str());
            let venue_start = Instant::now();
            let mut report = match venue {
                VenueId::Binance => binance::run(&harness).await,
                VenueId::Okx => okx::run(&harness).await,
                VenueId::Hyperliquid => hyperliquid::run(&harness).await,
                VenueId::Polymarket => polymarket::run(&harness).await,
                VenueId::Kalshi => kalshi::run(&harness, kalshi_creds.is_some()).await,
                VenueId::Longbridge => longbridge::run(&harness, longbridge_creds.is_some()).await,
            };
            report.elapsed = venue_start.elapsed();
            harness.ctx.ws_pool.close_venue(venue);
            reports.push(report);
        }

        harness.shutdown().await;

        println!("\n=== Live Protocol Probe Summary ===");
        let mut all_ok = true;
        for report in &reports {
            if !report.is_ok() {
                all_ok = false;
            }
            match report.status() {
                VenueStatus::Passed { passed } => {
                    println!(
                        "  [PASS] {:12} {passed} step(s) passed ({}ms)",
                        report.venue.as_str(),
                        report.elapsed.as_millis()
                    );
                }
                VenueStatus::Skipped { reason } => {
                    println!("  [SKIP] {:12} {reason}", report.venue.as_str());
                }
                VenueStatus::Failed { passed, failed } => {
                    println!(
                        "  [FAIL] {:12} {passed} passed, {failed} failed ({}ms)",
                        report.venue.as_str(),
                        report.elapsed.as_millis()
                    );
                }
            }
        }
        println!("Total elapsed: {}ms", suite_start.elapsed().as_millis());
        all_ok
    });

    if success {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

pub fn pick_preferred_listing(
    catalog: &LoadedCatalog,
    route: &VenueRoute,
    preferred_symbols: &[&str],
    preferred_quotes: &[&str],
) -> Option<ListingKey> {
    let scoped: Vec<&ListingInfo> = catalog
        .listings
        .iter()
        .filter(|item| item.key.route == *route)
        .collect();

    for &sym in preferred_symbols {
        if let Some(found) = scoped
            .iter()
            .find(|item| item.status == ListingStatus::Trading && item.key.symbol == sym)
        {
            return Some(found.key.clone());
        }
    }
    for &quote in preferred_quotes {
        if let Some(found) = scoped
            .iter()
            .find(|item| item.status == ListingStatus::Trading && item.quote() == quote)
        {
            return Some(found.key.clone());
        }
    }
    scoped
        .iter()
        .find(|item| item.status == ListingStatus::Trading)
        .or_else(|| scoped.first())
        .map(|item| item.key.clone())
}

pub fn check_catalog_scope(
    catalog: &LoadedCatalog,
    route: &VenueRoute,
) -> Result<usize, ProbeFailure> {
    if !catalog.scopes.iter().any(|scope| scope.route == *route) {
        return Err(ProbeFailure::assertion(format!(
            "catalog missing expected scope `{}:{}`",
            route.venue.as_str(),
            route.scope.as_str()
        )));
    }
    let mut trading_count = 0usize;
    for listing in catalog.listings.iter().filter(|l| l.key.route == *route) {
        if listing.key.symbol.is_empty() || listing.native_symbol.is_empty() {
            return Err(ProbeFailure::assertion(format!(
                "listing in scope `{}` has empty symbol",
                route.scope.as_str()
            )));
        }
        if listing.price_tick() <= Decimal::ZERO || listing.qty_step() <= Decimal::ZERO {
            return Err(ProbeFailure::assertion(format!(
                "listing `{}` has non-positive tick/step",
                listing.key.symbol
            )));
        }
        if listing.status == ListingStatus::Trading {
            trading_count += 1;
        }
    }
    if trading_count == 0 {
        return Err(ProbeFailure::assertion(format!(
            "scope `{}` has zero active trading listings",
            route.scope.as_str()
        )));
    }
    Ok(trading_count)
}

pub fn check_candles(candles: &[Candle]) -> Result<String, ProbeFailure> {
    if candles.is_empty() {
        return Err(ProbeFailure::assertion("candles response is empty"));
    }
    let mut prev_ts: Option<UnixMillis> = None;
    for c in candles {
        check_single_candle(c)?;
        if let Some(prev) = prev_ts
            && c.open_time <= prev
        {
            return Err(ProbeFailure::assertion(format!(
                "candles not strictly ascending: {} <= {}",
                c.open_time.as_i64(),
                prev.as_i64()
            )));
        }
        prev_ts = Some(c.open_time);
    }
    let last = candles.last().expect("non-empty candles");
    Ok(format!("count={} last_close={}", candles.len(), last.close))
}

pub fn check_single_candle(candle: &Candle) -> Result<String, ProbeFailure> {
    if candle.open_time.as_i64() <= 0 {
        return Err(ProbeFailure::assertion("candle has non-positive open_time"));
    }
    if candle.open <= Decimal::ZERO
        || candle.high <= Decimal::ZERO
        || candle.low <= Decimal::ZERO
        || candle.close <= Decimal::ZERO
    {
        return Err(ProbeFailure::assertion(format!(
            "candle has non-positive OHLC: o={} h={} l={} c={}",
            candle.open, candle.high, candle.low, candle.close
        )));
    }
    if candle.low > candle.high
        || candle.open < candle.low
        || candle.open > candle.high
        || candle.close < candle.low
        || candle.close > candle.high
    {
        return Err(ProbeFailure::assertion(format!(
            "candle OHLC invariant broken: o={} h={} l={} c={}",
            candle.open, candle.high, candle.low, candle.close
        )));
    }
    if candle.volume.is_sign_negative() || candle.quote_volume.is_sign_negative() {
        return Err(ProbeFailure::assertion("candle volume is negative"));
    }
    Ok(format!("close={} vol={}", candle.close, candle.volume))
}

pub fn check_order_book(book: &OrderBookSnapshot) -> Result<String, ProbeFailure> {
    if book.bids.is_empty() || book.asks.is_empty() {
        return Err(ProbeFailure::assertion(format!(
            "order book has empty side: bids={} asks={}",
            book.bids.len(),
            book.asks.len()
        )));
    }
    check_book_levels_positive(&book.bids, "bid")?;
    check_book_levels_positive(&book.asks, "ask")?;
    for pair in book.bids.windows(2) {
        if pair[0].price < pair[1].price {
            return Err(ProbeFailure::assertion(format!(
                "bids not sorted descending: {} < {}",
                pair[0].price, pair[1].price
            )));
        }
    }
    for pair in book.asks.windows(2) {
        if pair[0].price > pair[1].price {
            return Err(ProbeFailure::assertion(format!(
                "asks not sorted ascending: {} > {}",
                pair[0].price, pair[1].price
            )));
        }
    }
    let best_bid = book.bids[0].price;
    let best_ask = book.asks[0].price;
    if best_bid >= best_ask {
        return Err(ProbeFailure::assertion(format!(
            "crossed order book: best_bid={best_bid} >= best_ask={best_ask}"
        )));
    }
    Ok(format!(
        "bids={} asks={} spread={best_bid}..{best_ask}",
        book.bids.len(),
        book.asks.len()
    ))
}

pub fn check_order_book_lenient_empty(book: &OrderBookSnapshot) -> Result<String, ProbeFailure> {
    check_book_levels_positive(&book.bids, "bid")?;
    check_book_levels_positive(&book.asks, "ask")?;
    if !book.bids.is_empty() && !book.asks.is_empty() {
        let best_bid = book.bids[0].price;
        let best_ask = book.asks[0].price;
        if best_bid > best_ask {
            return Err(ProbeFailure::assertion(format!(
                "crossed order book: best_bid={best_bid} > best_ask={best_ask}"
            )));
        }
    }
    Ok(format!("bids={} asks={}", book.bids.len(), book.asks.len()))
}

fn check_book_levels_positive(levels: &[OrderBookLevel], side: &str) -> Result<(), ProbeFailure> {
    for level in levels {
        if level.price <= Decimal::ZERO || level.quantity <= Decimal::ZERO {
            return Err(ProbeFailure::assertion(format!(
                "order book {side} level has non-positive values: px={} qty={}",
                level.price, level.quantity
            )));
        }
    }
    Ok(())
}

pub fn check_order_book_update(update: &OrderBookUpdate) -> Result<String, ProbeFailure> {
    for level in update.bids.iter().chain(update.asks.iter()) {
        if level.price <= Decimal::ZERO || level.quantity.is_sign_negative() {
            return Err(ProbeFailure::assertion(format!(
                "order book update has invalid level: px={} qty={}",
                level.price, level.quantity
            )));
        }
    }
    if update.bids.is_empty() && update.asks.is_empty() {
        return Err(ProbeFailure::assertion(
            "order book update has neither bids nor asks",
        ));
    }
    Ok(format!(
        "snapshot={} seq={}..{} bids={} asks={}",
        update.is_snapshot,
        update.first_sequence,
        update.last_sequence,
        update.bids.len(),
        update.asks.len()
    ))
}

pub fn check_trades(trades: &[MarketTrade]) -> Result<String, ProbeFailure> {
    if trades.is_empty() {
        return Err(ProbeFailure::assertion("trades response is empty"));
    }
    for trade in trades {
        check_single_trade(trade)?;
    }
    let last = trades.last().expect("non-empty trades");
    Ok(format!(
        "count={} last_px={} last_qty={}",
        trades.len(),
        last.price,
        last.quantity
    ))
}

pub fn check_trades_allow_empty(trades: &[MarketTrade]) -> Result<String, ProbeFailure> {
    for trade in trades {
        check_single_trade(trade)?;
    }
    Ok(format!("count={}", trades.len()))
}

pub fn check_single_trade(trade: &MarketTrade) -> Result<String, ProbeFailure> {
    if trade.price <= Decimal::ZERO || trade.quantity <= Decimal::ZERO {
        return Err(ProbeFailure::assertion(format!(
            "trade has non-positive price/qty: px={} qty={}",
            trade.price, trade.quantity
        )));
    }
    if trade.timestamp.as_i64() <= 0 {
        return Err(ProbeFailure::assertion("trade has non-positive timestamp"));
    }
    Ok(format!(
        "px={} qty={} side={:?}",
        trade.price, trade.quantity, trade.side
    ))
}

pub fn check_force_order(order: &ForceOrder) -> Result<String, ProbeFailure> {
    if order.price <= Decimal::ZERO || order.quantity <= Decimal::ZERO {
        return Err(ProbeFailure::assertion(format!(
            "force order has non-positive price/qty: px={} qty={}",
            order.price, order.quantity
        )));
    }
    if order.timestamp.as_i64() <= 0 {
        return Err(ProbeFailure::assertion(
            "force order has non-positive timestamp",
        ));
    }
    Ok(format!(
        "{} {:?} px={} qty={}",
        order.listing.symbol, order.position_side, order.price, order.quantity
    ))
}

pub fn check_ticker(ticker: &Ticker) -> Result<String, ProbeFailure> {
    if ticker.last <= Decimal::ZERO {
        return Err(ProbeFailure::assertion(format!(
            "ticker {} has non-positive last price {}",
            ticker.listing.symbol, ticker.last
        )));
    }
    if ticker.open.is_sign_negative() || ticker.volume.is_sign_negative() {
        return Err(ProbeFailure::assertion(format!(
            "ticker {} has negative open/volume",
            ticker.listing.symbol
        )));
    }
    if let (Some(low), Some(high)) = (ticker.low, ticker.high)
        && low > high
    {
        return Err(ProbeFailure::assertion(format!(
            "ticker {} has low {low} > high {high}",
            ticker.listing.symbol
        )));
    }
    Ok(format!("last={} vol={}", ticker.last, ticker.volume))
}

pub fn check_all_tickers(
    tickers: &[Ticker],
    expected_listing: &ListingKey,
) -> Result<String, ProbeFailure> {
    if tickers.is_empty() {
        return Err(ProbeFailure::assertion("all_tickers returned empty vec"));
    }
    let Some(matched) = tickers.iter().find(|t| t.listing == *expected_listing) else {
        return Err(ProbeFailure::assertion(format!(
            "all_tickers missing expected listing `{}` (returned {} tickers)",
            expected_listing.symbol,
            tickers.len()
        )));
    };
    let matched_detail = check_ticker(matched)?;
    Ok(format!("count={} matched({matched_detail})", tickers.len()))
}

pub fn check_perp_snapshots(
    snaps: &[PerpMarketSnapshot],
    expected_listing: &ListingKey,
) -> Result<String, ProbeFailure> {
    if snaps.is_empty() {
        return Err(ProbeFailure::assertion(
            "all_perp_snapshots returned empty vec",
        ));
    }
    let Some(matched) = snaps.iter().find(|s| s.listing == *expected_listing) else {
        return Err(ProbeFailure::assertion(format!(
            "all_perp_snapshots missing expected listing `{}` (returned {} snapshots)",
            expected_listing.symbol,
            snaps.len()
        )));
    };
    if matched.last <= Decimal::ZERO {
        return Err(ProbeFailure::assertion(format!(
            "perp snapshot {} has non-positive last {}",
            matched.listing.symbol, matched.last
        )));
    }
    if let Some(mark) = matched.mark_price
        && mark <= Decimal::ZERO
    {
        return Err(ProbeFailure::assertion(format!(
            "perp snapshot {} has non-positive mark_price {mark}",
            matched.listing.symbol
        )));
    }
    Ok(format!(
        "count={} matched_last={} funding={:?}",
        snaps.len(),
        matched.last,
        matched.funding_rate
    ))
}

pub fn check_open_interest(points: &[OpenInterestPoint]) -> Result<String, ProbeFailure> {
    if points.is_empty() {
        return Err(ProbeFailure::assertion("open_interest returned empty vec"));
    }
    let mut prev: Option<UnixMillis> = None;
    for pt in points {
        if pt.timestamp.as_i64() <= 0 || pt.quantity.is_sign_negative() {
            return Err(ProbeFailure::assertion(
                "open_interest point has invalid timestamp or negative quantity",
            ));
        }
        if let Some(p) = prev
            && pt.timestamp < p
        {
            return Err(ProbeFailure::assertion(
                "open_interest points are not ascending",
            ));
        }
        prev = Some(pt.timestamp);
    }
    let last = points.last().expect("non-empty open_interest");
    Ok(format!(
        "count={} latest_oi={}",
        points.len(),
        last.quantity
    ))
}

pub fn check_ratio_points(points: &[LongShortRatioPoint]) -> Result<String, ProbeFailure> {
    if points.is_empty() {
        return Err(ProbeFailure::assertion("ratio stats returned empty vec"));
    }
    let mut prev: Option<UnixMillis> = None;
    for pt in points {
        if pt.timestamp.as_i64() <= 0 || pt.ratio.is_sign_negative() {
            return Err(ProbeFailure::assertion(
                "ratio point has invalid timestamp or negative ratio",
            ));
        }
        if let Some(p) = prev
            && pt.timestamp < p
        {
            return Err(ProbeFailure::assertion("ratio points are not ascending"));
        }
        prev = Some(pt.timestamp);
    }
    let last = points.last().expect("non-empty ratio points");
    Ok(format!(
        "count={} latest_ratio={}",
        points.len(),
        last.ratio
    ))
}

pub fn check_taker_volume(points: &[TakerVolumePoint]) -> Result<String, ProbeFailure> {
    if points.is_empty() {
        return Err(ProbeFailure::assertion("taker_volume returned empty vec"));
    }
    let mut prev: Option<UnixMillis> = None;
    for pt in points {
        if pt.timestamp.as_i64() <= 0
            || pt.buy_volume.is_sign_negative()
            || pt.sell_volume.is_sign_negative()
        {
            return Err(ProbeFailure::assertion(
                "taker_volume point has invalid timestamp or negative volume",
            ));
        }
        if let Some(p) = prev
            && pt.timestamp < p
        {
            return Err(ProbeFailure::assertion(
                "taker_volume points are not ascending",
            ));
        }
        prev = Some(pt.timestamp);
    }
    let last = points.last().expect("non-empty taker_volume");
    Ok(format!(
        "count={} latest_buy={} latest_sell={}",
        points.len(),
        last.buy_volume,
        last.sell_volume
    ))
}

pub fn check_prediction_order_book(
    book: &PredictionOrderBook,
    require_non_empty: bool,
) -> Result<String, ProbeFailure> {
    if book.tick_size <= Decimal::ZERO || book.tick_size > Decimal::ONE {
        return Err(ProbeFailure::assertion(format!(
            "prediction order book has invalid tick_size {}",
            book.tick_size
        )));
    }
    if require_non_empty && book.bids.is_empty() && book.asks.is_empty() {
        return Err(ProbeFailure::assertion(
            "prediction order book has empty bids and asks",
        ));
    }
    for level in book.bids.iter().chain(book.asks.iter()) {
        if level.price < Decimal::ZERO || level.price > Decimal::ONE {
            return Err(ProbeFailure::assertion(format!(
                "prediction book price {} outside [0, 1]",
                level.price
            )));
        }
        if level.quantity <= Decimal::ZERO {
            return Err(ProbeFailure::assertion(format!(
                "prediction book level has non-positive quantity {}",
                level.quantity
            )));
        }
    }
    Ok(format!(
        "bids={} asks={} tick={}",
        book.bids.len(),
        book.asks.len(),
        book.tick_size
    ))
}

pub fn check_prediction_order_book_updates(
    updates: &[PredictionOrderBookUpdate],
) -> Result<String, ProbeFailure> {
    if updates.is_empty() {
        return Err(ProbeFailure::assertion(
            "prediction order book update batch is empty",
        ));
    }
    for update in updates {
        match update {
            PredictionOrderBookUpdate::Replace { bids, asks, .. }
            | PredictionOrderBookUpdate::Levels { bids, asks, .. } => {
                for level in bids.iter().chain(asks.iter()) {
                    if level.price < Decimal::ZERO
                        || level.price > Decimal::ONE
                        || level.quantity.is_sign_negative()
                    {
                        return Err(ProbeFailure::assertion(format!(
                            "invalid prediction book update level: px={} qty={}",
                            level.price, level.quantity
                        )));
                    }
                }
            }
            PredictionOrderBookUpdate::TickSize { tick_size, .. } => {
                if *tick_size <= Decimal::ZERO {
                    return Err(ProbeFailure::assertion("non-positive prediction tick_size"));
                }
            }
            PredictionOrderBookUpdate::LastTrade { price, .. } => {
                if *price < Decimal::ZERO || *price > Decimal::ONE {
                    return Err(ProbeFailure::assertion(format!(
                        "prediction last_trade price {price} outside [0, 1]"
                    )));
                }
            }
        }
    }
    Ok(format!("updates={}", updates.len()))
}

fn check_probability_bounds(val: Decimal, field: &str) -> Result<(), ProbeFailure> {
    if val < Decimal::ZERO || val > Decimal::ONE {
        return Err(ProbeFailure::assertion(format!(
            "{field} value {val} outside [0, 1]"
        )));
    }
    Ok(())
}

fn check_delta_bounds(val: Decimal, field: &str) -> Result<(), ProbeFailure> {
    if val < -Decimal::ONE || val > Decimal::ONE {
        return Err(ProbeFailure::assertion(format!(
            "{field} value {val} outside [-1, 1]"
        )));
    }
    Ok(())
}

fn check_non_negative(val: Decimal, field: &str) -> Result<(), ProbeFailure> {
    if val.is_sign_negative() {
        return Err(ProbeFailure::assertion(format!(
            "{field} is negative: {val}"
        )));
    }
    Ok(())
}

pub fn check_prediction_event_card(card: &PredictionEventCard) -> Result<(), ProbeFailure> {
    if card.title.trim().is_empty() {
        return Err(ProbeFailure::assertion(
            "prediction event card has empty title",
        ));
    }
    if let Some(v) = card.volume {
        check_non_negative(v, "card.volume")?;
    }
    if let Some(v) = card.volume_24h {
        check_non_negative(v, "card.volume_24h")?;
    }
    if let Some(v) = card.liquidity {
        check_non_negative(v, "card.liquidity")?;
    }
    if let Some(v) = card.open_interest {
        check_non_negative(v, "card.open_interest")?;
    }
    if let Some(v) = card.spread {
        check_non_negative(v, "card.spread")?;
    }
    if let Some(b) = card.best_bid {
        check_probability_bounds(b, "card.best_bid")?;
    }
    if let Some(a) = card.best_ask {
        check_probability_bounds(a, "card.best_ask")?;
    }
    if let (Some(b), Some(a)) = (card.best_bid, card.best_ask)
        && b > a
    {
        return Err(ProbeFailure::assertion(format!(
            "prediction event card crossed quotes: bid={b} > ask={a}"
        )));
    }
    if let Some(d) = card.change_24h {
        check_delta_bounds(d, "card.change_24h")?;
    }
    for opt in &card.options {
        if let Some(p) = opt.probability {
            check_probability_bounds(p, "option.probability")?;
        }
        if let Some(d) = opt.change_24h {
            check_delta_bounds(d, "option.change_24h")?;
        }
    }
    Ok(())
}

pub fn check_prediction_event_detail(
    detail: &PredictionEventDetail,
    expected_url_prefix: &str,
) -> Result<String, ProbeFailure> {
    if detail.title.trim().is_empty() {
        return Err(ProbeFailure::assertion(
            "prediction event detail has empty title",
        ));
    }
    if detail.markets.is_empty() {
        return Err(ProbeFailure::assertion(
            "prediction event detail has zero markets",
        ));
    }
    let Some(url) = detail.external_url.as_deref() else {
        return Err(ProbeFailure::assertion(
            "prediction event detail missing external_url",
        ));
    };
    if !url.starts_with("https://") || !url.starts_with(expected_url_prefix) {
        return Err(ProbeFailure::assertion(format!(
            "prediction event detail unexpected external_url `{url}` (expected prefix `{expected_url_prefix}`)"
        )));
    }
    if let Some(v) = detail.volume {
        check_non_negative(v, "detail.volume")?;
    }
    if let Some(v) = detail.volume_24h {
        check_non_negative(v, "detail.volume_24h")?;
    }
    if let Some(v) = detail.liquidity {
        check_non_negative(v, "detail.liquidity")?;
    }
    if let Some(v) = detail.open_interest {
        check_non_negative(v, "detail.open_interest")?;
    }
    for market in &detail.markets {
        if let Some(v) = market.volume {
            check_non_negative(v, "market.volume")?;
        }
        if let Some(v) = market.volume_24h {
            check_non_negative(v, "market.volume_24h")?;
        }
        if let Some(v) = market.liquidity {
            check_non_negative(v, "market.liquidity")?;
        }
        if let Some(v) = market.open_interest {
            check_non_negative(v, "market.open_interest")?;
        }
        if let Some(b) = market.best_bid {
            check_probability_bounds(b, "market.best_bid")?;
        }
        if let Some(a) = market.best_ask {
            check_probability_bounds(a, "market.best_ask")?;
        }
        if let (Some(b), Some(a)) = (market.best_bid, market.best_ask)
            && b > a
        {
            return Err(ProbeFailure::assertion(format!(
                "prediction market crossed quotes: bid={b} > ask={a}"
            )));
        }
        if let Some(d) = market.change_24h {
            check_delta_bounds(d, "market.change_24h")?;
        }
        if let Some(t) = market.tick_size
            && (t <= Decimal::ZERO || t > Decimal::ONE)
        {
            return Err(ProbeFailure::assertion(format!(
                "prediction market invalid tick_size {t}"
            )));
        }
        for leg in &market.legs {
            if let Some(p) = leg.probability {
                check_probability_bounds(p, "leg.probability")?;
            }
        }
    }
    Ok(format!(
        "markets={} oracle={:?}",
        detail.markets.len(),
        detail.oracle_status
    ))
}

pub fn check_prediction_candles(
    candles: &[PredictionCandle],
    points: &[PredictionPricePoint],
    expect_candles: bool,
) -> Result<(), ProbeFailure> {
    if !expect_candles {
        if !candles.is_empty() {
            return Err(ProbeFailure::assertion(format!(
                "unexpected {} prediction candles when OHLCV is not expected",
                candles.len()
            )));
        }
        return Ok(());
    }
    if candles.len() != points.len() {
        return Err(ProbeFailure::assertion(format!(
            "prediction candles len {} != points len {}",
            candles.len(),
            points.len()
        )));
    }
    let mut prev: Option<UnixMillis> = None;
    for (candle, pt) in candles.iter().zip(points.iter()) {
        if candle.timestamp.as_i64() <= 0 {
            return Err(ProbeFailure::assertion(
                "prediction candle has non-positive timestamp",
            ));
        }
        if candle.timestamp != pt.timestamp {
            return Err(ProbeFailure::assertion(format!(
                "prediction candle timestamp {} != point timestamp {}",
                candle.timestamp.as_i64(),
                pt.timestamp.as_i64()
            )));
        }
        if candle.close != pt.probability {
            return Err(ProbeFailure::assertion(format!(
                "prediction candle close {} != point probability {}",
                candle.close, pt.probability
            )));
        }
        check_probability_bounds(candle.open, "candle.open")?;
        check_probability_bounds(candle.high, "candle.high")?;
        check_probability_bounds(candle.low, "candle.low")?;
        check_probability_bounds(candle.close, "candle.close")?;
        if candle.low > candle.high
            || candle.open < candle.low
            || candle.open > candle.high
            || candle.close < candle.low
            || candle.close > candle.high
        {
            return Err(ProbeFailure::assertion(format!(
                "prediction candle OHLC invariant broken: o={} h={} l={} c={}",
                candle.open, candle.high, candle.low, candle.close
            )));
        }
        check_non_negative(candle.volume, "candle.volume")?;
        if let Some(oi) = candle.open_interest {
            check_non_negative(oi, "candle.open_interest")?;
        }
        if let Some(p) = prev
            && candle.timestamp < p
        {
            return Err(ProbeFailure::assertion(
                "prediction candles are not ascending",
            ));
        }
        prev = Some(candle.timestamp);
    }
    Ok(())
}

pub fn check_prediction_series(
    series: &[PredictionSeries],
    expected_legs: usize,
    expect_candles: bool,
) -> Result<String, ProbeFailure> {
    if series.len() != expected_legs {
        return Err(ProbeFailure::assertion(format!(
            "prediction series length {} != expected {expected_legs}",
            series.len()
        )));
    }
    let mut total_points = 0usize;
    let mut total_candles = 0usize;
    for entry in series {
        let mut prev: Option<UnixMillis> = None;
        for pt in &entry.points {
            if pt.timestamp.as_i64() <= 0 {
                return Err(ProbeFailure::assertion(
                    "prediction series point has non-positive timestamp",
                ));
            }
            if pt.probability < Decimal::ZERO || pt.probability > Decimal::ONE {
                return Err(ProbeFailure::assertion(format!(
                    "prediction probability {} outside [0, 1]",
                    pt.probability
                )));
            }
            if let Some(p) = prev
                && pt.timestamp < p
            {
                return Err(ProbeFailure::assertion(
                    "prediction series points are not ascending",
                ));
            }
            prev = Some(pt.timestamp);
            total_points += 1;
        }
        check_prediction_candles(&entry.candles, &entry.points, expect_candles)?;
        total_candles += entry.candles.len();
    }
    Ok(format!(
        "series={} total_points={total_points} total_candles={total_candles}",
        series.len()
    ))
}

pub fn check_prediction_series_ws(series: &[PredictionSeries]) -> Result<String, ProbeFailure> {
    if series.is_empty() {
        return Err(ProbeFailure::assertion(
            "prediction series ws batch is empty",
        ));
    }
    let mut total_points = 0usize;
    for entry in series {
        for pt in &entry.points {
            if pt.probability < Decimal::ZERO || pt.probability > Decimal::ONE {
                return Err(ProbeFailure::assertion(format!(
                    "prediction ws probability {} outside [0, 1]",
                    pt.probability
                )));
            }
            total_points += 1;
        }
    }
    if total_points == 0 {
        return Err(ProbeFailure::assertion(
            "prediction series ws batch has zero points",
        ));
    }
    Ok(format!("series={} points={total_points}", series.len()))
}

pub fn check_prediction_trades(trades: &[PredictionTrade]) -> Result<String, ProbeFailure> {
    for trade in trades {
        if trade.trade_id.is_empty() {
            return Err(ProbeFailure::assertion("prediction trade has empty id"));
        }
        if trade.price < Decimal::ZERO || trade.price > Decimal::ONE {
            return Err(ProbeFailure::assertion(format!(
                "prediction trade price {} outside [0, 1]",
                trade.price
            )));
        }
        if trade.size <= Decimal::ZERO || trade.notional.is_sign_negative() {
            return Err(ProbeFailure::assertion(format!(
                "prediction trade has invalid size/notional: size={} notional={}",
                trade.size, trade.notional
            )));
        }
        if trade.timestamp.as_i64() <= 0 {
            return Err(ProbeFailure::assertion(
                "prediction trade has non-positive timestamp",
            ));
        }
    }
    Ok(format!("count={}", trades.len()))
}

pub fn check_no_unresolved_template_title(title: &str) -> Result<(), ProbeFailure> {
    let trimmed = title.trim();
    if trimmed.is_empty() {
        return Err(ProbeFailure::assertion("prediction event title is empty"));
    }
    if trimmed.to_ascii_lowercase().starts_with("template:") {
        return Err(ProbeFailure::assertion(format!(
            "unresolved template title prefix in `{trimmed}`"
        )));
    }
    Ok(())
}

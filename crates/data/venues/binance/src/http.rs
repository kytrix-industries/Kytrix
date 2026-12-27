use std::{
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};

use bytes::Bytes;
use data_core::time::{UnixMillis, ymd_to_epoch_days};
use http::{
    HeaderMap, StatusCode,
    header::{DATE, RETRY_AFTER},
};
use market_model::{error::MarketError, market::OrderBookLevel};
use market_runtime::adapter::VenueContext;
use serde::Deserialize;
use smol_str::{SmolStr, format_smolstr};
use tokio_util::sync::CancellationToken;
use transport::{
    error::TransportError,
    http::{HttpProfile, HttpRequest},
};
use url::Url;

use crate::{
    dto::BinanceErrorEnvelope,
    endpoints::{BINANCE_ROUTE_KEY, BinanceScope},
};

const STANDARD_MAX_BODY_BYTES: usize = 8 * 1024 * 1024;
const MAX_RETRY_AFTER_SECS: u64 = 300;

pub(crate) const fn catalog_http_profile() -> HttpProfile {
    HttpProfile::api()
}

pub(crate) const fn standard_http_profile() -> HttpProfile {
    let mut profile = HttpProfile::api();
    profile.max_body_bytes = STANDARD_MAX_BODY_BYTES;
    profile
}

#[derive(Default)]
pub(crate) struct BinanceRateLimits {
    spot_retry_until_ms: AtomicU64,
    perp_retry_until_ms: AtomicU64,
}

impl BinanceRateLimits {
    fn slot(&self, scope: BinanceScope) -> &AtomicU64 {
        match scope {
            BinanceScope::Spot => &self.spot_retry_until_ms,
            BinanceScope::UsdMPerp => &self.perp_retry_until_ms,
        }
    }

    pub(crate) fn check(&self, scope: BinanceScope, now_ms: u64) -> Result<(), MarketError> {
        if now_ms < self.slot(scope).load(Ordering::Acquire) {
            return Err(MarketError::RateLimited);
        }
        Ok(())
    }

    pub(crate) fn record_retry_after(&self, scope: BinanceScope, headers: &HeaderMap, now_ms: u64) {
        if let Some(delay) = parse_retry_after(headers, Duration::from_secs(MAX_RETRY_AFTER_SECS)) {
            let until = now_ms.saturating_add(u64::try_from(delay.as_millis()).unwrap_or(u64::MAX));
            self.slot(scope).fetch_max(until, Ordering::AcqRel);
        }
    }

    pub(crate) fn clear(&self) {
        self.spot_retry_until_ms.store(0, Ordering::Release);
        self.perp_retry_until_ms.store(0, Ordering::Release);
    }
}

pub(crate) fn parse_retry_after(headers: &HeaderMap, max_cap: Duration) -> Option<Duration> {
    let raw = headers.get(RETRY_AFTER)?.to_str().ok()?.trim();
    if raw.is_empty() {
        return None;
    }
    if let Ok(secs) = raw.parse::<u64>() {
        return (secs > 0).then(|| Duration::from_secs(secs).min(max_cap));
    }
    let target_ms = parse_http_date_millis(raw)?;
    let now_ms = UnixMillis::now().as_i64();
    let delta_ms = target_ms.checked_sub(now_ms)?;
    (delta_ms > 0).then(|| Duration::from_millis(delta_ms as u64).min(max_cap))
}

pub(crate) fn parse_http_date_millis(raw: &str) -> Option<i64> {
    let bytes = raw.trim().as_bytes();
    if bytes.len() < 29 || !bytes.ends_with(b" GMT") {
        return None;
    }
    if bytes[3] != b',' || bytes[4] != b' ' || bytes[7] != b' ' || bytes[11] != b' ' {
        return None;
    }
    let day = parse_2_digits(bytes[5], bytes[6])?;
    let month = parse_month(&bytes[8..11])?;
    let year = parse_4_digits(&bytes[12..16])?;
    if bytes[16] != b' ' || bytes[19] != b':' || bytes[22] != b':' {
        return None;
    }
    let hour = parse_2_digits(bytes[17], bytes[18])?;
    let minute = parse_2_digits(bytes[20], bytes[21])?;
    let second = parse_2_digits(bytes[23], bytes[24])?;
    if hour > 23 || minute > 59 || second > 60 {
        return None;
    }
    let epoch_days = ymd_to_epoch_days(year, month, day)?;
    let secs = epoch_days
        .checked_mul(86_400)?
        .checked_add(i64::from(hour) * 3_600 + i64::from(minute) * 60 + i64::from(second))?;
    secs.checked_mul(1_000)
}

fn parse_2_digits(a: u8, b: u8) -> Option<u8> {
    if !a.is_ascii_digit() || !b.is_ascii_digit() {
        return None;
    }
    Some((a - b'0') * 10 + (b - b'0'))
}

fn parse_4_digits(slice: &[u8]) -> Option<i32> {
    if slice.len() != 4 || !slice.iter().all(u8::is_ascii_digit) {
        return None;
    }
    Some(
        i32::from(slice[0] - b'0') * 1_000
            + i32::from(slice[1] - b'0') * 100
            + i32::from(slice[2] - b'0') * 10
            + i32::from(slice[3] - b'0'),
    )
}

fn parse_month(slice: &[u8]) -> Option<u8> {
    match slice {
        b"Jan" => Some(1),
        b"Feb" => Some(2),
        b"Mar" => Some(3),
        b"Apr" => Some(4),
        b"May" => Some(5),
        b"Jun" => Some(6),
        b"Jul" => Some(7),
        b"Aug" => Some(8),
        b"Sep" => Some(9),
        b"Oct" => Some(10),
        b"Nov" => Some(11),
        b"Dec" => Some(12),
        _ => None,
    }
}

pub(crate) struct HttpBytesResponse {
    pub body: Bytes,
    pub server_time: Option<UnixMillis>,
}

pub(crate) async fn get_bytes(
    ctx: &VenueContext,
    scope: BinanceScope,
    url: Url,
    profile: HttpProfile,
    rate_limits: &BinanceRateLimits,
    cancel: &CancellationToken,
) -> Result<HttpBytesResponse, MarketError> {
    let now_ms = UnixMillis::now().as_i64() as u64;
    rate_limits.check(scope, now_ms)?;
    let request = HttpRequest::get(BINANCE_ROUTE_KEY, url, profile);
    let response = ctx
        .transport
        .http()
        .send(request, cancel)
        .await
        .map_err(map_transport_error)?;
    let status = response.status;
    let server_time = response
        .headers()
        .get(DATE)
        .and_then(|v| v.to_str().ok())
        .and_then(parse_http_date_millis)
        .and_then(UnixMillis::new);
    if status == StatusCode::TOO_MANY_REQUESTS || status == StatusCode::IM_A_TEAPOT {
        let now_after = UnixMillis::now().as_i64() as u64;
        rate_limits.record_retry_after(scope, response.headers(), now_after);
        return Err(MarketError::RateLimited);
    }
    let body = response
        .read_bytes_limited(profile.max_body_bytes, cancel)
        .await
        .map_err(map_transport_error)?;
    if !status.is_success() {
        return Err(map_http_error(status, &body));
    }
    Ok(HttpBytesResponse { body, server_time })
}

pub(crate) fn decode_json<'a, T: Deserialize<'a>>(body: &'a [u8]) -> Result<T, MarketError> {
    serde_json::from_slice(body).map_err(protocol_parse_error)
}

pub(crate) async fn get_json<T: for<'de> Deserialize<'de>>(
    ctx: &VenueContext,
    scope: BinanceScope,
    url: Url,
    profile: HttpProfile,
    rate_limits: &BinanceRateLimits,
    cancel: &CancellationToken,
) -> Result<T, MarketError> {
    let resp = get_bytes(ctx, scope, url, profile, rate_limits, cancel).await?;
    decode_json(&resp.body)
}

pub(crate) fn protocol_parse_error(err: serde_json::Error) -> MarketError {
    MarketError::Protocol {
        reason: format_smolstr!("invalid binance json: {err}"),
    }
}

pub(crate) fn map_http_error(status: StatusCode, body: &[u8]) -> MarketError {
    if status == StatusCode::TOO_MANY_REQUESTS || status == StatusCode::IM_A_TEAPOT {
        return MarketError::RateLimited;
    }
    if let Ok(env) = serde_json::from_slice::<BinanceErrorEnvelope>(body) {
        if matches!(env.code, -1003 | -1015) {
            return MarketError::RateLimited;
        }
        let reason = format_smolstr!("binance error {}: {}", env.code, env.msg);
        if matches!(env.code, -1000 | -1001 | -1006 | -1007 | -1008 | -1016)
            || status.is_server_error()
        {
            return MarketError::Network {
                reason,
                retryable: true,
            };
        }
        return MarketError::InvalidRequest { reason };
    }
    let reason = format_smolstr!("binance http {}", status.as_u16());
    if status.is_server_error() {
        MarketError::Network {
            reason,
            retryable: true,
        }
    } else {
        MarketError::Protocol { reason }
    }
}

pub(crate) fn map_transport_error(err: TransportError) -> MarketError {
    if err.is_cancelled() {
        MarketError::Cancelled
    } else if err.is_timeout() {
        MarketError::Timeout
    } else {
        MarketError::Network {
            reason: SmolStr::new(err.to_string()),
            retryable: true,
        }
    }
}

pub(crate) fn ensure_sorted_levels(bids: &mut [OrderBookLevel], asks: &mut [OrderBookLevel]) {
    if !bids.windows(2).all(|w| w[0].price >= w[1].price) {
        bids.sort_by_key(|a| std::cmp::Reverse(a.price));
    }
    if !asks.windows(2).all(|w| w[0].price <= w[1].price) {
        asks.sort_by_key(|a| a.price);
    }
}

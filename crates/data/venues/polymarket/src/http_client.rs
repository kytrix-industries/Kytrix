use std::{borrow::Cow, collections::VecDeque, fmt};

use ahash::AHashMap;
use bytes::Bytes;
use data_core::{
    decimal::{Decimal, parse_decimal},
    time::UnixMillis,
};
use http::{Method, StatusCode};
use market_model::error::MarketError;
use market_runtime::adapter::VenueContext;
use parking_lot::RwLock;
use serde::{
    Deserialize, Deserializer,
    de::{self, DeserializeOwned, Visitor},
};
use smol_str::{SmolStr, format_smolstr};
use transport::{
    error::TransportError,
    http::{HttpProfile, HttpRequest},
    proxy::router::RouteKey,
};
use url::Url;

pub const POLYMARKET_ROUTE_KEY: RouteKey = RouteKey::new_static("venue:polymarket");
pub const MAX_POLYMARKET_BODY_BYTES: usize = 64 * 1024 * 1024;
pub const MAX_CONDITION_CACHE_ENTRIES: usize = 8_192;
const MAX_ERROR_BODY_BYTES: usize = 4 * 1024;
const MAX_ERROR_DETAIL_BYTES: usize = 240;

pub const fn polymarket_http_profile() -> HttpProfile {
    let mut profile = HttpProfile::api();
    profile.max_body_bytes = MAX_POLYMARKET_BODY_BYTES;
    profile
}

pub fn normalize_condition_id(raw: &str) -> Option<SmolStr> {
    let trimmed = raw.trim();
    let hex = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))?;
    if (hex.len() == 62 || hex.len() == 64) && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        Some(SmolStr::from(trimmed.to_ascii_lowercase()))
    } else {
        None
    }
}

struct ConditionCacheInner {
    map: AHashMap<SmolStr, SmolStr>,
    order: VecDeque<SmolStr>,
    max_entries: usize,
}

impl Default for ConditionCacheInner {
    fn default() -> Self {
        Self {
            map: AHashMap::new(),
            order: VecDeque::new(),
            max_entries: MAX_CONDITION_CACHE_ENTRIES,
        }
    }
}

impl ConditionCacheInner {
    fn insert_locked(&mut self, token_id: &str, condition_id: &SmolStr) {
        let token = token_id.trim();
        if token.is_empty() {
            return;
        }
        if let Some(existing) = self.map.get_mut(token) {
            if existing != condition_id {
                *existing = condition_id.clone();
            }
            return;
        }
        while self.map.len() >= self.max_entries {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            self.map.remove(&oldest);
        }
        let key = SmolStr::new(token);
        self.order.push_back(key.clone());
        self.map.insert(key, condition_id.clone());
    }
}

#[derive(Default)]
pub struct ConditionIdCache {
    inner: RwLock<ConditionCacheInner>,
}

impl ConditionIdCache {
    pub fn with_capacity(max_entries: usize) -> Self {
        let cap = max_entries.max(1);
        Self {
            inner: RwLock::new(ConditionCacheInner {
                map: AHashMap::with_capacity(cap.min(256)),
                order: VecDeque::with_capacity(cap.min(256)),
                max_entries: cap,
            }),
        }
    }

    pub fn insert(&self, token_id: &str, condition_id: &str) {
        let Some(normalized) = normalize_condition_id(condition_id) else {
            return;
        };
        self.inner.write().insert_locked(token_id, &normalized);
    }

    pub fn insert_many<'a>(&self, tokens: impl IntoIterator<Item = &'a str>, condition_id: &str) {
        let Some(normalized) = normalize_condition_id(condition_id) else {
            return;
        };
        let mut guard = self.inner.write();
        for token in tokens {
            guard.insert_locked(token, &normalized);
        }
    }

    pub fn get(&self, token_id: &str) -> Option<SmolStr> {
        self.inner.read().map.get(token_id.trim()).cloned()
    }

    pub fn clear(&self) {
        let mut guard = self.inner.write();
        guard.map.clear();
        guard.order.clear();
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct WireNumber(Option<Decimal>);

impl WireNumber {
    pub const fn from_decimal(value: Option<Decimal>) -> Self {
        Self(value)
    }

    pub fn from_str_raw(raw: &str) -> Self {
        Self(parse_decimal(raw))
    }

    pub const fn to_decimal(self) -> Option<Decimal> {
        self.0
    }
}

struct WireNumberVisitor;

impl Visitor<'_> for WireNumberVisitor {
    type Value = WireNumber;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a decimal string, integer, or finite float")
    }

    fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
        Ok(WireNumber(parse_decimal(v)))
    }

    fn visit_i64<E: de::Error>(self, v: i64) -> Result<Self::Value, E> {
        Ok(WireNumber(Some(Decimal::from(v))))
    }

    fn visit_u64<E: de::Error>(self, v: u64) -> Result<Self::Value, E> {
        Ok(WireNumber(Some(Decimal::from(v))))
    }

    fn visit_f64<E: de::Error>(self, v: f64) -> Result<Self::Value, E> {
        Ok(WireNumber(f64_to_decimal(v)))
    }

    fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
        Ok(WireNumber(None))
    }

    fn visit_none<E: de::Error>(self) -> Result<Self::Value, E> {
        Ok(WireNumber(None))
    }
}

impl<'de> Deserialize<'de> for WireNumber {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(WireNumberVisitor)
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct WireTimestamp {
    raw_ms: Option<UnixMillis>,
    trade_ms: Option<UnixMillis>,
}

impl WireTimestamp {
    pub const fn to_unix_millis(self) -> Option<UnixMillis> {
        self.raw_ms
    }

    pub const fn to_trade_unix_millis(self) -> Option<UnixMillis> {
        self.trade_ms
    }
}

struct WireTimestampVisitor;

impl Visitor<'_> for WireTimestampVisitor {
    type Value = WireTimestamp;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a unix timestamp or ISO-8601 string")
    }

    fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
        let trimmed = v.trim();
        if let Ok(raw) = trimmed.parse::<i64>() {
            Ok(WireTimestamp {
                raw_ms: UnixMillis::new(raw),
                trade_ms: normalize_epoch_to_millis(raw),
            })
        } else {
            Ok(WireTimestamp {
                raw_ms: None,
                trade_ms: parse_iso_timestamp(trimmed),
            })
        }
    }

    fn visit_i64<E: de::Error>(self, v: i64) -> Result<Self::Value, E> {
        Ok(WireTimestamp {
            raw_ms: UnixMillis::new(v),
            trade_ms: normalize_epoch_to_millis(v),
        })
    }

    fn visit_u64<E: de::Error>(self, v: u64) -> Result<Self::Value, E> {
        let parsed = i64::try_from(v).ok();
        Ok(WireTimestamp {
            raw_ms: parsed.and_then(UnixMillis::new),
            trade_ms: parsed.and_then(normalize_epoch_to_millis),
        })
    }

    fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
        Ok(WireTimestamp::default())
    }

    fn visit_none<E: de::Error>(self) -> Result<Self::Value, E> {
        Ok(WireTimestamp::default())
    }
}

impl<'de> Deserialize<'de> for WireTimestamp {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(WireTimestampVisitor)
    }
}

fn normalize_epoch_to_millis(raw: i64) -> Option<UnixMillis> {
    if raw < 0 {
        None
    } else if raw < 100_000_000_000 {
        UnixMillis::from_secs(raw)
    } else {
        UnixMillis::new(raw)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum WireId {
    Str(SmolStr),
    Int(u64),
}

impl WireId {
    pub fn to_smol_str(&self) -> SmolStr {
        match self {
            Self::Str(s) => s.clone(),
            Self::Int(n) => format_smolstr!("{n}"),
        }
    }
}

struct WireIdVisitor;

impl Visitor<'_> for WireIdVisitor {
    type Value = WireId;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a string or unsigned integer id")
    }

    fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
        Ok(WireId::Str(SmolStr::new(v)))
    }

    fn visit_u64<E: de::Error>(self, v: u64) -> Result<Self::Value, E> {
        Ok(WireId::Int(v))
    }

    fn visit_i64<E: de::Error>(self, v: i64) -> Result<Self::Value, E> {
        if let Ok(u) = u64::try_from(v) {
            Ok(WireId::Int(u))
        } else {
            Ok(WireId::Str(format_smolstr!("{v}")))
        }
    }
}

impl<'de> Deserialize<'de> for WireId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(WireIdVisitor)
    }
}

pub fn f64_to_decimal(value: f64) -> Option<Decimal> {
    if !value.is_finite() {
        return None;
    }
    Decimal::try_from(value).ok()
}

pub fn parse_raw_decimal(raw: &serde_json::value::RawValue) -> Option<Decimal> {
    let s = raw.get().trim();
    if s.is_empty() || s == "null" {
        return None;
    }
    if let Some(inner) = s.strip_prefix('"').and_then(|v| v.strip_suffix('"')) {
        if inner.as_bytes().contains(&b'\\') {
            let unescaped: String = serde_json::from_str(s).ok()?;
            return parse_decimal(&unescaped);
        }
        return parse_decimal(inner);
    }
    if let Some(d) = parse_decimal(s) {
        return Some(d);
    }
    s.parse::<f64>().ok().and_then(f64_to_decimal)
}

const DAYS_IN_MONTH: [u32; 12] = [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];

fn parse_ascii_digits(bytes: &[u8]) -> Option<u32> {
    let mut acc = 0u32;
    for &b in bytes {
        if !b.is_ascii_digit() {
            return None;
        }
        acc = acc * 10 + u32::from(b - b'0');
    }
    Some(acc)
}

fn parse_rfc3339_utc_fast(raw: &str) -> Option<UnixMillis> {
    let b = raw.as_bytes();
    if b.len() != 20
        || b[4] != b'-'
        || b[7] != b'-'
        || !matches!(b[10], b'T' | b't')
        || b[13] != b':'
        || b[16] != b':'
        || !matches!(b[19], b'Z' | b'z')
    {
        return None;
    }
    let year = i64::from(parse_ascii_digits(&b[0..4])?);
    let month = parse_ascii_digits(&b[5..7])?;
    let day = parse_ascii_digits(&b[8..10])?;
    let hour = parse_ascii_digits(&b[11..13])?;
    let min = parse_ascii_digits(&b[14..16])?;
    let sec = parse_ascii_digits(&b[17..19])?;
    if !(1..=12).contains(&month) {
        return None;
    }
    let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
    let max_day = DAYS_IN_MONTH[(month - 1) as usize] + u32::from(month == 2 && leap);
    if day == 0 || day > max_day || hour > 23 || min > 59 || sec > 59 {
        return None;
    }
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let m_adj = i64::from(if month > 2 { month - 3 } else { month + 9 });
    let doy = (153 * m_adj + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    let secs = days * 86_400 + i64::from(hour) * 3_600 + i64::from(min) * 60 + i64::from(sec);
    UnixMillis::new(secs.checked_mul(1_000)?)
}

pub fn parse_iso_timestamp(raw: &str) -> Option<UnixMillis> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(ts) = parse_rfc3339_utc_fast(trimmed) {
        return Some(ts);
    }
    let ts = trimmed
        .parse::<jiff::Timestamp>()
        .or_else(|_| {
            let bytes = trimmed.as_bytes();
            if bytes.len() >= 19
                && matches!(bytes[bytes.len() - 3], b'+' | b'-')
                && bytes[bytes.len() - 2].is_ascii_digit()
                && bytes[bytes.len() - 1].is_ascii_digit()
            {
                format_smolstr!("{trimmed}:00").parse::<jiff::Timestamp>()
            } else {
                format_smolstr!("{trimmed}T00:00:00Z").parse::<jiff::Timestamp>()
            }
        })
        .ok()?;
    UnixMillis::new(ts.as_millisecond())
}

pub fn parse_base_url(base: &str) -> Result<Url, MarketError> {
    let mut url = Url::parse(base).map_err(|_| MarketError::InvalidRequest {
        reason: SmolStr::new_static("invalid polymarket endpoint url"),
    })?;
    if url.path_segments_mut().is_err() {
        return Err(MarketError::InvalidRequest {
            reason: SmolStr::new_static("polymarket endpoint url cannot be a base"),
        });
    }
    Ok(url)
}

pub fn extend_url(base: &Url, segments: &[&str], query: &[(&str, &str)]) -> Url {
    let mut url = base.clone();
    {
        let mut path = url
            .path_segments_mut()
            .expect("validated polymarket base url supports path segments");
        path.pop_if_empty();
        for segment in segments {
            path.push(segment);
        }
    }
    if !query.is_empty() {
        let mut pairs = url.query_pairs_mut();
        for (key, value) in query {
            pairs.append_pair(key, value);
        }
    }
    url
}

pub fn build_url(
    base: &str,
    segments: &[&str],
    query: &[(&str, &str)],
) -> Result<Url, MarketError> {
    let base_url = parse_base_url(base)?;
    Ok(extend_url(&base_url, segments, query))
}

#[derive(Deserialize)]
struct ApiErrorEnvelope<'a> {
    #[serde(borrow, default, rename = "error")]
    error: Option<Cow<'a, str>>,
}

fn truncate_error_detail(raw: &str) -> Option<SmolStr> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.len() <= MAX_ERROR_DETAIL_BYTES {
        return Some(SmolStr::new(trimmed));
    }
    let mut end = MAX_ERROR_DETAIL_BYTES;
    while !trimmed.is_char_boundary(end) {
        end -= 1;
    }
    Some(SmolStr::new(&trimmed[..end]))
}

pub(crate) fn extract_error_detail(body: &[u8]) -> Option<SmolStr> {
    if body.is_empty() {
        return None;
    }
    if let Ok(env) = serde_json::from_slice::<ApiErrorEnvelope<'_>>(body)
        && let Some(msg) = env.error.as_deref().and_then(truncate_error_detail)
    {
        return Some(msg);
    }
    std::str::from_utf8(body)
        .ok()
        .and_then(truncate_error_detail)
}

pub(crate) fn decode_json_error(operation: &str, err: serde_json::Error) -> MarketError {
    MarketError::Protocol {
        reason: format_smolstr!("failed to decode polymarket {operation}: {err}"),
    }
}

pub fn map_transport_error(err: TransportError) -> MarketError {
    if err.is_cancelled() {
        MarketError::Cancelled
    } else if err.is_timeout() {
        MarketError::Timeout
    } else {
        match err {
            TransportError::ResponseBodyTooLarge { limit, actual } => {
                let reason = match actual {
                    Some(bytes) => format_smolstr!(
                        "polymarket response body too large ({bytes} bytes exceeds limit of {limit} bytes)"
                    ),
                    None => {
                        format_smolstr!("polymarket response body exceeds limit of {limit} bytes")
                    }
                };
                MarketError::Protocol { reason }
            }
            other => MarketError::Network {
                reason: SmolStr::new(other.to_string()),
                retryable: true,
            },
        }
    }
}

fn map_transport_error_for(err: TransportError, method: &Method, path: &str) -> MarketError {
    match map_transport_error(err) {
        MarketError::Protocol { reason } => MarketError::Protocol {
            reason: format_smolstr!("{method} {path}: {reason}"),
        },
        MarketError::Network { reason, retryable } => MarketError::Network {
            reason: format_smolstr!("{method} {path}: {reason}"),
            retryable,
        },
        other => other,
    }
}

pub fn map_http_status(status: StatusCode, is_order_book: bool) -> MarketError {
    match status {
        StatusCode::TOO_MANY_REQUESTS => MarketError::RateLimited,
        StatusCode::NOT_FOUND if is_order_book => MarketError::NoOrderBook,
        StatusCode::NOT_FOUND => MarketError::InvalidRequest {
            reason: SmolStr::new_static("polymarket resource not found"),
        },
        StatusCode::GONE => MarketError::Protocol {
            reason: SmolStr::new_static("polymarket endpoint retired (http 410)"),
        },
        StatusCode::REQUEST_TIMEOUT | StatusCode::GATEWAY_TIMEOUT => MarketError::Timeout,
        s if s.is_server_error() => MarketError::Network {
            reason: format_smolstr!("polymarket server error (http {})", s.as_u16()),
            retryable: true,
        },
        s if s.is_client_error() => MarketError::InvalidRequest {
            reason: format_smolstr!("polymarket request rejected (http {})", s.as_u16()),
        },
        s => MarketError::Protocol {
            reason: format_smolstr!("unexpected polymarket http status {}", s.as_u16()),
        },
    }
}

fn enrich_reason(method: &Method, path: &str, base: &str, detail: Option<&str>) -> SmolStr {
    match detail {
        Some(msg) => format_smolstr!("{method} {path}: {base}: {msg}"),
        None => format_smolstr!("{method} {path}: {base}"),
    }
}

fn map_http_error(
    status: StatusCode,
    is_order_book: bool,
    method: &Method,
    path: &str,
    body: &[u8],
) -> MarketError {
    let detail = extract_error_detail(body);
    let detail_ref = detail.as_deref();
    match map_http_status(status, is_order_book) {
        MarketError::Protocol { reason } => MarketError::Protocol {
            reason: enrich_reason(method, path, reason.as_str(), detail_ref),
        },
        MarketError::InvalidRequest { reason } => MarketError::InvalidRequest {
            reason: enrich_reason(method, path, reason.as_str(), detail_ref),
        },
        MarketError::Network { reason, retryable } => MarketError::Network {
            reason: enrich_reason(method, path, reason.as_str(), detail_ref),
            retryable,
        },
        other => other,
    }
}

pub(crate) async fn get_bytes(
    ctx: &VenueContext,
    url: Url,
    is_order_book: bool,
) -> Result<Bytes, MarketError> {
    let path = SmolStr::new(url.path());
    let request = HttpRequest::get(POLYMARKET_ROUTE_KEY, url, polymarket_http_profile());
    let cancel = ctx.transport.lifecycle().token();
    let response = ctx
        .transport
        .http()
        .send(request, &cancel)
        .await
        .map_err(|err| map_transport_error_for(err, &Method::GET, path.as_str()))?;
    let status = response.status;
    if !status.is_success() {
        if matches!(
            status,
            StatusCode::TOO_MANY_REQUESTS
                | StatusCode::REQUEST_TIMEOUT
                | StatusCode::GATEWAY_TIMEOUT
        ) || (status == StatusCode::NOT_FOUND && is_order_book)
        {
            return Err(map_http_status(status, is_order_book));
        }
        let err_body = response
            .read_bytes_limited(MAX_ERROR_BODY_BYTES, &cancel)
            .await
            .unwrap_or_default();
        return Err(map_http_error(
            status,
            is_order_book,
            &Method::GET,
            path.as_str(),
            &err_body,
        ));
    }
    response
        .read_bytes_limited(MAX_POLYMARKET_BODY_BYTES, &cancel)
        .await
        .map_err(|err| map_transport_error_for(err, &Method::GET, path.as_str()))
}

pub(crate) async fn get_json<T: DeserializeOwned>(
    ctx: &VenueContext,
    url: Url,
    is_order_book: bool,
) -> Result<T, MarketError> {
    let path = SmolStr::new(url.path());
    let body = get_bytes(ctx, url, is_order_book).await?;
    serde_json::from_slice(&body)
        .map_err(|err| decode_json_error(format_smolstr!("GET {path}").as_str(), err))
}

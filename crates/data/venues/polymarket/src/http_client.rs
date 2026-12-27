use std::fmt;

use bytes::Bytes;
use data_core::{
    decimal::{Decimal, parse_decimal},
    time::UnixMillis,
};
use http::{HeaderMap, HeaderValue, Method, StatusCode, header::CONTENT_TYPE};
use market_model::error::MarketError;
use market_runtime::adapter::VenueContext;
use serde::{
    Deserialize, Deserializer, Serialize,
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
const MAX_POLYMARKET_BODY_BYTES: usize = 8 * 1024 * 1024;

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

pub fn parse_iso_timestamp(raw: &str) -> Option<UnixMillis> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let ts = trimmed
        .parse::<jiff::Timestamp>()
        .or_else(|_| format_smolstr!("{trimmed}T00:00:00Z").parse::<jiff::Timestamp>())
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

pub fn map_transport_error(err: TransportError) -> MarketError {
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

pub fn map_http_status(status: StatusCode, is_order_book: bool) -> MarketError {
    match status {
        StatusCode::TOO_MANY_REQUESTS => MarketError::RateLimited,
        StatusCode::NOT_FOUND if is_order_book => MarketError::NoOrderBook,
        StatusCode::NOT_FOUND => MarketError::InvalidRequest {
            reason: SmolStr::new_static("polymarket resource not found"),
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

pub(crate) async fn get_bytes(
    ctx: &VenueContext,
    url: Url,
    is_order_book: bool,
) -> Result<Bytes, MarketError> {
    let request = HttpRequest::get(POLYMARKET_ROUTE_KEY, url, HttpProfile::api());
    execute_json_bytes(ctx, request, is_order_book).await
}

pub(crate) async fn get_json<T: DeserializeOwned>(
    ctx: &VenueContext,
    url: Url,
    is_order_book: bool,
) -> Result<T, MarketError> {
    let body = get_bytes(ctx, url, is_order_book).await?;
    serde_json::from_slice(&body).map_err(|err| MarketError::Protocol {
        reason: SmolStr::new(err.to_string()),
    })
}

pub(crate) async fn post_bytes<Req: Serialize>(
    ctx: &VenueContext,
    url: Url,
    payload: &Req,
) -> Result<Bytes, MarketError> {
    let mut headers = HeaderMap::with_capacity(1);
    headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    let body = Bytes::from(
        serde_json::to_vec(payload).expect("polymarket json request serialization is infallible"),
    );
    let request = HttpRequest {
        route_key: POLYMARKET_ROUTE_KEY,
        method: Method::POST,
        url,
        profile: HttpProfile::api(),
        headers,
        body: Some(body),
    };
    execute_json_bytes(ctx, request, false).await
}

async fn execute_json_bytes(
    ctx: &VenueContext,
    request: HttpRequest,
    is_order_book: bool,
) -> Result<Bytes, MarketError> {
    let cancel = ctx.transport.lifecycle().token();
    let response = ctx
        .transport
        .http()
        .send(request, &cancel)
        .await
        .map_err(map_transport_error)?;
    if !response.status.is_success() {
        return Err(map_http_status(response.status, is_order_book));
    }
    response
        .read_bytes_limited(MAX_POLYMARKET_BODY_BYTES, &cancel)
        .await
        .map_err(map_transport_error)
}

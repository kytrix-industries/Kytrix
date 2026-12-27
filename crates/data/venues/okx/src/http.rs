use std::sync::atomic::{AtomicU64, Ordering};

use bytes::Bytes;
use data_core::time::{UnixMillis, ymd_to_epoch_days};
use http::{HeaderMap, StatusCode, header};
use market_model::error::MarketError;
use market_runtime::adapter::VenueContext;
use serde::{Deserialize, de::DeserializeSeed};
use smol_str::{SmolStr, format_smolstr};
use tokio_util::sync::CancellationToken;
use transport::{
    error::TransportError,
    http::{HttpProfile, HttpRequest},
};
use url::Url;

use crate::{
    dto::{OkxEnvelopeSeed, OkxErrorEnvelope, OkxSinglePassResult},
    endpoints::OKX_ROUTE_KEY,
};

const STANDARD_MAX_BODY_BYTES: usize = 8 * 1024 * 1024;
const CATALOG_MAX_BODY_BYTES: usize = 30 * 1024 * 1024;

#[derive(Default)]
pub struct OkxRateLimits {
    retry_after_until_ms: AtomicU64,
}

impl OkxRateLimits {
    pub fn check(&self, now_ms: u64) -> Result<(), MarketError> {
        let until = self.retry_after_until_ms.load(Ordering::Acquire);
        if until > now_ms {
            return Err(MarketError::RateLimited);
        }
        Ok(())
    }

    pub fn record_retry_after(&self, headers: &HeaderMap, now_ms: u64) {
        if let Some(wait_ms) = parse_retry_after_ms(headers, now_ms)
            && wait_ms > 0
        {
            let until = now_ms.saturating_add(wait_ms);
            self.retry_after_until_ms.fetch_max(until, Ordering::AcqRel);
        }
    }

    pub fn clear(&self) {
        self.retry_after_until_ms.store(0, Ordering::Release);
    }
}

pub(crate) fn standard_http_profile() -> HttpProfile {
    let mut profile = HttpProfile::api();
    profile.max_body_bytes = STANDARD_MAX_BODY_BYTES;
    profile
}

pub(crate) fn catalog_http_profile() -> HttpProfile {
    let mut profile = HttpProfile::api();
    profile.max_body_bytes = CATALOG_MAX_BODY_BYTES;
    profile
}

fn parse_retry_after_ms(headers: &HeaderMap, now_ms: u64) -> Option<u64> {
    let raw = headers.get(header::RETRY_AFTER)?.to_str().ok()?.trim();
    if raw.is_empty() {
        return None;
    }
    if let Ok(secs) = raw.parse::<u64>() {
        return Some(secs.saturating_mul(1_000));
    }
    let target = parse_http_date_millis(raw)?;
    Some(target.saturating_sub(now_ms))
}

pub(crate) fn parse_http_date_millis(raw: &str) -> Option<u64> {
    let mut parts = raw.split_ascii_whitespace();
    let _dow = parts.next()?;
    let day = parse_2_digits(parts.next()?)?;
    let month = match parts.next()? {
        "Jan" => 1u8,
        "Feb" => 2,
        "Mar" => 3,
        "Apr" => 4,
        "May" => 5,
        "Jun" => 6,
        "Jul" => 7,
        "Aug" => 8,
        "Sep" => 9,
        "Oct" => 10,
        "Nov" => 11,
        "Dec" => 12,
        _ => return None,
    };
    let year = parse_4_digits(parts.next()?)?;
    let time = parts.next()?;
    let tz = parts.next()?;
    if tz != "GMT" || parts.next().is_some() {
        return None;
    }
    let mut tparts = time.split(':');
    let hour = parse_2_digits(tparts.next()?)?;
    let min = parse_2_digits(tparts.next()?)?;
    let sec = parse_2_digits(tparts.next()?)?;
    if tparts.next().is_some() || hour > 23 || min > 59 || sec > 60 {
        return None;
    }
    let days = ymd_to_epoch_days(year as i32, month, day)?;
    let secs = days
        .checked_mul(86_400)?
        .checked_add(i64::from(hour) * 3_600 + i64::from(min) * 60 + i64::from(sec))?;
    u64::try_from(secs.checked_mul(1_000)?).ok()
}

fn parse_2_digits(raw: &str) -> Option<u8> {
    let b = raw.as_bytes();
    if b.len() != 2 || !b[0].is_ascii_digit() || !b[1].is_ascii_digit() {
        return None;
    }
    Some((b[0] - b'0') * 10 + (b[1] - b'0'))
}

fn parse_4_digits(raw: &str) -> Option<u32> {
    let b = raw.as_bytes();
    if b.len() != 4 || !b.iter().all(u8::is_ascii_digit) {
        return None;
    }
    Some(
        u32::from(b[0] - b'0') * 1_000
            + u32::from(b[1] - b'0') * 100
            + u32::from(b[2] - b'0') * 10
            + u32::from(b[3] - b'0'),
    )
}

pub(crate) async fn get_okx_data<T>(
    ctx: &VenueContext,
    url: Url,
    cancel: &CancellationToken,
    rate_limits: &OkxRateLimits,
) -> Result<Vec<T>, MarketError>
where
    for<'de> T: Deserialize<'de>,
{
    let body =
        fetch_okx_body_with_profile(ctx, url, standard_http_profile(), cancel, rate_limits).await?;
    decode_okx_response(&body)
}

pub(crate) async fn fetch_okx_body_with_profile(
    ctx: &VenueContext,
    url: Url,
    profile: HttpProfile,
    cancel: &CancellationToken,
    rate_limits: &OkxRateLimits,
) -> Result<Bytes, MarketError> {
    let now_ms = UnixMillis::now().as_i64() as u64;
    rate_limits.check(now_ms)?;
    let request = HttpRequest::get(OKX_ROUTE_KEY, url, profile);
    let response = ctx
        .transport
        .http()
        .send(request, cancel)
        .await
        .map_err(map_transport_error)?;
    let status = response.status;
    if status == StatusCode::TOO_MANY_REQUESTS {
        rate_limits.record_retry_after(response.headers(), UnixMillis::now().as_i64() as u64);
        return Err(MarketError::RateLimited);
    }
    let body = response
        .read_bytes_limited(profile.max_body_bytes, cancel)
        .await
        .map_err(map_transport_error)?;
    if !status.is_success() {
        return Err(map_okx_non_success(status, &body));
    }
    Ok(body)
}

pub(crate) fn map_okx_non_success(status: StatusCode, body: &[u8]) -> MarketError {
    if status == StatusCode::TOO_MANY_REQUESTS {
        return MarketError::RateLimited;
    }
    if let Ok(err_env) = serde_json::from_slice::<OkxErrorEnvelope<'_>>(body)
        && err_env.code != "0"
    {
        return map_okx_code(&err_env.code, &err_env.msg);
    }
    let reason = format_smolstr!("okx http status {}", status.as_u16());
    if status.is_server_error() {
        MarketError::Network {
            reason,
            retryable: true,
        }
    } else {
        MarketError::Protocol { reason }
    }
}

pub fn validate_okx_http(status: StatusCode, body: &[u8]) -> Result<(), MarketError> {
    if status == StatusCode::TOO_MANY_REQUESTS {
        return Err(MarketError::RateLimited);
    }
    if !status.is_success() {
        return Err(map_okx_non_success(status, body));
    }
    let Ok(header) = serde_json::from_slice::<OkxErrorEnvelope<'_>>(body) else {
        return Err(MarketError::Protocol {
            reason: SmolStr::new_static("malformed okx json response"),
        });
    };
    if header.code != "0" {
        return Err(map_okx_code(&header.code, &header.msg));
    }
    Ok(())
}

pub fn decode_okx_response<'a, T: Deserialize<'a>>(body: &'a [u8]) -> Result<Vec<T>, MarketError> {
    let mut de = serde_json::Deserializer::from_slice(body);
    match OkxEnvelopeSeed::<T>(std::marker::PhantomData).deserialize(&mut de) {
        Ok(OkxSinglePassResult::Ok(items)) => {
            if de.end().is_err() {
                return Err(MarketError::Protocol {
                    reason: SmolStr::new_static("malformed okx json response"),
                });
            }
            Ok(items)
        }
        Ok(OkxSinglePassResult::ApiError { code, msg }) => Err(map_okx_code(&code, &msg)),
        Ok(OkxSinglePassResult::MalformedEnvelope) => Err(MarketError::Protocol {
            reason: SmolStr::new_static("malformed okx json response"),
        }),
        Ok(OkxSinglePassResult::MalformedData) => Err(MarketError::Protocol {
            reason: SmolStr::new_static("malformed okx json data"),
        }),
        Err(_) => Err(MarketError::Protocol {
            reason: SmolStr::new_static("malformed okx json data"),
        }),
    }
}

pub fn map_okx_code(code: &str, msg: &str) -> MarketError {
    match code {
        "50011" | "50040" => MarketError::RateLimited,
        "50001" | "50004" | "50005" | "50013" | "50026" => MarketError::Network {
            reason: format_okx_error(code, msg),
            retryable: true,
        },
        "51000" | "51001" | "51002" | "51003" | "51004" | "51005" | "51006" | "51007" | "51008"
        | "51009" => MarketError::InvalidRequest {
            reason: format_okx_error(code, msg),
        },
        _ => MarketError::Protocol {
            reason: format_okx_error(code, msg),
        },
    }
}

fn format_okx_error(code: &str, msg: &str) -> SmolStr {
    let trimmed = msg.trim();
    if trimmed.is_empty() {
        format_smolstr!("okx error {code}")
    } else {
        format_smolstr!("okx error {code}: {trimmed}")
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

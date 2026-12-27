use hmac::{Hmac, KeyInit, Mac};
use http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode};
use market_model::{error::MarketError, venue::VenueId};
use market_runtime::adapter::VenueContext;
use serde::Deserialize;
use sha1::{Digest, Sha1};
use sha2::Sha256;
use smol_str::{SmolStr, format_smolstr};
use tokio_util::sync::CancellationToken;
use transport::http::{HttpProfile, HttpRequest};
use zeroize::Zeroizing;

use crate::{
    credentials::LongbridgeCredentials,
    endpoints::{LongbridgeEndpoints, longbridge_route_key, map_transport_error},
};

const HEADER_AUTHORIZATION: HeaderName = HeaderName::from_static("authorization");
const HEADER_API_KEY: HeaderName = HeaderName::from_static("x-api-key");
const HEADER_TIMESTAMP: HeaderName = HeaderName::from_static("x-timestamp");
const HEADER_API_SIGNATURE: HeaderName = HeaderName::from_static("x-api-signature");
const SIGNED_HEADERS: &str = "authorization;x-api-key;x-timestamp";
const SIG_HEADER_PREFIX: &[u8] =
    b"HMAC-SHA256 SignedHeaders=authorization;x-api-key;x-timestamp, Signature=";
const SOCKET_TOKEN_MAX_BODY_BYTES: usize = 1024 * 1024;

pub struct SocketToken {
    pub otp: Zeroizing<String>,
    pub limit: u32,
    pub online: u32,
}

#[derive(Deserialize)]
struct SocketTokenEnvelope {
    code: i64,
    #[serde(default)]
    message: Option<SmolStr>,
    #[serde(default)]
    data: Option<SocketTokenData>,
}

#[derive(Deserialize)]
struct SocketTokenData {
    otp: String,
    limit: u32,
    online: u32,
}

fn format_i64_ascii(value: i64, buf: &mut [u8; 24]) -> &str {
    let negative = value < 0;
    let mut mag = value.unsigned_abs();
    let mut idx = buf.len();
    loop {
        idx -= 1;
        buf[idx] = b'0' + (mag % 10) as u8;
        mag /= 10;
        if mag == 0 {
            break;
        }
    }
    if negative {
        idx -= 1;
        buf[idx] = b'-';
    }
    std::str::from_utf8(&buf[idx..]).expect("ascii timestamp")
}

pub fn sign_request(
    method: &Method,
    path: &str,
    query: &str,
    body: &[u8],
    creds: &LongbridgeCredentials,
    timestamp_secs: i64,
) -> Result<HeaderMap, MarketError> {
    let mut ts_buf = [0u8; 24];
    let ts_str = format_i64_ascii(timestamp_secs, &mut ts_buf);

    let mut body_hash_hex = [0u8; 40];
    let body_hash_slice: &[u8] = if body.is_empty() {
        &[]
    } else {
        const_hex::encode_to_slice(Sha1::digest(body), &mut body_hash_hex)
            .expect("sha1 hex fits 40 bytes");
        &body_hash_hex
    };

    let mut canonical_hasher = Sha1::new();
    canonical_hasher.update(method.as_str().as_bytes());
    canonical_hasher.update(b"|");
    canonical_hasher.update(path.as_bytes());
    canonical_hasher.update(b"|");
    canonical_hasher.update(query.as_bytes());
    canonical_hasher.update(b"|authorization:");
    canonical_hasher.update(creds.access_token.as_bytes());
    canonical_hasher.update(b"\nx-api-key:");
    canonical_hasher.update(creds.app_key.as_bytes());
    canonical_hasher.update(b"\nx-timestamp:");
    canonical_hasher.update(ts_str.as_bytes());
    canonical_hasher.update(b"\n|");
    canonical_hasher.update(SIGNED_HEADERS.as_bytes());
    canonical_hasher.update(b"|");
    canonical_hasher.update(body_hash_slice);

    let mut canonical_sha1_hex = Zeroizing::new([0u8; 40]);
    const_hex::encode_to_slice(canonical_hasher.finalize(), &mut *canonical_sha1_hex)
        .expect("sha1 hex fits 40 bytes");

    let mut mac = Hmac::<Sha256>::new_from_slice(creds.app_secret.as_bytes())
        .expect("hmac-sha256 accepts any key size");
    mac.update(b"HMAC-SHA256|");
    mac.update(canonical_sha1_hex.as_slice());

    let mut sig_hex = Zeroizing::new([0u8; 64]);
    const_hex::encode_to_slice(mac.finalize().into_bytes(), &mut *sig_hex)
        .expect("sha256 hex fits 64 bytes");

    let mut sig_header_buf = Zeroizing::new([0u8; SIG_HEADER_PREFIX.len() + 64]);
    sig_header_buf[..SIG_HEADER_PREFIX.len()].copy_from_slice(SIG_HEADER_PREFIX);
    sig_header_buf[SIG_HEADER_PREFIX.len()..].copy_from_slice(sig_hex.as_slice());

    let mut auth_value = HeaderValue::from_str(creds.access_token.as_str())
        .map_err(|_| MarketError::CredentialsRequired(VenueId::Longbridge))?;
    auth_value.set_sensitive(true);
    let mut key_value = HeaderValue::from_str(creds.app_key.as_str())
        .map_err(|_| MarketError::CredentialsRequired(VenueId::Longbridge))?;
    key_value.set_sensitive(true);
    let mut sig_value =
        HeaderValue::from_bytes(sig_header_buf.as_slice()).expect("signature is ascii");
    sig_value.set_sensitive(true);

    let mut headers = creds.base_headers();
    headers.insert(HEADER_AUTHORIZATION, auth_value);
    headers.insert(HEADER_API_KEY, key_value);
    headers.insert(
        HEADER_TIMESTAMP,
        HeaderValue::from_str(ts_str).expect("timestamp is ascii"),
    );
    headers.insert(HEADER_API_SIGNATURE, sig_value);
    Ok(headers)
}

pub(crate) async fn fetch_socket_token(
    ctx: &VenueContext,
    endpoints: &LongbridgeEndpoints,
    creds: &LongbridgeCredentials,
    cancel: &CancellationToken,
) -> Result<SocketToken, MarketError> {
    let url = endpoints.socket_token_url()?;
    let now_secs = jiff::Timestamp::now().as_second();
    let headers = sign_request(
        &Method::GET,
        url.path(),
        url.query().unwrap_or(""),
        &[],
        creds,
        now_secs,
    )?;

    let response = ctx
        .transport
        .http()
        .send(
            HttpRequest {
                route_key: longbridge_route_key(),
                method: Method::GET,
                url,
                profile: HttpProfile::api(),
                headers,
                body: None,
            },
            cancel,
        )
        .await
        .map_err(map_transport_error)?;

    if response.status == StatusCode::UNAUTHORIZED || response.status == StatusCode::FORBIDDEN {
        return Err(MarketError::CredentialsRequired(VenueId::Longbridge));
    }
    if response.status == StatusCode::TOO_MANY_REQUESTS {
        return Err(MarketError::RateLimited);
    }
    if !response.status.is_success() {
        return Err(MarketError::Network {
            reason: format_smolstr!("socket token http {}", response.status.as_u16()),
            retryable: response.status.is_server_error(),
        });
    }

    let raw = response
        .read_bytes_limited(SOCKET_TOKEN_MAX_BODY_BYTES, cancel)
        .await
        .map_err(map_transport_error)?;
    let raw_buf = Zeroizing::new(Vec::from(raw));

    let envelope: SocketTokenEnvelope =
        serde_json::from_slice(&raw_buf).map_err(|_| MarketError::Protocol {
            reason: SmolStr::new_static("invalid socket token json"),
        })?;
    drop(raw_buf);

    if envelope.code != 0 {
        let reason = match envelope.message {
            Some(msg) if !msg.trim().is_empty() => msg,
            _ => format_smolstr!("socket token code {}", envelope.code),
        };
        return Err(MarketError::Protocol { reason });
    }

    let data = envelope.data.ok_or(MarketError::Protocol {
        reason: SmolStr::new_static("socket token missing data"),
    })?;
    let otp = Zeroizing::new(data.otp);
    if otp.is_empty() {
        return Err(MarketError::Protocol {
            reason: SmolStr::new_static("socket token empty otp"),
        });
    }
    if data.online >= data.limit {
        return Err(MarketError::Protocol {
            reason: SmolStr::new_static("longbridge quote connection limit reached"),
        });
    }

    Ok(SocketToken {
        otp,
        limit: data.limit,
        online: data.online,
    })
}

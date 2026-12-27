use std::sync::Arc;

use aws_lc_rs::{rand::SystemRandom, rsa::KeyPair, signature::RSA_PSS_SHA256};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use config::secret::{SecretKey, SecretStore};
use http::{HeaderMap, HeaderName, HeaderValue};
use market_model::{error::MarketError, venue::VenueId};
use smol_str::SmolStr;
use thiserror::Error;
use zeroize::Zeroizing;

pub const KALSHI_SECRET_VENUE: &str = "kalshi";
pub const SLOT_API_KEY_ID: &str = "api_key_id";
pub const SLOT_RSA_PRIVATE_KEY: &str = "rsa_private_key";

const PKCS1_BEGIN: &str = "-----BEGIN RSA PRIVATE KEY-----";
const PKCS1_END: &str = "-----END RSA PRIVATE KEY-----";
const PKCS8_BEGIN: &str = "-----BEGIN PRIVATE KEY-----";
const PKCS8_END: &str = "-----END PRIVATE KEY-----";

const HEADER_ACCESS_KEY: HeaderName = HeaderName::from_static("kalshi-access-key");
const HEADER_ACCESS_TIMESTAMP: HeaderName = HeaderName::from_static("kalshi-access-timestamp");
const HEADER_ACCESS_SIGNATURE: HeaderName = HeaderName::from_static("kalshi-access-signature");

const STACK_METHOD_CAP: usize = 16;
const STACK_MSG_CAP: usize = 256;
const STACK_SIG_CAP: usize = 512;
const STACK_B64_CAP: usize = 704;

pub fn api_key_id_secret_key() -> SecretKey {
    SecretKey::VenueCredential {
        venue: SmolStr::new_static(KALSHI_SECRET_VENUE),
        slot: SmolStr::new_static(SLOT_API_KEY_ID),
    }
}

pub fn rsa_private_key_secret_key() -> SecretKey {
    SecretKey::VenueCredential {
        venue: SmolStr::new_static(KALSHI_SECRET_VENUE),
        slot: SmolStr::new_static(SLOT_RSA_PRIVATE_KEY),
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Error)]
pub enum KalshiCredentialError {
    #[error("kalshi api key id is empty")]
    EmptyKeyId,
    #[error("kalshi api key id contains invalid header characters")]
    InvalidKeyId,
    #[error("kalshi rsa private key is empty")]
    EmptyPrivateKey,
    #[error("invalid rsa private key pem")]
    InvalidPem,
    #[error("invalid base64 encoding in rsa private key")]
    InvalidBase64,
    #[error("invalid rsa private key material")]
    InvalidRsaKey,
    #[error("failed to sign kalshi request")]
    SigningFailed,
}

#[derive(Clone, Copy)]
enum PemKind {
    Pkcs1,
    Pkcs8,
}

impl PemKind {
    const fn begin_marker(self) -> &'static str {
        match self {
            Self::Pkcs1 => PKCS1_BEGIN,
            Self::Pkcs8 => PKCS8_BEGIN,
        }
    }

    const fn end_marker(self) -> &'static str {
        match self {
            Self::Pkcs1 => PKCS1_END,
            Self::Pkcs8 => PKCS8_END,
        }
    }
}

fn unescape_pem_into_zeroizing(raw: &str) -> Zeroizing<String> {
    let stripped = raw.strip_prefix('\u{FEFF}').unwrap_or(raw);
    let mut out = Zeroizing::new(String::with_capacity(stripped.len()));
    let bytes = stripped.as_bytes();
    let mut idx = 0;
    while idx < bytes.len() {
        if bytes[idx] == b'\\' && idx + 1 < bytes.len() {
            let next = bytes[idx + 1];
            if next == b'r'
                && idx + 3 < bytes.len()
                && bytes[idx + 2] == b'\\'
                && bytes[idx + 3] == b'n'
            {
                out.push('\n');
                idx += 4;
                continue;
            }
            if next == b'n' || next == b'r' {
                out.push('\n');
                idx += 2;
                continue;
            }
        }
        let ch = stripped[idx..]
            .chars()
            .next()
            .expect("valid utf-8 boundary");
        out.push(ch);
        idx += ch.len_utf8();
    }
    out
}

fn strip_pem_noise(raw: &str) -> Zeroizing<String> {
    let mut cleaned = Zeroizing::new(String::with_capacity(raw.len()));
    for ch in raw.chars() {
        if !ch.is_ascii_whitespace() {
            cleaned.push(ch);
        }
    }
    cleaned
}

fn format_pem(kind: PemKind, der: &[u8]) -> Zeroizing<String> {
    let b64 = Zeroizing::new(STANDARD.encode(der));
    let mut out = Zeroizing::new(String::with_capacity(
        kind.begin_marker().len() + kind.end_marker().len() + b64.len() + b64.len() / 64 + 8,
    ));
    out.push_str(kind.begin_marker());
    out.push('\n');
    for chunk in b64.as_bytes().chunks(64) {
        let line = std::str::from_utf8(chunk).expect("base64 output is valid utf-8");
        out.push_str(line);
        out.push('\n');
    }
    out.push_str(kind.end_marker());
    out
}

fn extract_marked_pem(
    trimmed: &str,
    kind: PemKind,
) -> Result<Option<Zeroizing<String>>, KalshiCredentialError> {
    let begin = kind.begin_marker();
    let end = kind.end_marker();
    let Some(start_idx) = trimmed.find(begin) else {
        return Ok(None);
    };
    let after_begin = &trimmed[start_idx + begin.len()..];
    let Some(end_idx) = after_begin.find(end) else {
        return Err(KalshiCredentialError::InvalidPem);
    };
    let trailing = after_begin[end_idx + end.len()..].trim();
    if !trimmed[..start_idx].trim().is_empty() || !trailing.is_empty() {
        return Err(KalshiCredentialError::InvalidPem);
    }
    let body = strip_pem_noise(&after_begin[..end_idx]);
    if body.is_empty() {
        return Err(KalshiCredentialError::InvalidPem);
    }
    Ok(Some(body))
}

fn parse_rsa_key_der(
    raw: &str,
) -> Result<(PemKind, Zeroizing<Vec<u8>>, Arc<KeyPair>), KalshiCredentialError> {
    let unescaped = unescape_pem_into_zeroizing(raw);
    let trimmed = unescaped.trim().trim_start_matches('\u{FEFF}').trim();
    if trimmed.is_empty() {
        return Err(KalshiCredentialError::EmptyPrivateKey);
    }

    if let Some(body) = extract_marked_pem(trimmed, PemKind::Pkcs1)? {
        let der = Zeroizing::new(
            STANDARD
                .decode(body.as_bytes())
                .map_err(|_| KalshiCredentialError::InvalidBase64)?,
        );
        let pair = KeyPair::from_der(&der).map_err(|_| KalshiCredentialError::InvalidRsaKey)?;
        return Ok((PemKind::Pkcs1, der, Arc::new(pair)));
    }

    if let Some(body) = extract_marked_pem(trimmed, PemKind::Pkcs8)? {
        let der = Zeroizing::new(
            STANDARD
                .decode(body.as_bytes())
                .map_err(|_| KalshiCredentialError::InvalidBase64)?,
        );
        let pair = KeyPair::from_pkcs8(&der).map_err(|_| KalshiCredentialError::InvalidRsaKey)?;
        return Ok((PemKind::Pkcs8, der, Arc::new(pair)));
    }

    if trimmed.contains("-----BEGIN") || trimmed.contains("-----END") {
        return Err(KalshiCredentialError::InvalidPem);
    }

    let body = strip_pem_noise(trimmed);
    if body.is_empty() {
        return Err(KalshiCredentialError::EmptyPrivateKey);
    }
    let der = Zeroizing::new(
        STANDARD
            .decode(body.as_bytes())
            .map_err(|_| KalshiCredentialError::InvalidBase64)?,
    );
    if let Ok(pair) = KeyPair::from_pkcs8(&der) {
        return Ok((PemKind::Pkcs8, der, Arc::new(pair)));
    }
    if let Ok(pair) = KeyPair::from_der(&der) {
        return Ok((PemKind::Pkcs1, der, Arc::new(pair)));
    }
    Err(KalshiCredentialError::InvalidRsaKey)
}

pub fn parse_and_normalize_rsa_key(
    raw: &str,
) -> Result<(Zeroizing<String>, Arc<KeyPair>), KalshiCredentialError> {
    let (kind, der, pair) = parse_rsa_key_der(raw)?;
    Ok((format_pem(kind, &der), pair))
}

pub fn normalize_and_parse_rsa_key(raw: &str) -> Result<Arc<KeyPair>, KalshiCredentialError> {
    parse_rsa_key_der(raw).map(|(_, _, pair)| pair)
}

pub fn normalize_rsa_pem(raw: &str) -> Result<Zeroizing<String>, KalshiCredentialError> {
    parse_and_normalize_rsa_key(raw).map(|(pem, _)| pem)
}

fn format_i64_ascii(value: i64, buf: &mut [u8; 20]) -> &[u8] {
    let negative = value < 0;
    let mut mag = value.unsigned_abs();
    let mut pos = buf.len();
    loop {
        pos -= 1;
        buf[pos] = b'0' + (mag % 10) as u8;
        mag /= 10;
        if mag == 0 {
            break;
        }
    }
    if negative {
        pos -= 1;
        buf[pos] = b'-';
    }
    &buf[pos..]
}

fn write_method_upper<'a>(
    method: &str,
    stack: &'a mut [u8; STACK_METHOD_CAP],
    heap: &'a mut Vec<u8>,
) -> &'a [u8] {
    let trimmed = method.trim().as_bytes();
    if trimmed.len() <= STACK_METHOD_CAP {
        for (dst, &src) in stack[..trimmed.len()].iter_mut().zip(trimmed.iter()) {
            *dst = src.to_ascii_uppercase();
        }
        &stack[..trimmed.len()]
    } else {
        heap.clear();
        heap.reserve(trimmed.len());
        for &b in trimmed {
            heap.push(b.to_ascii_uppercase());
        }
        heap.as_slice()
    }
}

pub struct KalshiSigner {
    api_key_id: Zeroizing<String>,
    key_pair: Arc<KeyPair>,
    rng: SystemRandom,
}

impl KalshiSigner {
    pub fn new(
        api_key_id: Zeroizing<String>,
        key_pair: Arc<KeyPair>,
    ) -> Result<Self, KalshiCredentialError> {
        let trimmed = api_key_id.trim();
        if trimmed.is_empty() {
            return Err(KalshiCredentialError::EmptyKeyId);
        }
        HeaderValue::from_str(trimmed).map_err(|_| KalshiCredentialError::InvalidKeyId)?;
        let cleaned = Zeroizing::new(trimmed.to_owned());
        Ok(Self {
            api_key_id: cleaned,
            key_pair,
            rng: SystemRandom::new(),
        })
    }

    pub fn from_raw(api_key_id: &str, raw_rsa_key: &str) -> Result<Self, KalshiCredentialError> {
        let key_pair = normalize_and_parse_rsa_key(raw_rsa_key)?;
        Self::new(Zeroizing::new(api_key_id.to_owned()), key_pair)
    }

    pub fn api_key_id(&self) -> &str {
        self.api_key_id.as_str()
    }

    pub fn key_pair(&self) -> &Arc<KeyPair> {
        &self.key_pair
    }

    pub fn sign_headers(
        &self,
        method: &str,
        path_with_optional_query: &str,
        timestamp_ms: i64,
    ) -> Result<HeaderMap, KalshiCredentialError> {
        let clean_path = path_with_optional_query
            .split(['?', '#'])
            .next()
            .unwrap_or("")
            .as_bytes();
        let mut ts_buf = [0u8; 20];
        let ts_bytes = format_i64_ascii(timestamp_ms, &mut ts_buf);

        let mut method_stack = [0u8; STACK_METHOD_CAP];
        let mut method_heap = Vec::new();
        let method_bytes = write_method_upper(method, &mut method_stack, &mut method_heap);

        let total_len = ts_bytes.len() + method_bytes.len() + clean_path.len();
        let mut msg_stack = [0u8; STACK_MSG_CAP];
        let mut msg_heap = Vec::new();
        let msg_slice: &[u8] = if total_len <= STACK_MSG_CAP {
            let mut off = 0;
            msg_stack[off..off + ts_bytes.len()].copy_from_slice(ts_bytes);
            off += ts_bytes.len();
            msg_stack[off..off + method_bytes.len()].copy_from_slice(method_bytes);
            off += method_bytes.len();
            msg_stack[off..off + clean_path.len()].copy_from_slice(clean_path);
            &msg_stack[..total_len]
        } else {
            msg_heap.reserve(total_len);
            msg_heap.extend_from_slice(ts_bytes);
            msg_heap.extend_from_slice(method_bytes);
            msg_heap.extend_from_slice(clean_path);
            msg_heap.as_slice()
        };

        let mod_len = self.key_pair.public_modulus_len();
        let mut sig_stack = [0u8; STACK_SIG_CAP];
        let mut sig_heap = Vec::new();
        let sig_slice: &mut [u8] = if mod_len <= STACK_SIG_CAP {
            &mut sig_stack[..mod_len]
        } else {
            sig_heap.resize(mod_len, 0u8);
            sig_heap.as_mut_slice()
        };

        self.key_pair
            .sign(&RSA_PSS_SHA256, &self.rng, msg_slice, sig_slice)
            .map_err(|_| KalshiCredentialError::SigningFailed)?;

        let mut sig_hdr = if mod_len <= STACK_SIG_CAP {
            let mut b64_stack = [0u8; STACK_B64_CAP];
            let encoded_len = STANDARD
                .encode_slice(&*sig_slice, &mut b64_stack)
                .map_err(|_| KalshiCredentialError::SigningFailed)?;
            HeaderValue::from_bytes(&b64_stack[..encoded_len])
                .map_err(|_| KalshiCredentialError::SigningFailed)?
        } else {
            let sig_b64 = STANDARD.encode(&*sig_slice);
            HeaderValue::from_str(&sig_b64).map_err(|_| KalshiCredentialError::SigningFailed)?
        };
        sig_hdr.set_sensitive(true);

        let mut key_hdr = HeaderValue::from_str(self.api_key_id.as_str())
            .map_err(|_| KalshiCredentialError::InvalidKeyId)?;
        key_hdr.set_sensitive(true);
        let ts_hdr =
            HeaderValue::from_bytes(ts_bytes).map_err(|_| KalshiCredentialError::SigningFailed)?;

        let mut headers = HeaderMap::with_capacity(3);
        headers.insert(HEADER_ACCESS_KEY, key_hdr);
        headers.insert(HEADER_ACCESS_TIMESTAMP, ts_hdr);
        headers.insert(HEADER_ACCESS_SIGNATURE, sig_hdr);
        Ok(headers)
    }
}

pub async fn load_credentials(secrets: &dyn SecretStore) -> Result<KalshiSigner, MarketError> {
    let api_key_id = read_required_secret(secrets, &api_key_id_secret_key()).await?;
    let rsa_pem = read_required_secret(secrets, &rsa_private_key_secret_key()).await?;
    KalshiSigner::from_raw(api_key_id.as_str(), rsa_pem.as_str())
        .map_err(|_| MarketError::CredentialsRequired(VenueId::Kalshi))
}

async fn read_required_secret(
    secrets: &dyn SecretStore,
    key: &SecretKey,
) -> Result<Zeroizing<String>, MarketError> {
    let value = secrets
        .get(key)
        .await
        .map_err(|_| MarketError::CredentialsRequired(VenueId::Kalshi))?;
    match value {
        Some(secret) if !secret.trim().is_empty() => Ok(secret),
        _ => Err(MarketError::CredentialsRequired(VenueId::Kalshi)),
    }
}

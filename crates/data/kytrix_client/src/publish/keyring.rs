use kytrix_model::calendar::CalendarCompileError;
use p256::ecdsa::VerifyingKey;
use smol_str::SmolStr;
use thiserror::Error;

pub const PRODUCTION_PUBLISH_KEY_ID: &str = "kytrix-pub-2026-01";
pub const PRODUCTION_PUBLISH_PUBKEY_HEX: &str =
    "0257c9862e8b9abec92c25506dc309d185c8dd420a1b74c13928476ce85e5566bc";

#[derive(Clone, Debug)]
pub struct TrustedPublishKey {
    pub key_id: SmolStr,
    pub verifying_key: VerifyingKey,
}

#[derive(Debug, Error)]
pub enum PublishOpenError {
    #[error("signed envelope exceeds maximum size ({actual} > {max} bytes)")]
    Oversize { actual: usize, max: usize },
    #[error("invalid envelope json: {0}")]
    Json(#[from] serde_json::Error),
    #[error("unsupported envelope version {actual}")]
    UnsupportedEnvelopeVersion { actual: u32 },
    #[error("artifact mismatch: expected `{expected}`, got `{actual}`")]
    ArtifactMismatch { expected: SmolStr, actual: SmolStr },
    #[error("revision rollback: got {actual}, minimum {min}")]
    RevisionRollback { actual: u64, min: u64 },
    #[error("unknown publish key_id `{key_id}`")]
    UnknownKeyId { key_id: SmolStr },
    #[error("invalid signature encoding")]
    InvalidSignatureEncoding,
    #[error("invalid signature")]
    InvalidSignature,
    #[error("invalid public key")]
    InvalidPublicKey,
    #[error("calendar compile failed: {0}")]
    Compile(#[from] CalendarCompileError),
}

#[derive(Clone, Debug)]
pub struct PublishKeyring {
    keys: Vec<TrustedPublishKey>,
}

impl PublishKeyring {
    pub fn new(keys: Vec<TrustedPublishKey>) -> Self {
        Self { keys }
    }

    pub fn from_hex_entries(entries: &[(&str, &str)]) -> Result<Self, PublishOpenError> {
        let mut keys = Vec::with_capacity(entries.len());
        for &(key_id, hex_str) in entries {
            let trimmed_id = key_id.trim();
            if trimmed_id.is_empty() {
                return Err(PublishOpenError::InvalidPublicKey);
            }
            let bytes = const_hex::decode(hex_str.trim())
                .map_err(|_| PublishOpenError::InvalidPublicKey)?;
            if bytes.len() != 33 {
                return Err(PublishOpenError::InvalidPublicKey);
            }
            let verifying_key = VerifyingKey::from_sec1_bytes(&bytes)
                .map_err(|_| PublishOpenError::InvalidPublicKey)?;
            keys.push(TrustedPublishKey {
                key_id: SmolStr::new(trimmed_id),
                verifying_key,
            });
        }
        Ok(Self { keys })
    }

    pub fn production_default() -> Self {
        Self::from_hex_entries(&[(PRODUCTION_PUBLISH_KEY_ID, PRODUCTION_PUBLISH_PUBKEY_HEX)])
            .expect("valid embedded production publish key")
    }

    pub fn default_for_build() -> Self {
        if !cfg!(feature = "production")
            && let Ok(raw) = std::env::var("KYTRIX_PUBLISH_PUBKEY")
            && let Ok(ring) = Self::parse_pubkey_override(&raw)
        {
            return ring;
        }
        Self::production_default()
    }

    pub(crate) fn parse_pubkey_override(raw: &str) -> Result<Self, PublishOpenError> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(PublishOpenError::InvalidPublicKey);
        }
        if let Some((key_id, hex)) = trimmed.split_once(':') {
            Self::from_hex_entries(&[(key_id.trim(), hex.trim())])
        } else {
            Self::from_hex_entries(&[(PRODUCTION_PUBLISH_KEY_ID, trimmed)])
        }
    }

    pub fn lookup(&self, key_id: &str) -> Option<&VerifyingKey> {
        self.keys
            .iter()
            .find(|entry| entry.key_id == key_id)
            .map(|entry| &entry.verifying_key)
    }
}

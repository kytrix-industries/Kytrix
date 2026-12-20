use std::borrow::Cow;

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use p256::ecdsa::{Signature, signature::DigestVerifier};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::value::RawValue;
use sha2::{Digest as _, Sha256};
use smol_str::SmolStr;

use crate::publish::keyring::{PublishKeyring, PublishOpenError};

pub const MAX_PUBLISH_ENVELOPE_BYTES: usize = 128 * 1024;
pub const ENVELOPE_DOMAIN_PREFIX: &[u8] = b"kytrix-publish-envelope:v1\0";
pub const CALENDAR_ARTIFACT_PATH: &str = "calendar/v1/calendar.json";
const ENVELOPE_VERSION_V1: u32 = 1;
const SIGNATURE_RAW_LEN: usize = 64;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OpenedEnvelope<T> {
    pub key_id: SmolStr,
    pub revision: u64,
    pub payload: T,
}

#[derive(Deserialize)]
struct EnvelopeHeader<'a> {
    envelope_version: u32,
    artifact: SmolStr,
    key_id: SmolStr,
    revision: u64,
    #[serde(borrow)]
    payload: &'a RawValue,
    #[serde(borrow)]
    signature: Cow<'a, str>,
}

pub fn open_signed_envelope<T: DeserializeOwned>(
    raw: &[u8],
    expected_artifact: &str,
    min_revision: u64,
    keyring: &PublishKeyring,
) -> Result<OpenedEnvelope<T>, PublishOpenError> {
    if raw.len() > MAX_PUBLISH_ENVELOPE_BYTES {
        return Err(PublishOpenError::Oversize {
            actual: raw.len(),
            max: MAX_PUBLISH_ENVELOPE_BYTES,
        });
    }

    let header: EnvelopeHeader<'_> = serde_json::from_slice(raw)?;

    if header.envelope_version != ENVELOPE_VERSION_V1 {
        return Err(PublishOpenError::UnsupportedEnvelopeVersion {
            actual: header.envelope_version,
        });
    }

    if header.artifact != expected_artifact {
        return Err(PublishOpenError::ArtifactMismatch {
            expected: SmolStr::new(expected_artifact),
            actual: header.artifact,
        });
    }

    if header.revision < min_revision {
        return Err(PublishOpenError::RevisionRollback {
            actual: header.revision,
            min: min_revision,
        });
    }

    let Some(verifying_key) = keyring.lookup(header.key_id.as_str()) else {
        return Err(PublishOpenError::UnknownKeyId {
            key_id: header.key_id,
        });
    };

    let sig_bytes = URL_SAFE_NO_PAD
        .decode(header.signature.as_bytes())
        .map_err(|_| PublishOpenError::InvalidSignatureEncoding)?;
    if sig_bytes.len() != SIGNATURE_RAW_LEN {
        return Err(PublishOpenError::InvalidSignatureEncoding);
    }
    let signature = Signature::from_slice(&sig_bytes)
        .map_err(|_| PublishOpenError::InvalidSignatureEncoding)?;

    verifying_key
        .verify_digest(
            |hasher: &mut Sha256| {
                hasher.update(ENVELOPE_DOMAIN_PREFIX);
                hasher.update(header.artifact.as_bytes());
                hasher.update(b"\0");
                hasher.update(header.key_id.as_bytes());
                hasher.update(b"\0");
                hasher.update(header.revision.to_be_bytes());
                hasher.update(b"\0");
                hasher.update(header.payload.get().as_bytes());
                Ok(())
            },
            &signature,
        )
        .map_err(|_| PublishOpenError::InvalidSignature)?;

    let payload: T = serde_json::from_str(header.payload.get())?;

    Ok(OpenedEnvelope {
        key_id: header.key_id,
        revision: header.revision,
        payload,
    })
}

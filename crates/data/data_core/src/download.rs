use std::{collections::BTreeMap, fmt, future::Future, path::PathBuf, pin::Pin, sync::Arc};

use semver::Version;
use serde::{Deserialize, Deserializer, Serialize, Serializer, de};
use smol_str::SmolStr;
use thiserror::Error;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;
use url::Url;
use uuid::Uuid;

use crate::error::LocalizedError;

const _: () = assert!(std::mem::size_of::<DownloadId>() == 16);
const _: () = assert!(std::mem::size_of::<DownloadFailure>() <= 4);
const _: () = assert!(std::mem::size_of::<DownloadStatus>() <= 4);

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
pub struct DownloadId(Uuid);

impl DownloadId {
    pub fn new_v4() -> Self {
        Self(Uuid::new_v4())
    }

    pub const fn from_uuid(id: Uuid) -> Self {
        Self(id)
    }

    pub const fn as_uuid(self) -> Uuid {
        self.0
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Error)]
pub enum DownloadFailure {
    #[error("invalid download destination")]
    InvalidDestination,
    #[error("proxy resolution failed")]
    Proxy,
    #[error("network request failed")]
    Network,
    #[error("unexpected http status {0}")]
    HttpStatus(u16),
    #[error("redirect rejected")]
    Redirect,
    #[error("range resume rejected")]
    RangeRejected,
    #[error("download exceeds allowed size")]
    TooLarge,
    #[error("downloaded size mismatch")]
    SizeMismatch,
    #[error("sha256 checksum mismatch")]
    ChecksumMismatch,
    #[error("filesystem io error")]
    Io,
    #[error("download cancelled")]
    Cancelled,
    #[error("duplicate download id")]
    DuplicateId,
}

impl LocalizedError for DownloadFailure {
    fn i18n_key(&self) -> &'static str {
        match self {
            Self::InvalidDestination => "error.download.invalid_destination",
            Self::Proxy => "error.download.proxy",
            Self::Network => "error.download.network",
            Self::HttpStatus(_) => "error.download.http_status",
            Self::Redirect => "error.download.redirect",
            Self::RangeRejected => "error.download.range_rejected",
            Self::TooLarge => "error.download.too_large",
            Self::SizeMismatch => "error.download.size_mismatch",
            Self::ChecksumMismatch => "error.download.checksum_mismatch",
            Self::Io => "error.download.io",
            Self::Cancelled => "error.download.cancelled",
            Self::DuplicateId => "error.download.duplicate_id",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DownloadStatus {
    Downloading,
    Pausing,
    Paused,
    Deleting,
    Completed,
    Failed(DownloadFailure),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DownloadRequest {
    pub id: DownloadId,
    pub url: Url,
    pub destination: PathBuf,
    pub route_key: SmolStr,
    pub expected_size: Option<u64>,
    pub expected_sha256: Option<[u8; 32]>,
    pub max_bytes: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DownloadTask {
    pub id: DownloadId,
    pub url: Url,
    pub destination: PathBuf,
    pub status: DownloadStatus,
    pub downloaded_bytes: u64,
    pub total_bytes: Option<u64>,
    pub bytes_per_second: u64,
}

impl DownloadTask {
    pub fn mb_per_second(&self) -> f64 {
        (self.bytes_per_second as f64) / 1_048_576.0
    }
}

pub trait DownloadManager: Send + Sync {
    fn enqueue(&self, request: DownloadRequest) -> BoxFuture<'_, Result<(), DownloadFailure>>;
    fn pause(&self, id: DownloadId) -> BoxFuture<'_, ()>;
    fn resume(&self, id: DownloadId) -> BoxFuture<'_, ()>;
    fn delete(&self, id: DownloadId) -> BoxFuture<'_, ()>;
    fn tasks(&self) -> Vec<DownloadTask>;
    fn subscribe(&self) -> watch::Receiver<Arc<[DownloadTask]>>;
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum ReleaseFormat {
    #[serde(rename = "nsis")]
    Nsis,
    #[serde(rename = "app")]
    App,
    #[serde(rename = "appimage")]
    AppImage,
}

struct OptSha256HexVisitor;

impl<'de> de::Visitor<'de> for OptSha256HexVisitor {
    type Value = Option<[u8; 32]>;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a 64-character hex sha256 digest or null")
    }

    fn visit_none<E: de::Error>(self) -> Result<Self::Value, E> {
        Ok(None)
    }

    fn visit_some<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        deserializer.deserialize_str(Sha256HexStrVisitor).map(Some)
    }
}

struct Sha256HexStrVisitor;

impl de::Visitor<'_> for Sha256HexStrVisitor {
    type Value = [u8; 32];

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a 64-character hex sha256 digest")
    }

    fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
        parse_sha256_hex(v).map_err(E::custom)
    }
}

fn parse_sha256_hex(raw: &str) -> Result<[u8; 32], &'static str> {
    let mut out = [0u8; 32];
    const_hex::decode_to_slice(raw.trim_ascii(), &mut out).map_err(|_| "invalid sha256 hex")?;
    Ok(out)
}

fn serialize_opt_sha256_hex<S: Serializer>(
    digest: &Option<[u8; 32]>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    match digest {
        Some(bytes) => {
            let mut buf = [0u8; 64];
            let _ = const_hex::encode_to_slice(bytes, &mut buf);
            serializer.serialize_some(std::str::from_utf8(&buf).unwrap_or(""))
        }
        None => serializer.serialize_none(),
    }
}

fn deserialize_opt_sha256_hex<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<[u8; 32]>, D::Error> {
    deserializer.deserialize_option(OptSha256HexVisitor)
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ReleasePlatformAsset {
    pub url: Url,
    pub format: ReleaseFormat,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        serialize_with = "serialize_opt_sha256_hex",
        deserialize_with = "deserialize_opt_sha256_hex"
    )]
    pub sha256: Option<[u8; 32]>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ReleaseManifest {
    pub version: Version,
    #[serde(default)]
    pub notes: BTreeMap<SmolStr, String>,
    #[serde(default)]
    pub pub_date: Option<SmolStr>,
    pub platforms: BTreeMap<SmolStr, ReleasePlatformAsset>,
}

impl ReleaseManifest {
    fn non_empty_note(&self, key: &str) -> Option<&str> {
        self.notes
            .get(key)
            .map(String::as_str)
            .filter(|note| !note.trim().is_empty())
    }

    pub fn note_for(&self, language_code: &str) -> Option<&str> {
        let mut candidate = language_code.trim();
        while !candidate.is_empty() {
            if let Some(note) = self.non_empty_note(candidate) {
                return Some(note);
            }
            match candidate.rsplit_once('-') {
                Some((prefix, _)) => candidate = prefix,
                None => break,
            }
        }
        self.non_empty_note("en")
    }

    pub fn asset_for(&self, platform: &str) -> Option<&ReleasePlatformAsset> {
        self.platforms.get(platform)
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Error)]
pub enum ReleaseFetchError {
    #[error("release check transport failed: {reason}")]
    Transport { reason: SmolStr },
    #[error("release manifest returned http {0}")]
    HttpStatus(u16),
    #[error("invalid release manifest payload: {reason}")]
    InvalidManifest { reason: SmolStr },
    #[error("unsupported platform `{platform}`")]
    UnsupportedPlatform { platform: SmolStr },
    #[error("release check cancelled")]
    Cancelled,
}

impl LocalizedError for ReleaseFetchError {
    fn i18n_key(&self) -> &'static str {
        match self {
            Self::Transport { .. } => "error.updater.transport",
            Self::HttpStatus(_) => "error.updater.http_status",
            Self::InvalidManifest { .. } => "error.updater.invalid_manifest",
            Self::UnsupportedPlatform { .. } => "error.updater.unsupported_platform",
            Self::Cancelled => "error.updater.cancelled",
        }
    }
}

pub trait ReleaseFetcher: Send + Sync {
    fn fetch_latest<'a>(
        &'a self,
        current_version: &'a Version,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Option<ReleaseManifest>, ReleaseFetchError>>;
}

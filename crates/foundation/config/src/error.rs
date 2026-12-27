use std::{io, path::PathBuf};

use smol_str::SmolStr;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum SecretError {
    #[error("secret store unavailable: {reason}")]
    Unavailable { reason: SmolStr },
    #[error("secret store io error: {reason}")]
    Io { reason: SmolStr },
    #[error("invalid secret key: {reason}")]
    InvalidKey { reason: SmolStr },
    #[error("secret exceeds maximum size of {limit} bytes (got {actual} bytes)")]
    TooLarge { actual: usize, limit: usize },
    #[error("secret store worker join error: {0}")]
    Join(#[from] tokio::task::JoinError),
}

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("config io error at {path:?}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("config json error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("invalid data time zone offset {offset}: must be in -12..=14")]
    InvalidTimeZone { offset: i8 },
    #[error("invalid proxy name `{name}`")]
    InvalidProxyName { name: SmolStr },
    #[error("proxy `{name}` host cannot be empty")]
    EmptyProxyHost { name: SmolStr },
    #[error("proxy `{name}` has invalid host `{host}`")]
    InvalidProxyHost { name: SmolStr, host: SmolStr },
    #[error("proxy `{name}` port cannot be zero")]
    ZeroProxyPort { name: SmolStr },
    #[error("unknown proxy `{name}`")]
    UnknownProxy { name: SmolStr },
    #[error("proxy `{name}` is still referenced by {reference}")]
    ProxyInUse { name: SmolStr, reference: SmolStr },
    #[error("invalid audio volume for `{field}`: {value} (must be in 0..=100)")]
    InvalidAudioVolume { field: &'static str, value: u8 },
    #[error("invalid audio cue override for `{cue_id}`")]
    InvalidAudioCueOverride { cue_id: SmolStr },
    #[error("too many entries for `{field}` ({actual}, maximum {max})")]
    TooManyEntries {
        field: &'static str,
        actual: usize,
        max: usize,
    },
    #[error("secret error: {0}")]
    Secret(#[from] SecretError),
    #[error("too many pinned markets ({actual}, maximum {max})")]
    TooManyPinnedMarkets { actual: usize, max: usize },
    #[error("duplicate pinned market `{mic}`")]
    DuplicatePinnedMarket { mic: SmolStr },
    #[error("invalid market MIC `{mic}`")]
    InvalidMarketMic { mic: SmolStr },
}

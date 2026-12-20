use thiserror::Error;

#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum AudioPlatformError {
    #[error("no default audio output device")]
    NoDefaultDevice,
    #[error("audio output device invalidated")]
    DeviceInvalidated,
    #[error("unsupported audio output format: {sample_rate} Hz, {channels} ch")]
    UnsupportedFormat { sample_rate: u32, channels: u16 },
    #[error("failed to open audio output stream: {0}")]
    StreamOpenFailed(String),
    #[error("failed to start audio output stream: {0}")]
    StreamStartFailed(String),
    #[error("failed to stop audio output stream: {0}")]
    StreamStopFailed(String),
    #[error("audio backend unavailable: {0}")]
    BackendUnavailable(String),
}

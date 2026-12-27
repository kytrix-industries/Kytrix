use platform_audio::error::AudioPlatformError;
use smol_str::SmolStr;
use thiserror::Error;

#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum AudioError {
    #[error("invalid flac stream: {0}")]
    InvalidFlac(String),
    #[error("audio stream contains no samples")]
    EmptyAudio,
    #[error("invalid audio sample rate: {0}")]
    InvalidSampleRate(u32),
    #[error("invalid audio channel count: {0}")]
    InvalidChannelCount(u16),
    #[error("unknown sound preset: {0}")]
    UnknownPreset(SmolStr),
    #[error("failed to spawn audio control thread: {0}")]
    ControlThreadSpawn(String),
    #[error(transparent)]
    Platform(#[from] AudioPlatformError),
}

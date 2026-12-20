use crate::{
    api::{AudioOutputBackend, AudioOutputStream, DeviceEventCallback, RenderCallback},
    error::AudioPlatformError,
};

#[derive(Clone, Copy, Debug, Default)]
pub struct NativeAudioBackend;

impl NativeAudioBackend {
    pub fn new() -> Self {
        Self
    }
}

impl AudioOutputBackend for NativeAudioBackend {
    fn name(&self) -> &'static str {
        #[cfg(target_os = "windows")]
        {
            crate::windows::WasapiBackend::new().name()
        }
        #[cfg(target_os = "macos")]
        {
            crate::macos::CoreAudioBackend::new().name()
        }
        #[cfg(target_os = "linux")]
        {
            crate::linux::LinuxAudioBackend::new().name()
        }
        #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
        {
            "unsupported"
        }
    }

    fn open_default_stream(
        &self,
        preferred_period_frames: u32,
        render: RenderCallback,
        on_event: DeviceEventCallback,
    ) -> Result<Box<dyn AudioOutputStream>, AudioPlatformError> {
        #[cfg(target_os = "windows")]
        {
            crate::windows::WasapiBackend::new().open_default_stream(
                preferred_period_frames,
                render,
                on_event,
            )
        }
        #[cfg(target_os = "macos")]
        {
            crate::macos::CoreAudioBackend::new().open_default_stream(
                preferred_period_frames,
                render,
                on_event,
            )
        }
        #[cfg(target_os = "linux")]
        {
            crate::linux::LinuxAudioBackend::new().open_default_stream(
                preferred_period_frames,
                render,
                on_event,
            )
        }
        #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
        {
            let _ = (preferred_period_frames, render, on_event);
            Err(AudioPlatformError::BackendUnavailable(
                "unsupported operating system".to_owned(),
            ))
        }
    }
}

use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU64, Ordering},
};

use parking_lot::Mutex;

use crate::error::AudioPlatformError;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StreamSpec {
    pub sample_rate: u32,
    pub channels: u16,
    pub period_frames: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RenderStatus {
    Active,
    Silent,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutputDeviceEvent {
    DefaultDeviceChanged,
    StreamInvalidated,
}

pub type RenderCallback = Box<dyn FnMut(&mut [f32], StreamSpec) -> RenderStatus + Send + 'static>;
pub type DeviceEventCallback = Box<dyn Fn(OutputDeviceEvent) + Send + Sync + 'static>;

pub trait AudioOutputStream: Send {
    fn spec(&self) -> StreamSpec;
    fn start(&mut self) -> Result<(), AudioPlatformError>;
    fn stop(&mut self) -> Result<(), AudioPlatformError>;
    fn is_running(&self) -> bool;
}

pub trait AudioOutputBackend: Send + Sync {
    fn name(&self) -> &'static str;
    fn open_default_stream(
        &self,
        preferred_period_frames: u32,
        render: RenderCallback,
        on_event: DeviceEventCallback,
    ) -> Result<Box<dyn AudioOutputStream>, AudioPlatformError>;
}

#[derive(Clone, Copy, Debug, Default)]
pub struct NullAudioBackend;

impl AudioOutputBackend for NullAudioBackend {
    fn name(&self) -> &'static str {
        "null"
    }

    fn open_default_stream(
        &self,
        _preferred_period_frames: u32,
        _render: RenderCallback,
        _on_event: DeviceEventCallback,
    ) -> Result<Box<dyn AudioOutputStream>, AudioPlatformError> {
        Err(AudioPlatformError::NoDefaultDevice)
    }
}

struct MemoryStreamSlot {
    id: u64,
    spec: StreamSpec,
    running: AtomicBool,
    render: Mutex<RenderCallback>,
    on_event: Arc<DeviceEventCallback>,
}

struct MemoryAudioState {
    next_spec: Mutex<StreamSpec>,
    fail_open: AtomicBool,
    next_stream_id: AtomicU64,
    open_count: AtomicU64,
    start_count: AtomicU64,
    stop_count: AtomicU64,
    silent_block_count: AtomicU64,
    active_block_count: AtomicU64,
    active_slot: Mutex<Option<Arc<MemoryStreamSlot>>>,
}

#[derive(Clone)]
pub struct MemoryAudioController {
    state: Arc<MemoryAudioState>,
}

impl MemoryAudioController {
    pub fn set_next_spec(&self, spec: StreamSpec) {
        *self.state.next_spec.lock() = spec;
    }

    pub fn set_fail_open(&self, fail: bool) {
        self.state.fail_open.store(fail, Ordering::Release);
    }

    pub fn pump_frames(&self, frames: u32) -> (Vec<f32>, RenderStatus) {
        let slot = self.state.active_slot.lock().clone();
        let Some(slot) = slot else {
            return (vec![0.0; (frames as usize) * 2], RenderStatus::Silent);
        };
        if !slot.running.load(Ordering::Acquire) {
            return (vec![0.0; (frames as usize) * 2], RenderStatus::Silent);
        }
        let mut buf = vec![0.0; (frames as usize) * 2];
        let status = {
            let mut cb = slot.render.lock();
            (cb)(&mut buf, slot.spec)
        };
        match status {
            RenderStatus::Active => {
                self.state
                    .active_block_count
                    .fetch_add(1, Ordering::Relaxed);
            }
            RenderStatus::Silent => {
                buf.fill(0.0);
                self.state
                    .silent_block_count
                    .fetch_add(1, Ordering::Relaxed);
            }
        }
        (buf, status)
    }

    pub fn trigger_device_event(&self, event: OutputDeviceEvent) {
        let on_event = self
            .state
            .active_slot
            .lock()
            .as_ref()
            .map(|slot| Arc::clone(&slot.on_event));
        if let Some(cb) = on_event {
            (cb)(event);
        }
    }

    pub fn open_count(&self) -> u64 {
        self.state.open_count.load(Ordering::Acquire)
    }

    pub fn start_count(&self) -> u64 {
        self.state.start_count.load(Ordering::Acquire)
    }

    pub fn stop_count(&self) -> u64 {
        self.state.stop_count.load(Ordering::Acquire)
    }

    pub fn silent_block_count(&self) -> u64 {
        self.state.silent_block_count.load(Ordering::Acquire)
    }

    pub fn active_block_count(&self) -> u64 {
        self.state.active_block_count.load(Ordering::Acquire)
    }
}

#[derive(Clone)]
pub struct MemoryAudioBackend {
    state: Arc<MemoryAudioState>,
}

impl Default for MemoryAudioBackend {
    fn default() -> Self {
        Self {
            state: Arc::new(MemoryAudioState {
                next_spec: Mutex::new(StreamSpec {
                    sample_rate: 48_000,
                    channels: 2,
                    period_frames: 128,
                }),
                fail_open: AtomicBool::new(false),
                next_stream_id: AtomicU64::new(1),
                open_count: AtomicU64::new(0),
                start_count: AtomicU64::new(0),
                stop_count: AtomicU64::new(0),
                silent_block_count: AtomicU64::new(0),
                active_block_count: AtomicU64::new(0),
                active_slot: Mutex::new(None),
            }),
        }
    }
}

impl MemoryAudioBackend {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn controller(&self) -> MemoryAudioController {
        MemoryAudioController {
            state: Arc::clone(&self.state),
        }
    }
}

impl AudioOutputBackend for MemoryAudioBackend {
    fn name(&self) -> &'static str {
        "memory"
    }

    fn open_default_stream(
        &self,
        preferred_period_frames: u32,
        render: RenderCallback,
        on_event: DeviceEventCallback,
    ) -> Result<Box<dyn AudioOutputStream>, AudioPlatformError> {
        if self.state.fail_open.load(Ordering::Acquire) {
            return Err(AudioPlatformError::NoDefaultDevice);
        }
        let mut spec = *self.state.next_spec.lock();
        if spec.period_frames == 0 {
            spec.period_frames = preferred_period_frames.max(1);
        }
        let id = self.state.next_stream_id.fetch_add(1, Ordering::Relaxed);
        let slot = Arc::new(MemoryStreamSlot {
            id,
            spec,
            running: AtomicBool::new(false),
            render: Mutex::new(render),
            on_event: Arc::new(on_event),
        });
        *self.state.active_slot.lock() = Some(Arc::clone(&slot));
        self.state.open_count.fetch_add(1, Ordering::Release);
        Ok(Box::new(MemoryAudioStream {
            state: Arc::clone(&self.state),
            slot,
        }))
    }
}

struct MemoryAudioStream {
    state: Arc<MemoryAudioState>,
    slot: Arc<MemoryStreamSlot>,
}

impl AudioOutputStream for MemoryAudioStream {
    fn spec(&self) -> StreamSpec {
        self.slot.spec
    }

    fn start(&mut self) -> Result<(), AudioPlatformError> {
        if !self.slot.running.swap(true, Ordering::AcqRel) {
            self.state.start_count.fetch_add(1, Ordering::Release);
        }
        Ok(())
    }

    fn stop(&mut self) -> Result<(), AudioPlatformError> {
        if self.slot.running.swap(false, Ordering::AcqRel) {
            self.state.stop_count.fetch_add(1, Ordering::Release);
        }
        Ok(())
    }

    fn is_running(&self) -> bool {
        self.slot.running.load(Ordering::Acquire)
    }
}

impl Drop for MemoryAudioStream {
    fn drop(&mut self) {
        self.slot.running.store(false, Ordering::Release);
        let mut active = self.state.active_slot.lock();
        if active.as_ref().is_some_and(|s| s.id == self.slot.id) {
            *active = None;
        }
    }
}

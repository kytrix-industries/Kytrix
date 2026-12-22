use std::{
    cell::UnsafeCell,
    ffi::{CStr, CString, c_char, c_int, c_void},
    mem::size_of,
    ptr,
    sync::{
        Arc, Once, OnceLock,
        atomic::{AtomicBool, AtomicPtr, AtomicU16, AtomicU32, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
};

use alsa::{
    Direction, ValueOr,
    pcm::{Access, Format, Frames, HwParams, PCM, State},
    poll::{Descriptors, pollfd},
};
use parking_lot::{Condvar, Mutex};

use crate::{
    api::{
        AudioOutputBackend, AudioOutputStream, DeviceEventCallback, OutputDeviceEvent,
        RenderCallback, RenderStatus, StreamSpec,
    },
    error::AudioPlatformError,
    negotiate::{build_spa_audio_raw_pod, downmix_or_expand_stereo, format_pipewire_latency_prop},
};

const PW_VERSION_STREAM_EVENTS: u32 = 2;
const PW_DIRECTION_OUTPUT: u32 = 1;
const PW_ID_ANY: u32 = 0xFFFF_FFFF;
const PW_STREAM_FLAG_AUTOCONVERT: u32 = 1 << 2;
const PW_STREAM_FLAG_MAP_BUFFERS: u32 = 1 << 3;
const PW_STREAM_FLAG_RT_PROCESS: u32 = 1 << 4;
const PW_STREAM_FLAG_INACTIVE: u32 = 1 << 5;
const PW_STREAM_STATE_ERROR: c_int = -1;
const PW_STREAM_STATE_UNCONNECTED: c_int = 0;
const SPA_TYPE_INT: u32 = 4;
const SPA_TYPE_OBJECT: u32 = 15;
const SPA_PARAM_FORMAT: u32 = 4;
const SPA_FORMAT_AUDIO_RATE: u32 = 0x0001_0003;
const SPA_FORMAT_AUDIO_CHANNELS: u32 = 0x0001_0004;
const PW_SCRATCH_FRAMES: usize = 8192;

#[derive(Clone, Copy, Debug, Default)]
pub struct LinuxAudioBackend;

impl LinuxAudioBackend {
    pub fn new() -> Self {
        Self
    }
}

impl AudioOutputBackend for LinuxAudioBackend {
    fn name(&self) -> &'static str {
        "linux-pipewire-alsa"
    }

    fn open_default_stream(
        &self,
        preferred_period_frames: u32,
        render: RenderCallback,
        on_event: DeviceEventCallback,
    ) -> Result<Box<dyn AudioOutputStream>, AudioPlatformError> {
        let shared_on_event = Arc::new(on_event);
        match open_pipewire_stream(
            preferred_period_frames,
            render,
            Arc::clone(&shared_on_event),
        ) {
            Ok(stream) => Ok(stream),
            Err(pw_fallback) => {
                log::debug!(
                    "PipeWire unavailable ({}); falling back to ALSA",
                    pw_fallback.reason
                );
                open_alsa_stream(preferred_period_frames, pw_fallback.render, shared_on_event)
            }
        }
    }
}

struct PipeWireFallback {
    render: RenderCallback,
    reason: String,
}

#[repr(C)]
struct PwStreamEvents {
    version: u32,
    destroy: Option<unsafe extern "C" fn(*mut c_void)>,
    state_changed: Option<unsafe extern "C" fn(*mut c_void, c_int, c_int, *const c_char)>,
    control_info: Option<unsafe extern "C" fn(*mut c_void, u32, *const c_void)>,
    io_changed: Option<unsafe extern "C" fn(*mut c_void, u32, *mut c_void, u32)>,
    param_changed: Option<unsafe extern "C" fn(*mut c_void, u32, *const c_void)>,
    add_buffer: Option<unsafe extern "C" fn(*mut c_void, *mut PwBuffer)>,
    remove_buffer: Option<unsafe extern "C" fn(*mut c_void, *mut PwBuffer)>,
    process: Option<unsafe extern "C" fn(*mut c_void)>,
    drained: Option<unsafe extern "C" fn(*mut c_void)>,
    command: Option<unsafe extern "C" fn(*mut c_void, *const c_void)>,
    trigger_done: Option<unsafe extern "C" fn(*mut c_void)>,
}

#[repr(C)]
struct PwBuffer {
    buffer: *mut SpaBuffer,
    user_data: *mut c_void,
    size: u64,
    requested: u64,
}

#[repr(C)]
struct SpaBuffer {
    n_metas: u32,
    n_datas: u32,
    metas: *mut c_void,
    datas: *mut SpaData,
}

#[repr(C)]
struct SpaData {
    data_type: u32,
    flags: u32,
    fd: i64,
    mapoffset: u32,
    maxsize: u32,
    data: *mut c_void,
    chunk: *mut SpaChunk,
}

#[repr(C)]
struct SpaChunk {
    offset: u32,
    size: u32,
    stride: i32,
    flags: i32,
}

struct PipeWireLib {
    pw_init: unsafe extern "C" fn(*mut c_int, *mut *mut *mut c_char),
    pw_thread_loop_new: unsafe extern "C" fn(*const c_char, *const c_void) -> *mut c_void,
    pw_thread_loop_get_loop: unsafe extern "C" fn(*mut c_void) -> *mut c_void,
    pw_thread_loop_start: unsafe extern "C" fn(*mut c_void) -> c_int,
    pw_thread_loop_stop: unsafe extern "C" fn(*mut c_void),
    pw_thread_loop_lock: unsafe extern "C" fn(*mut c_void),
    pw_thread_loop_unlock: unsafe extern "C" fn(*mut c_void),
    pw_thread_loop_destroy: unsafe extern "C" fn(*mut c_void),
    pw_properties_new: unsafe extern "C" fn(*const c_char, ...) -> *mut c_void,
    pw_stream_new_simple: unsafe extern "C" fn(
        *mut c_void,
        *const c_char,
        *mut c_void,
        *const PwStreamEvents,
        *mut c_void,
    ) -> *mut c_void,
    pw_stream_connect:
        unsafe extern "C" fn(*mut c_void, u32, u32, u32, *mut *const c_void, u32) -> c_int,
    pw_stream_set_active: unsafe extern "C" fn(*mut c_void, bool) -> c_int,
    pw_stream_dequeue_buffer: unsafe extern "C" fn(*mut c_void) -> *mut PwBuffer,
    pw_stream_queue_buffer: unsafe extern "C" fn(*mut c_void, *mut PwBuffer) -> c_int,
    pw_stream_destroy: unsafe extern "C" fn(*mut c_void),
}

unsafe impl Send for PipeWireLib {}
unsafe impl Sync for PipeWireLib {}

static PIPEWIRE_LIB: OnceLock<Option<PipeWireLib>> = OnceLock::new();
static PW_INIT_ONCE: Once = Once::new();

unsafe fn load_sym<T>(handle: *mut c_void, name: &CStr) -> Option<T> {
    let ptr = unsafe { libc::dlsym(handle, name.as_ptr()) };
    if ptr.is_null() {
        None
    } else {
        Some(unsafe { std::mem::transmute_copy(&ptr) })
    }
}

fn pipewire_lib() -> Option<&'static PipeWireLib> {
    PIPEWIRE_LIB
        .get_or_init(|| {
            let handle = unsafe {
                libc::dlopen(
                    c"libpipewire-0.3.so.0".as_ptr(),
                    libc::RTLD_NOW | libc::RTLD_LOCAL,
                )
            };
            if handle.is_null() {
                return None;
            }
            unsafe {
                let lib = PipeWireLib {
                    pw_init: load_sym(handle, c"pw_init")?,
                    pw_thread_loop_new: load_sym(handle, c"pw_thread_loop_new")?,
                    pw_thread_loop_get_loop: load_sym(handle, c"pw_thread_loop_get_loop")?,
                    pw_thread_loop_start: load_sym(handle, c"pw_thread_loop_start")?,
                    pw_thread_loop_stop: load_sym(handle, c"pw_thread_loop_stop")?,
                    pw_thread_loop_lock: load_sym(handle, c"pw_thread_loop_lock")?,
                    pw_thread_loop_unlock: load_sym(handle, c"pw_thread_loop_unlock")?,
                    pw_thread_loop_destroy: load_sym(handle, c"pw_thread_loop_destroy")?,
                    pw_properties_new: load_sym(handle, c"pw_properties_new")?,
                    pw_stream_new_simple: load_sym(handle, c"pw_stream_new_simple")?,
                    pw_stream_connect: load_sym(handle, c"pw_stream_connect")?,
                    pw_stream_set_active: load_sym(handle, c"pw_stream_set_active")?,
                    pw_stream_dequeue_buffer: load_sym(handle, c"pw_stream_dequeue_buffer")?,
                    pw_stream_queue_buffer: load_sym(handle, c"pw_stream_queue_buffer")?,
                    pw_stream_destroy: load_sym(handle, c"pw_stream_destroy")?,
                };
                Some(lib)
            }
        })
        .as_ref()
}

struct PwCallbackState {
    pw: &'static PipeWireLib,
    render: UnsafeCell<RenderCallback>,
    on_event: Arc<DeviceEventCallback>,
    sample_rate: AtomicU32,
    channels: AtomicU16,
    period_frames: AtomicU32,
    running: AtomicBool,
    shutting_down: AtomicBool,
    started_once: AtomicBool,
    stream: AtomicPtr<c_void>,
    scratch: UnsafeCell<Vec<f32>>,
}

struct PipeWireStream {
    pw: &'static PipeWireLib,
    thread_loop: *mut c_void,
    stream: *mut c_void,
    _events: Box<PwStreamEvents>,
    state_ptr: *mut PwCallbackState,
}

unsafe impl Send for PipeWireStream {}

impl AudioOutputStream for PipeWireStream {
    fn spec(&self) -> StreamSpec {
        let state = unsafe { &*self.state_ptr };
        StreamSpec {
            sample_rate: state.sample_rate.load(Ordering::Acquire),
            channels: state.channels.load(Ordering::Acquire),
            period_frames: state.period_frames.load(Ordering::Acquire),
        }
    }

    fn start(&mut self) -> Result<(), AudioPlatformError> {
        let state = unsafe { &*self.state_ptr };
        if state.running.load(Ordering::Acquire) {
            return Ok(());
        }
        unsafe { (self.pw.pw_thread_loop_lock)(self.thread_loop) };
        let rc = unsafe { (self.pw.pw_stream_set_active)(self.stream, true) };
        unsafe { (self.pw.pw_thread_loop_unlock)(self.thread_loop) };
        if rc < 0 {
            return Err(AudioPlatformError::StreamStartFailed(format!(
                "pw_stream_set_active(true) returned {rc}"
            )));
        }
        state.started_once.store(true, Ordering::Release);
        state.running.store(true, Ordering::Release);
        Ok(())
    }

    fn stop(&mut self) -> Result<(), AudioPlatformError> {
        let state = unsafe { &*self.state_ptr };
        if !state.running.load(Ordering::Acquire) {
            return Ok(());
        }
        state.running.store(false, Ordering::Release);
        unsafe { (self.pw.pw_thread_loop_lock)(self.thread_loop) };
        let rc = unsafe { (self.pw.pw_stream_set_active)(self.stream, false) };
        unsafe { (self.pw.pw_thread_loop_unlock)(self.thread_loop) };
        if rc < 0 {
            return Err(AudioPlatformError::StreamStopFailed(format!(
                "pw_stream_set_active(false) returned {rc}"
            )));
        }
        Ok(())
    }

    fn is_running(&self) -> bool {
        let state = unsafe { &*self.state_ptr };
        state.running.load(Ordering::Acquire)
    }
}

impl Drop for PipeWireStream {
    fn drop(&mut self) {
        let state = unsafe { &*self.state_ptr };
        state.shutting_down.store(true, Ordering::Release);
        state.running.store(false, Ordering::Release);
        unsafe {
            (self.pw.pw_thread_loop_lock)(self.thread_loop);
            (self.pw.pw_stream_destroy)(self.stream);
            (self.pw.pw_thread_loop_unlock)(self.thread_loop);
            (self.pw.pw_thread_loop_stop)(self.thread_loop);
            (self.pw.pw_thread_loop_destroy)(self.thread_loop);
            drop(Box::from_raw(self.state_ptr));
        }
    }
}

fn open_pipewire_stream(
    preferred_period_frames: u32,
    render: RenderCallback,
    on_event: Arc<DeviceEventCallback>,
) -> Result<Box<dyn AudioOutputStream>, PipeWireFallback> {
    let Some(pw) = pipewire_lib() else {
        return Err(PipeWireFallback {
            render,
            reason: "libpipewire-0.3.so.0 not found".to_owned(),
        });
    };

    PW_INIT_ONCE.call_once(|| unsafe {
        (pw.pw_init)(ptr::null_mut(), ptr::null_mut());
    });

    let thread_loop = unsafe { (pw.pw_thread_loop_new)(c"kytrix-audio-pw".as_ptr(), ptr::null()) };
    if thread_loop.is_null() {
        return Err(PipeWireFallback {
            render,
            reason: "pw_thread_loop_new failed".to_owned(),
        });
    }

    let pw_loop = unsafe { (pw.pw_thread_loop_get_loop)(thread_loop) };
    if pw_loop.is_null() {
        unsafe { (pw.pw_thread_loop_destroy)(thread_loop) };
        return Err(PipeWireFallback {
            render,
            reason: "pw_thread_loop_get_loop failed".to_owned(),
        });
    }

    let period_frames = preferred_period_frames.clamp(32, 2048);
    let latency = format_pipewire_latency_prop(period_frames, 48_000);
    let Ok(latency_cstr) = CString::new(latency) else {
        unsafe { (pw.pw_thread_loop_destroy)(thread_loop) };
        return Err(PipeWireFallback {
            render,
            reason: "invalid PipeWire latency string".to_owned(),
        });
    };

    let props = unsafe {
        (pw.pw_properties_new)(
            c"media.type".as_ptr(),
            c"Audio".as_ptr(),
            c"media.category".as_ptr(),
            c"Playback".as_ptr(),
            c"media.role".as_ptr(),
            c"Notification".as_ptr(),
            c"node.latency".as_ptr(),
            latency_cstr.as_ptr(),
            ptr::null::<c_char>(),
        )
    };
    if props.is_null() {
        unsafe { (pw.pw_thread_loop_destroy)(thread_loop) };
        return Err(PipeWireFallback {
            render,
            reason: "pw_properties_new failed".to_owned(),
        });
    }

    let events = Box::new(PwStreamEvents {
        version: PW_VERSION_STREAM_EVENTS,
        destroy: None,
        state_changed: Some(pw_on_state_changed),
        control_info: None,
        io_changed: None,
        param_changed: Some(pw_on_param_changed),
        add_buffer: None,
        remove_buffer: None,
        process: Some(pw_on_process),
        drained: None,
        command: None,
        trigger_done: None,
    });

    let state = Box::new(PwCallbackState {
        pw,
        render: UnsafeCell::new(render),
        on_event,
        sample_rate: AtomicU32::new(48_000),
        channels: AtomicU16::new(2),
        period_frames: AtomicU32::new(period_frames),
        running: AtomicBool::new(false),
        shutting_down: AtomicBool::new(false),
        started_once: AtomicBool::new(false),
        stream: AtomicPtr::new(ptr::null_mut()),
        scratch: UnsafeCell::new(vec![0.0f32; PW_SCRATCH_FRAMES * 2]),
    });
    let state_ptr = Box::into_raw(state);

    let stream = unsafe {
        (pw.pw_stream_new_simple)(
            pw_loop,
            c"kytrix-audio".as_ptr(),
            props,
            &raw const *events,
            state_ptr.cast::<c_void>(),
        )
    };
    if stream.is_null() {
        let recovered = unsafe { Box::from_raw(state_ptr) };
        unsafe { (pw.pw_thread_loop_destroy)(thread_loop) };
        return Err(PipeWireFallback {
            render: recovered.render.into_inner(),
            reason: "pw_stream_new_simple failed".to_owned(),
        });
    }

    unsafe { (*state_ptr).stream.store(stream, Ordering::Release) };

    let pod = build_spa_audio_raw_pod(48_000, 2);
    let mut param_ptr = pod.as_ptr().cast::<c_void>();
    let flags = PW_STREAM_FLAG_AUTOCONVERT
        | PW_STREAM_FLAG_MAP_BUFFERS
        | PW_STREAM_FLAG_RT_PROCESS
        | PW_STREAM_FLAG_INACTIVE;
    let connect_rc = unsafe {
        (pw.pw_stream_connect)(
            stream,
            PW_DIRECTION_OUTPUT,
            PW_ID_ANY,
            flags,
            &raw mut param_ptr,
            1,
        )
    };
    if connect_rc < 0 {
        unsafe {
            (pw.pw_stream_destroy)(stream);
            (pw.pw_thread_loop_destroy)(thread_loop);
        }
        let recovered = unsafe { Box::from_raw(state_ptr) };
        return Err(PipeWireFallback {
            render: recovered.render.into_inner(),
            reason: format!("pw_stream_connect failed: {connect_rc}"),
        });
    }

    let start_rc = unsafe { (pw.pw_thread_loop_start)(thread_loop) };
    if start_rc < 0 {
        unsafe {
            (pw.pw_stream_destroy)(stream);
            (pw.pw_thread_loop_destroy)(thread_loop);
        }
        let recovered = unsafe { Box::from_raw(state_ptr) };
        return Err(PipeWireFallback {
            render: recovered.render.into_inner(),
            reason: format!("pw_thread_loop_start failed: {start_rc}"),
        });
    }

    Ok(Box::new(PipeWireStream {
        pw,
        thread_loop,
        stream,
        _events: events,
        state_ptr,
    }))
}

fn read_u32_le(bytes: &[u8], offset: usize) -> Option<u32> {
    let slice = bytes.get(offset..offset + 4)?;
    let arr: [u8; 4] = slice.try_into().ok()?;
    Some(u32::from_le_bytes(arr))
}

unsafe extern "C" fn pw_on_param_changed(data: *mut c_void, id: u32, param: *const c_void) {
    if data.is_null() || id != SPA_PARAM_FORMAT || param.is_null() {
        return;
    }
    let state = unsafe { &*data.cast::<PwCallbackState>() };
    let header = unsafe { std::slice::from_raw_parts(param.cast::<u8>(), 16) };
    let Some(pod_size) = read_u32_le(header, 0) else {
        return;
    };
    let Some(pod_type) = read_u32_le(header, 4) else {
        return;
    };
    if pod_type != SPA_TYPE_OBJECT || pod_size < 8 {
        return;
    }
    let total_len = 8usize.saturating_add(pod_size as usize);
    let body = unsafe { std::slice::from_raw_parts(param.cast::<u8>(), total_len) };

    let mut offset = 16usize;
    let mut negotiated_rate = None;
    let mut negotiated_channels = None;
    while offset + 16 <= body.len() {
        let Some(key) = read_u32_le(body, offset) else {
            break;
        };
        let Some(val_size) = read_u32_le(body, offset + 8) else {
            break;
        };
        let Some(val_type) = read_u32_le(body, offset + 12) else {
            break;
        };
        let padded = ((val_size as usize).saturating_add(7)) & !7;
        let payload_start = offset + 16;
        if payload_start + padded > body.len() {
            break;
        }
        if key == SPA_FORMAT_AUDIO_RATE && val_type == SPA_TYPE_INT && val_size >= 4 {
            if let Some(rate) = read_u32_le(body, payload_start)
                && rate > 0
            {
                negotiated_rate = Some(rate);
            }
        } else if key == SPA_FORMAT_AUDIO_CHANNELS
            && val_type == SPA_TYPE_INT
            && val_size >= 4
            && let Some(ch) = read_u32_le(body, payload_start)
            && ch > 0
            && ch <= u32::from(u16::MAX)
        {
            negotiated_channels = Some(ch as u16);
        }
        offset = payload_start + padded;
    }

    let prev_rate = state.sample_rate.load(Ordering::Acquire);
    let prev_ch = state.channels.load(Ordering::Acquire);
    if let Some(rate) = negotiated_rate {
        state.sample_rate.store(rate, Ordering::Release);
    }
    if let Some(ch) = negotiated_channels {
        state.channels.store(ch, Ordering::Release);
    }
    let next_rate = state.sample_rate.load(Ordering::Acquire);
    let next_ch = state.channels.load(Ordering::Acquire);
    if state.started_once.load(Ordering::Acquire)
        && !state.shutting_down.load(Ordering::Acquire)
        && (next_rate != prev_rate || next_ch != prev_ch)
    {
        (state.on_event)(OutputDeviceEvent::StreamInvalidated);
    }
}

unsafe extern "C" fn pw_on_state_changed(
    data: *mut c_void,
    old_state: c_int,
    new_state: c_int,
    _error: *const c_char,
) {
    if data.is_null() {
        return;
    }
    let state = unsafe { &*data.cast::<PwCallbackState>() };
    if state.shutting_down.load(Ordering::Acquire) {
        return;
    }
    if new_state == PW_STREAM_STATE_ERROR
        || (new_state == PW_STREAM_STATE_UNCONNECTED && old_state > 0)
    {
        state.running.store(false, Ordering::Release);
        (state.on_event)(OutputDeviceEvent::StreamInvalidated);
    }
}

unsafe extern "C" fn pw_on_process(data: *mut c_void) {
    if data.is_null() {
        return;
    }
    let state = unsafe { &*data.cast::<PwCallbackState>() };
    let stream = state.stream.load(Ordering::Acquire);
    if stream.is_null() {
        return;
    }
    let pw_buf = unsafe { (state.pw.pw_stream_dequeue_buffer)(stream) };
    if pw_buf.is_null() {
        return;
    }
    let spa_buf = unsafe { (*pw_buf).buffer };
    if spa_buf.is_null() || unsafe { (*spa_buf).n_datas } == 0 {
        unsafe {
            (state.pw.pw_stream_queue_buffer)(stream, pw_buf);
        }
        return;
    }
    let data0 = unsafe { (*spa_buf).datas };
    if data0.is_null() {
        unsafe {
            (state.pw.pw_stream_queue_buffer)(stream, pw_buf);
        }
        return;
    }
    let raw_data = unsafe { (*data0).data };
    let chunk = unsafe { (*data0).chunk };
    if raw_data.is_null() || chunk.is_null() {
        unsafe {
            (state.pw.pw_stream_queue_buffer)(stream, pw_buf);
        }
        return;
    }

    let channels = state.channels.load(Ordering::Acquire).max(1);
    let sample_rate = state.sample_rate.load(Ordering::Acquire).max(1);
    let period_frames = state.period_frames.load(Ordering::Acquire).max(32);
    let stride = usize::from(channels) * size_of::<f32>();
    let max_frames = unsafe { (*data0).maxsize as usize } / stride;
    let requested = unsafe { (*pw_buf).requested as usize };
    let frames = if requested > 0 && requested <= max_frames {
        requested
    } else {
        max_frames.min(period_frames as usize)
    };

    if frames == 0 {
        unsafe {
            (*chunk).offset = 0;
            (*chunk).size = 0;
            (*chunk).stride = stride as i32;
            (*chunk).flags = 0;
            (state.pw.pw_stream_queue_buffer)(stream, pw_buf);
        }
        return;
    }

    let spec = StreamSpec {
        sample_rate,
        channels,
        period_frames: frames as u32,
    };

    if !state.running.load(Ordering::Acquire) {
        let out_slice = unsafe {
            std::slice::from_raw_parts_mut(raw_data.cast::<f32>(), frames * usize::from(channels))
        };
        out_slice.fill(0.0);
    } else if channels == 2 {
        let out_slice =
            unsafe { std::slice::from_raw_parts_mut(raw_data.cast::<f32>(), frames * 2) };
        let render = unsafe { &mut *state.render.get() };
        if render(out_slice, spec) == RenderStatus::Silent {
            out_slice.fill(0.0);
        }
    } else {
        let scratch = unsafe { &mut *state.scratch.get() };
        let render_frames = frames.min(scratch.len() / 2);
        let render = unsafe { &mut *state.render.get() };
        let status = if render_frames > 0 {
            render(&mut scratch[..render_frames * 2], spec)
        } else {
            RenderStatus::Silent
        };
        let out_slice = unsafe {
            std::slice::from_raw_parts_mut(raw_data.cast::<f32>(), frames * usize::from(channels))
        };
        if status == RenderStatus::Silent {
            out_slice.fill(0.0);
        } else {
            downmix_or_expand_stereo(&scratch[..render_frames * 2], out_slice, channels);
            let written = render_frames * usize::from(channels);
            out_slice[written..].fill(0.0);
        }
    }

    unsafe {
        (*chunk).offset = 0;
        (*chunk).size = (frames * stride) as u32;
        (*chunk).stride = stride as i32;
        (*chunk).flags = 0;
        (state.pw.pw_stream_queue_buffer)(stream, pw_buf);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AlsaSampleFormat {
    Float32,
    S16,
}

struct WakeEventFd(c_int);

impl WakeEventFd {
    fn new() -> Result<Self, AudioPlatformError> {
        let fd = unsafe { libc::eventfd(0, libc::EFD_NONBLOCK | libc::EFD_CLOEXEC) };
        if fd < 0 {
            return Err(AudioPlatformError::StreamOpenFailed(
                std::io::Error::last_os_error().to_string(),
            ));
        }
        Ok(Self(fd))
    }

    fn signal(&self) {
        let val: u64 = 1;
        unsafe {
            let _ = libc::write(self.0, (&raw const val).cast::<c_void>(), size_of::<u64>());
        }
    }

    fn drain(&self) {
        let mut buf: u64 = 0;
        loop {
            let n =
                unsafe { libc::read(self.0, (&raw mut buf).cast::<c_void>(), size_of::<u64>()) };
            if n <= 0 {
                break;
            }
        }
    }
}

impl Drop for WakeEventFd {
    fn drop(&mut self) {
        unsafe {
            let _ = libc::close(self.0);
        }
    }
}

struct AlsaCommandState {
    target_running: bool,
    applied_running: bool,
    seq: u64,
    ack_seq: u64,
    last_error: Option<AudioPlatformError>,
    shutdown: bool,
    invalidated: bool,
}

struct AlsaControl {
    running_flag: AtomicBool,
    wake_fd: WakeEventFd,
    state: Mutex<AlsaCommandState>,
    condvar: Condvar,
}

struct AlsaStream {
    spec: StreamSpec,
    control: Arc<AlsaControl>,
    thread: Option<JoinHandle<()>>,
}

impl AudioOutputStream for AlsaStream {
    fn spec(&self) -> StreamSpec {
        self.spec
    }

    fn start(&mut self) -> Result<(), AudioPlatformError> {
        let mut guard = self.control.state.lock();
        if guard.invalidated {
            return Err(AudioPlatformError::DeviceInvalidated);
        }
        if guard.shutdown {
            return Err(AudioPlatformError::StreamStartFailed(
                "alsa stream shut down".to_owned(),
            ));
        }
        if guard.applied_running {
            return Ok(());
        }
        guard.target_running = true;
        guard.last_error = None;
        guard.seq = guard.seq.wrapping_add(1);
        let my_seq = guard.seq;
        self.control.wake_fd.signal();
        while guard.ack_seq < my_seq && !guard.invalidated && !guard.shutdown {
            self.control.condvar.wait(&mut guard);
        }
        if let Some(err) = guard.last_error.take() {
            return Err(err);
        }
        if guard.invalidated {
            return Err(AudioPlatformError::DeviceInvalidated);
        }
        Ok(())
    }

    fn stop(&mut self) -> Result<(), AudioPlatformError> {
        let mut guard = self.control.state.lock();
        if guard.invalidated || guard.shutdown || !guard.applied_running {
            guard.target_running = false;
            return Ok(());
        }
        guard.target_running = false;
        guard.last_error = None;
        guard.seq = guard.seq.wrapping_add(1);
        let my_seq = guard.seq;
        self.control.wake_fd.signal();
        while guard.ack_seq < my_seq && !guard.invalidated && !guard.shutdown {
            self.control.condvar.wait(&mut guard);
        }
        if let Some(err) = guard.last_error.take() {
            return Err(err);
        }
        Ok(())
    }

    fn is_running(&self) -> bool {
        self.control.running_flag.load(Ordering::Acquire)
    }
}

impl Drop for AlsaStream {
    fn drop(&mut self) {
        {
            let mut guard = self.control.state.lock();
            guard.shutdown = true;
            guard.target_running = false;
            self.control.wake_fd.signal();
            self.control.condvar.notify_all();
        }
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

fn open_alsa_stream(
    preferred_period_frames: u32,
    render: RenderCallback,
    on_event: Arc<DeviceEventCallback>,
) -> Result<Box<dyn AudioOutputStream>, AudioPlatformError> {
    let wake_fd = WakeEventFd::new()?;
    let control = Arc::new(AlsaControl {
        running_flag: AtomicBool::new(false),
        wake_fd,
        state: Mutex::new(AlsaCommandState {
            target_running: false,
            applied_running: false,
            seq: 0,
            ack_seq: 0,
            last_error: None,
            shutdown: false,
            invalidated: false,
        }),
        condvar: Condvar::new(),
    });
    let (init_tx, init_rx) = mpsc::sync_channel::<Result<StreamSpec, AudioPlatformError>>(1);
    let worker_control = Arc::clone(&control);
    let handle = thread::Builder::new()
        .name("kytrix-audio-alsa".to_owned())
        .spawn(move || {
            run_alsa_worker(
                preferred_period_frames,
                render,
                on_event,
                worker_control,
                init_tx,
            );
        })
        .map_err(|err| AudioPlatformError::StreamOpenFailed(err.to_string()))?;

    match init_rx.recv() {
        Ok(Ok(spec)) => Ok(Box::new(AlsaStream {
            spec,
            control,
            thread: Some(handle),
        })),
        Ok(Err(err)) => {
            let _ = handle.join();
            Err(err)
        }
        Err(_) => {
            let _ = handle.join();
            Err(AudioPlatformError::StreamOpenFailed(
                "alsa worker terminated during initialization".to_owned(),
            ))
        }
    }
}

struct AlsaPrepared {
    pcm: PCM,
    spec: StreamSpec,
    format: AlsaSampleFormat,
    can_pause: bool,
}

fn prepare_alsa_pcm(preferred_period_frames: u32) -> Result<AlsaPrepared, AudioPlatformError> {
    let pcm = PCM::new("default", Direction::Playback, true).map_err(|err| {
        if err.errno().abs() == libc::ENOENT || err.errno().abs() == libc::ENODEV {
            AudioPlatformError::NoDefaultDevice
        } else {
            AudioPlatformError::StreamOpenFailed(err.to_string())
        }
    })?;

    let (spec, format, can_pause) = {
        let hwp = HwParams::any(&pcm)
            .map_err(|err| AudioPlatformError::StreamOpenFailed(err.to_string()))?;
        hwp.set_access(Access::RWInterleaved)
            .map_err(|err| AudioPlatformError::StreamOpenFailed(err.to_string()))?;
        let channels = hwp
            .set_channels_near(2)
            .map_err(|err| AudioPlatformError::StreamOpenFailed(err.to_string()))?;
        let channels_u16 =
            u16::try_from(channels).map_err(|_| AudioPlatformError::UnsupportedFormat {
                sample_rate: 48_000,
                channels: u16::MAX,
            })?;
        let sample_rate = hwp
            .set_rate_near(48_000, ValueOr::Nearest)
            .map_err(|err| AudioPlatformError::StreamOpenFailed(err.to_string()))?;
        let format = if hwp.set_format(Format::FloatLE).is_ok() {
            AlsaSampleFormat::Float32
        } else if hwp.set_format(Format::S16LE).is_ok() {
            AlsaSampleFormat::S16
        } else {
            return Err(AudioPlatformError::UnsupportedFormat {
                sample_rate,
                channels: channels_u16,
            });
        };
        let requested_period = preferred_period_frames.clamp(32, 2048) as Frames;
        let period = hwp
            .set_period_size_near(requested_period, ValueOr::Nearest)
            .map_err(|err| AudioPlatformError::StreamOpenFailed(err.to_string()))?;
        let _ = hwp.set_buffer_size_near(period.saturating_mul(3));
        pcm.hw_params(&hwp)
            .map_err(|err| AudioPlatformError::StreamOpenFailed(err.to_string()))?;

        let current = pcm
            .hw_params_current()
            .map_err(|err| AudioPlatformError::StreamOpenFailed(err.to_string()))?;
        let actual_period = current
            .get_period_size()
            .map(|p| p.max(1) as u32)
            .unwrap_or_else(|_| period.max(1) as u32);
        let can_pause = current.can_pause();
        (
            StreamSpec {
                sample_rate,
                channels: channels_u16,
                period_frames: actual_period,
            },
            format,
            can_pause,
        )
    };

    {
        let swp = pcm
            .sw_params_current()
            .map_err(|err| AudioPlatformError::StreamOpenFailed(err.to_string()))?;
        let _ = swp.set_avail_min(spec.period_frames as Frames);
        let _ = swp.set_start_threshold(spec.period_frames as Frames);
        pcm.sw_params(&swp)
            .map_err(|err| AudioPlatformError::StreamOpenFailed(err.to_string()))?;
    }

    Ok(AlsaPrepared {
        pcm,
        spec,
        format,
        can_pause,
    })
}

fn is_alsa_fatal_errno(errno: c_int) -> bool {
    let code = errno.abs();
    code == libc::ENODEV || code == libc::ESTRPIPE || code == libc::EIO
}

fn write_alsa_frames(
    pcm: &PCM,
    spec: StreamSpec,
    format: AlsaSampleFormat,
    stereo_scratch: &mut [f32],
    out_f32: &mut [f32],
    out_i16: &mut [i16],
    render: &mut RenderCallback,
) -> Result<(), alsa::Error> {
    let avail = match pcm.avail_update() {
        Ok(frames) => frames.max(0) as usize,
        Err(err) => {
            if err.errno().abs() == libc::EPIPE {
                pcm.prepare()?;
                spec.period_frames as usize
            } else {
                return Err(err);
            }
        }
    };
    let max_period = spec.period_frames as usize;
    let frames = avail.min(max_period);
    if frames == 0 {
        return Ok(());
    }

    let ch = usize::from(spec.channels);
    let stereo_len = frames * 2;
    let out_len = frames * ch;
    let status = if spec.channels == 2 && format == AlsaSampleFormat::Float32 {
        render(&mut out_f32[..stereo_len], spec)
    } else {
        render(&mut stereo_scratch[..stereo_len], spec)
    };

    if status == RenderStatus::Silent {
        match format {
            AlsaSampleFormat::Float32 => {
                out_f32[..out_len].fill(0.0);
            }
            AlsaSampleFormat::S16 => {
                out_i16[..out_len].fill(0);
            }
        }
    } else {
        match format {
            AlsaSampleFormat::Float32 => {
                if spec.channels != 2 {
                    downmix_or_expand_stereo(
                        &stereo_scratch[..stereo_len],
                        &mut out_f32[..out_len],
                        spec.channels,
                    );
                }
            }
            AlsaSampleFormat::S16 => {
                if spec.channels == 2 {
                    for (dst, &src) in out_i16[..out_len]
                        .iter_mut()
                        .zip(&stereo_scratch[..stereo_len])
                    {
                        *dst = (src.clamp(-1.0, 1.0) * 32767.0) as i16;
                    }
                } else {
                    downmix_or_expand_stereo(
                        &stereo_scratch[..stereo_len],
                        &mut out_f32[..out_len],
                        spec.channels,
                    );
                    for (dst, &src) in out_i16[..out_len].iter_mut().zip(&out_f32[..out_len]) {
                        *dst = (src.clamp(-1.0, 1.0) * 32767.0) as i16;
                    }
                }
            }
        }
    }

    let write_res = match format {
        AlsaSampleFormat::Float32 => {
            let io = pcm.io_f32()?;
            io.writei(&out_f32[..out_len])
        }
        AlsaSampleFormat::S16 => {
            let io = pcm.io_i16()?;
            io.writei(&out_i16[..out_len])
        }
    };
    match write_res {
        Ok(_) => Ok(()),
        Err(err) if err.errno().abs() == libc::EPIPE => {
            pcm.prepare()?;
            Ok(())
        }
        Err(err) if err.errno().abs() == libc::EAGAIN => Ok(()),
        Err(err) => Err(err),
    }
}

fn run_alsa_worker(
    preferred_period_frames: u32,
    mut render: RenderCallback,
    on_event: Arc<DeviceEventCallback>,
    control: Arc<AlsaControl>,
    init_tx: mpsc::SyncSender<Result<StreamSpec, AudioPlatformError>>,
) {
    let prepared = match prepare_alsa_pcm(preferred_period_frames) {
        Ok(p) => p,
        Err(err) => {
            let _ = init_tx.send(Err(err));
            return;
        }
    };

    let spec = prepared.spec;
    let period = spec.period_frames as usize;
    let ch = usize::from(spec.channels);
    let mut stereo_scratch = vec![0.0f32; period * 2];
    let mut out_f32 = vec![0.0f32; period * ch];
    let mut out_i16 = if prepared.format == AlsaSampleFormat::S16 {
        vec![0i16; period * ch]
    } else {
        Vec::new()
    };

    let pcm_fds_count = prepared.pcm.count();
    let mut pollfds = vec![
        pollfd {
            fd: -1,
            events: 0,
            revents: 0,
        };
        pcm_fds_count + 1
    ];

    if init_tx.send(Ok(spec)).is_err() {
        return;
    }

    let mut applied_running = false;

    loop {
        let should_exit = {
            let mut guard = control.state.lock();
            if guard.shutdown {
                true
            } else if guard.target_running != applied_running {
                if guard.target_running {
                    let start_res = (|| -> Result<(), alsa::Error> {
                        if prepared.can_pause && prepared.pcm.state() == State::Paused {
                            prepared.pcm.pause(false)?;
                        } else {
                            let state = prepared.pcm.state();
                            if state == State::Suspended {
                                prepared.pcm.resume()?;
                            }
                            if matches!(
                                prepared.pcm.state(),
                                State::Setup | State::XRun | State::Open
                            ) {
                                prepared.pcm.prepare()?;
                            }
                        }
                        write_alsa_frames(
                            &prepared.pcm,
                            spec,
                            prepared.format,
                            &mut stereo_scratch,
                            &mut out_f32,
                            &mut out_i16,
                            &mut render,
                        )
                    })();
                    match start_res {
                        Ok(()) => {
                            applied_running = true;
                            guard.applied_running = true;
                            control.running_flag.store(true, Ordering::Release);
                            guard.ack_seq = guard.seq;
                            control.condvar.notify_all();
                            false
                        }
                        Err(err) if is_alsa_fatal_errno(err.errno()) => {
                            guard.invalidated = true;
                            guard.applied_running = false;
                            control.running_flag.store(false, Ordering::Release);
                            guard.ack_seq = guard.seq;
                            control.condvar.notify_all();
                            drop(guard);
                            (on_event)(OutputDeviceEvent::StreamInvalidated);
                            return;
                        }
                        Err(err) => {
                            guard.target_running = false;
                            guard.last_error =
                                Some(AudioPlatformError::StreamStartFailed(err.to_string()));
                            guard.ack_seq = guard.seq;
                            control.condvar.notify_all();
                            false
                        }
                    }
                } else {
                    let stop_res = if prepared.can_pause {
                        prepared.pcm.pause(true)
                    } else {
                        prepared.pcm.drop()
                    };
                    match stop_res {
                        Ok(()) => {
                            applied_running = false;
                            guard.applied_running = false;
                            control.running_flag.store(false, Ordering::Release);
                            guard.ack_seq = guard.seq;
                            control.condvar.notify_all();
                            false
                        }
                        Err(err) if is_alsa_fatal_errno(err.errno()) => {
                            guard.invalidated = true;
                            guard.applied_running = false;
                            control.running_flag.store(false, Ordering::Release);
                            guard.ack_seq = guard.seq;
                            control.condvar.notify_all();
                            drop(guard);
                            (on_event)(OutputDeviceEvent::StreamInvalidated);
                            return;
                        }
                        Err(err) => {
                            guard.last_error =
                                Some(AudioPlatformError::StreamStopFailed(err.to_string()));
                            guard.ack_seq = guard.seq;
                            control.condvar.notify_all();
                            false
                        }
                    }
                }
            } else {
                if guard.ack_seq < guard.seq {
                    guard.ack_seq = guard.seq;
                    control.condvar.notify_all();
                }
                false
            }
        };

        if should_exit {
            break;
        }

        if !applied_running {
            pollfds[0] = pollfd {
                fd: control.wake_fd.0,
                events: libc::POLLIN,
                revents: 0,
            };
            let _ = unsafe { libc::poll(pollfds.as_mut_ptr(), 1, -1) };
            control.wake_fd.drain();
            continue;
        }

        let filled = match prepared.pcm.fill(&mut pollfds[..pcm_fds_count]) {
            Ok(n) => n,
            Err(err) => {
                if is_alsa_fatal_errno(err.errno()) {
                    let mut guard = control.state.lock();
                    guard.invalidated = true;
                    guard.applied_running = false;
                    control.running_flag.store(false, Ordering::Release);
                    control.condvar.notify_all();
                    drop(guard);
                    (on_event)(OutputDeviceEvent::StreamInvalidated);
                    break;
                }
                continue;
            }
        };
        pollfds[filled] = pollfd {
            fd: control.wake_fd.0,
            events: libc::POLLIN,
            revents: 0,
        };
        let total_fds = (filled + 1) as libc::nfds_t;
        let rc = unsafe { libc::poll(pollfds.as_mut_ptr(), total_fds, 2000) };
        if rc < 0 {
            let err = std::io::Error::last_os_error();
            if err.raw_os_error() == Some(libc::EINTR) {
                continue;
            }
            break;
        }
        if pollfds[filled].revents & libc::POLLIN != 0 {
            control.wake_fd.drain();
            continue;
        }
        if let Err(err) = write_alsa_frames(
            &prepared.pcm,
            spec,
            prepared.format,
            &mut stereo_scratch,
            &mut out_f32,
            &mut out_i16,
            &mut render,
        ) && is_alsa_fatal_errno(err.errno())
        {
            let mut guard = control.state.lock();
            guard.invalidated = true;
            guard.applied_running = false;
            control.running_flag.store(false, Ordering::Release);
            control.condvar.notify_all();
            drop(guard);
            (on_event)(OutputDeviceEvent::StreamInvalidated);
            break;
        }
    }

    control.running_flag.store(false, Ordering::Release);
    if applied_running {
        let _ = prepared.pcm.drop();
    }
    let mut guard = control.state.lock();
    guard.applied_running = false;
    control.condvar.notify_all();
}

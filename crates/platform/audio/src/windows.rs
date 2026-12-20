use std::{
    ffi::c_void,
    ptr::NonNull,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
};

use parking_lot::{Condvar, Mutex};
use windows::{
    Win32::{
        Foundation::{
            CloseHandle, ERROR_NOT_FOUND, HANDLE, PROPERTYKEY, RPC_E_CHANGED_MODE, S_FALSE, S_OK,
            WAIT_EVENT, WAIT_OBJECT_0, WAIT_TIMEOUT,
        },
        Media::{
            Audio::{
                AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_E_DEVICE_INVALIDATED, AUDCLNT_SHAREMODE_SHARED,
                AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM, AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
                AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, DEVICE_STATE, EDataFlow, ERole,
                IAudioClient3, IAudioRenderClient, IMMDeviceEnumerator, IMMNotificationClient,
                IMMNotificationClient_Impl, IMMNotificationClient_Vtbl, MMDeviceEnumerator,
                WAVEFORMATEX, WAVEFORMATEXTENSIBLE, WAVEFORMATEXTENSIBLE_0, eConsole, eRender,
            },
            Multimedia::{KSDATAFORMAT_SUBTYPE_IEEE_FLOAT, WAVE_FORMAT_IEEE_FLOAT},
        },
        System::{
            Com::{
                CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
                CoUninitialize,
            },
            Threading::{
                AvRevertMmThreadCharacteristics, AvSetMmThreadCharacteristicsW, CreateEventW,
                INFINITE, SetEvent, WaitForMultipleObjects, WaitForSingleObject,
            },
        },
    },
    core::{
        ComObject, ComObjectInner, ComObjectInterface, Error as WinError, GUID, HRESULT,
        IInspectable, IInspectable_Vtbl, IUnknown, IUnknownImpl, Interface, InterfaceRef, PCWSTR,
        imp::{E_NOINTERFACE, E_POINTER, IAgileObject, IMarshal, WeakRefCount, marshaler},
        w,
    },
};

use crate::{
    api::{
        AudioOutputBackend, AudioOutputStream, DeviceEventCallback, OutputDeviceEvent,
        RenderCallback, RenderStatus, StreamSpec,
    },
    error::AudioPlatformError,
    negotiate::{clamp_wasapi_period, downmix_or_expand_stereo},
};

const WAVE_FORMAT_EXTENSIBLE_TAG: u16 = 0xFFFE;

#[derive(Clone, Copy, Debug, Default)]
pub struct WasapiBackend;

impl WasapiBackend {
    pub fn new() -> Self {
        Self
    }
}

impl AudioOutputBackend for WasapiBackend {
    fn name(&self) -> &'static str {
        "wasapi-iaudioclient3"
    }

    fn open_default_stream(
        &self,
        preferred_period_frames: u32,
        render: RenderCallback,
        on_event: DeviceEventCallback,
    ) -> Result<Box<dyn AudioOutputStream>, AudioPlatformError> {
        let wake_event = Arc::new(SendEvent::new()?);
        let control = Arc::new(WasapiControl {
            running_flag: AtomicBool::new(false),
            wake_event: Arc::clone(&wake_event),
            state: Mutex::new(StreamCommandState {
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
        let join_handle = thread::Builder::new()
            .name("kytrix-audio-wasapi".to_owned())
            .spawn(move || {
                run_wasapi_worker(
                    preferred_period_frames,
                    render,
                    Arc::new(on_event),
                    worker_control,
                    init_tx,
                );
            })
            .map_err(|err| AudioPlatformError::StreamOpenFailed(err.to_string()))?;

        match init_rx.recv() {
            Ok(Ok(spec)) => Ok(Box::new(WasapiStream {
                spec,
                control,
                thread: Some(join_handle),
            })),
            Ok(Err(err)) => {
                let _ = join_handle.join();
                Err(err)
            }
            Err(_) => {
                let _ = join_handle.join();
                Err(AudioPlatformError::StreamOpenFailed(
                    "wasapi worker terminated during initialization".to_owned(),
                ))
            }
        }
    }
}

struct SendEvent(HANDLE);

unsafe impl Send for SendEvent {}
unsafe impl Sync for SendEvent {}

impl SendEvent {
    fn new() -> Result<Self, AudioPlatformError> {
        let handle = unsafe { CreateEventW(None, false, false, None) }
            .map_err(|err| AudioPlatformError::StreamOpenFailed(err.to_string()))?;
        Ok(Self(handle))
    }

    fn signal(&self) {
        unsafe {
            let _ = SetEvent(self.0);
        }
    }
}

impl Drop for SendEvent {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

struct StreamCommandState {
    target_running: bool,
    applied_running: bool,
    seq: u64,
    ack_seq: u64,
    last_error: Option<AudioPlatformError>,
    shutdown: bool,
    invalidated: bool,
}

struct WasapiControl {
    running_flag: AtomicBool,
    wake_event: Arc<SendEvent>,
    state: Mutex<StreamCommandState>,
    condvar: Condvar,
}

struct WasapiStream {
    spec: StreamSpec,
    control: Arc<WasapiControl>,
    thread: Option<JoinHandle<()>>,
}

impl AudioOutputStream for WasapiStream {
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
                "stream shut down".to_owned(),
            ));
        }
        if guard.applied_running {
            return Ok(());
        }
        guard.target_running = true;
        guard.last_error = None;
        guard.seq = guard.seq.wrapping_add(1);
        let my_seq = guard.seq;
        self.control.wake_event.signal();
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
        self.control.wake_event.signal();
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

impl Drop for WasapiStream {
    fn drop(&mut self) {
        {
            let mut guard = self.control.state.lock();
            guard.shutdown = true;
            guard.target_running = false;
            self.control.wake_event.signal();
            self.control.condvar.notify_all();
        }
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

struct ComGuard {
    should_uninitialize: bool,
}

impl ComGuard {
    fn init_multithreaded() -> Result<Self, AudioPlatformError> {
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        if hr == S_OK || hr == S_FALSE {
            Ok(Self {
                should_uninitialize: true,
            })
        } else if hr == RPC_E_CHANGED_MODE {
            Ok(Self {
                should_uninitialize: false,
            })
        } else {
            Err(AudioPlatformError::StreamOpenFailed(
                WinError::from_hresult(hr).to_string(),
            ))
        }
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.should_uninitialize {
            unsafe {
                CoUninitialize();
            }
        }
    }
}

struct MmcssGuard(Option<HANDLE>);

impl MmcssGuard {
    fn enter_pro_audio() -> Self {
        let mut task_index = 0u32;
        match unsafe { AvSetMmThreadCharacteristicsW(w!("Pro Audio"), &mut task_index) } {
            Ok(handle) => Self(Some(handle)),
            Err(err) => {
                log::warn!("AvSetMmThreadCharacteristicsW failed: {err}");
                Self(None)
            }
        }
    }
}

impl Drop for MmcssGuard {
    fn drop(&mut self) {
        if let Some(handle) = self.0.take() {
            unsafe {
                let _ = AvRevertMmThreadCharacteristics(handle);
            }
        }
    }
}

struct CoTaskMemGuard(*mut WAVEFORMATEX);

impl Drop for CoTaskMemGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                CoTaskMemFree(Some(self.0.cast::<c_void>()));
            }
        }
    }
}

struct NotificationGuard {
    enumerator: IMMDeviceEnumerator,
    client: IMMNotificationClient,
}

impl Drop for NotificationGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = self
                .enumerator
                .UnregisterEndpointNotificationCallback(&self.client);
        }
    }
}

struct DeviceNotificationClient {
    on_event: Arc<DeviceEventCallback>,
}

#[repr(C)]
struct DeviceNotificationClientOuter {
    identity: &'static IInspectable_Vtbl,
    vtbl: &'static IMMNotificationClient_Vtbl,
    count: WeakRefCount,
    this: DeviceNotificationClient,
}

impl DeviceNotificationClientOuter {
    const VTABLE_IDENTITY: IInspectable_Vtbl =
        IInspectable_Vtbl::new::<Self, IMMNotificationClient, 0>();
    const VTABLE_CLIENT: IMMNotificationClient_Vtbl = IMMNotificationClient_Vtbl::new::<Self, -1>();
}

impl ComObjectInner for DeviceNotificationClient {
    type Outer = DeviceNotificationClientOuter;

    fn into_object(self) -> ComObject<Self> {
        let boxed = Box::new(DeviceNotificationClientOuter {
            identity: &DeviceNotificationClientOuter::VTABLE_IDENTITY,
            vtbl: &DeviceNotificationClientOuter::VTABLE_CLIENT,
            count: WeakRefCount::new(),
            this: self,
        });
        unsafe { ComObject::from_raw(Box::into_non_null(boxed)) }
    }
}

impl IUnknownImpl for DeviceNotificationClientOuter {
    type Impl = DeviceNotificationClient;

    fn get_impl(&self) -> &Self::Impl {
        &self.this
    }

    fn get_impl_mut(&mut self) -> &mut Self::Impl {
        &mut self.this
    }

    fn into_inner(self) -> Self::Impl {
        self.this
    }

    unsafe fn QueryInterface(&self, iid: *const GUID, interface: *mut *mut c_void) -> HRESULT {
        if iid.is_null() || interface.is_null() {
            return E_POINTER;
        }
        let iid = unsafe { *iid };
        let interface_ptr: *const c_void = 'found: {
            if iid == <IUnknown as Interface>::IID
                || iid == <IInspectable as Interface>::IID
                || iid == <IAgileObject as Interface>::IID
            {
                break 'found (&raw const self.identity).cast::<c_void>();
            }
            if IMMNotificationClient_Vtbl::matches(&iid) {
                break 'found (&raw const self.vtbl).cast::<c_void>();
            }
            if iid == <IMarshal as Interface>::IID {
                return unsafe { marshaler(self.to_interface(), interface) };
            }
            let tear_off_ptr = unsafe {
                self.count
                    .query(&iid, (&raw const self.identity).cast::<c_void>().cast_mut())
            };
            if !tear_off_ptr.is_null() {
                unsafe {
                    *interface = tear_off_ptr;
                }
                return HRESULT(0);
            }
            unsafe {
                *interface = std::ptr::null_mut();
            }
            return E_NOINTERFACE;
        };
        unsafe {
            *interface = interface_ptr.cast_mut();
        }
        self.count.add_ref();
        HRESULT(0)
    }

    fn AddRef(&self) -> u32 {
        self.count.add_ref()
    }

    unsafe fn Release(self_: *mut Self) -> u32 {
        let remaining = unsafe { (*self_).count.release() };
        if remaining == 0 {
            unsafe {
                drop(Box::from_raw(self_));
            }
        }
        remaining
    }

    fn is_reference_count_one(&self) -> bool {
        self.count.is_one()
    }

    unsafe fn GetTrustLevel(&self, value: *mut i32) -> HRESULT {
        if value.is_null() {
            return E_POINTER;
        }
        unsafe {
            *value = 0;
        }
        HRESULT(0)
    }

    fn to_object(&self) -> ComObject<Self::Impl> {
        self.count.add_ref();
        unsafe { ComObject::from_raw(NonNull::new_unchecked((self as *const Self).cast_mut())) }
    }
}

impl ComObjectInterface<IUnknown> for DeviceNotificationClientOuter {
    fn as_interface_ref(&self) -> InterfaceRef<'_, IUnknown> {
        unsafe { std::mem::transmute(&self.identity) }
    }
}

impl ComObjectInterface<IMMNotificationClient> for DeviceNotificationClientOuter {
    fn as_interface_ref(&self) -> InterfaceRef<'_, IMMNotificationClient> {
        unsafe { std::mem::transmute(&self.vtbl) }
    }
}

impl From<DeviceNotificationClient> for IMMNotificationClient {
    fn from(this: DeviceNotificationClient) -> Self {
        ComObject::new(this).into_interface()
    }
}

impl IMMNotificationClient_Impl for DeviceNotificationClientOuter {
    fn OnDeviceStateChanged(
        &self,
        _pwstrdeviceid: &PCWSTR,
        _dwnewstate: DEVICE_STATE,
    ) -> windows::core::Result<()> {
        Ok(())
    }

    fn OnDeviceAdded(&self, _pwstrdeviceid: &PCWSTR) -> windows::core::Result<()> {
        Ok(())
    }

    fn OnDeviceRemoved(&self, _pwstrdeviceid: &PCWSTR) -> windows::core::Result<()> {
        Ok(())
    }

    fn OnDefaultDeviceChanged(
        &self,
        flow: EDataFlow,
        role: ERole,
        pwstrdefaultdeviceid: &PCWSTR,
    ) -> windows::core::Result<()> {
        if flow == eRender && role == eConsole {
            let _has_device_id = !pwstrdefaultdeviceid.is_null();
            (self.this.on_event)(OutputDeviceEvent::DefaultDeviceChanged);
        }
        Ok(())
    }

    fn OnPropertyValueChanged(
        &self,
        _pwstrdeviceid: &PCWSTR,
        _key: &PROPERTYKEY,
    ) -> windows::core::Result<()> {
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct MixFormatInfo {
    pub sample_rate: u32,
    pub channels: u16,
    pub is_f32: bool,
}

pub(crate) fn inspect_wave_format_values(
    tag: u16,
    channels: u16,
    sample_rate: u32,
    bits_per_sample: u16,
    cb_size: u16,
    extensible_subformat: Option<windows::core::GUID>,
) -> Result<MixFormatInfo, AudioPlatformError> {
    if sample_rate == 0 || channels == 0 {
        return Err(AudioPlatformError::UnsupportedFormat {
            sample_rate,
            channels,
        });
    }
    let is_f32 = if tag == WAVE_FORMAT_IEEE_FLOAT as u16 {
        bits_per_sample == 32
    } else if tag == WAVE_FORMAT_EXTENSIBLE_TAG && cb_size >= 22 {
        bits_per_sample == 32
            && extensible_subformat.is_some_and(|sub| sub == KSDATAFORMAT_SUBTYPE_IEEE_FLOAT)
    } else {
        false
    };
    Ok(MixFormatInfo {
        sample_rate,
        channels,
        is_f32,
    })
}

pub(crate) fn build_float_extensible_format(
    sample_rate: u32,
    channels: u16,
) -> WAVEFORMATEXTENSIBLE {
    let block_align = channels.saturating_mul(4);
    let avg_bytes = sample_rate.saturating_mul(u32::from(block_align));
    let channel_mask = match channels {
        1 => 0x4,
        2 => 0x3,
        _ => 0,
    };
    WAVEFORMATEXTENSIBLE {
        Format: WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_EXTENSIBLE_TAG,
            nChannels: channels,
            nSamplesPerSec: sample_rate,
            nAvgBytesPerSec: avg_bytes,
            nBlockAlign: block_align,
            wBitsPerSample: 32,
            cbSize: 22,
        },
        Samples: WAVEFORMATEXTENSIBLE_0 {
            wValidBitsPerSample: 32,
        },
        dwChannelMask: channel_mask,
        SubFormat: KSDATAFORMAT_SUBTYPE_IEEE_FLOAT,
    }
}

fn inspect_wave_format(mix_ptr: *const WAVEFORMATEX) -> Result<MixFormatInfo, AudioPlatformError> {
    if mix_ptr.is_null() {
        return Err(AudioPlatformError::UnsupportedFormat {
            sample_rate: 0,
            channels: 0,
        });
    }
    let wfx = unsafe { std::ptr::read_unaligned(mix_ptr) };
    let ext_subformat = if wfx.wFormatTag == WAVE_FORMAT_EXTENSIBLE_TAG && wfx.cbSize >= 22 {
        let ext = unsafe { std::ptr::read_unaligned(mix_ptr.cast::<WAVEFORMATEXTENSIBLE>()) };
        Some(ext.SubFormat)
    } else {
        None
    };
    inspect_wave_format_values(
        wfx.wFormatTag,
        wfx.nChannels,
        wfx.nSamplesPerSec,
        wfx.wBitsPerSample,
        wfx.cbSize,
        ext_subformat,
    )
}

fn map_device_lookup_error(err: WinError) -> AudioPlatformError {
    let not_found = HRESULT::from_win32(ERROR_NOT_FOUND.0);
    if err.code() == not_found {
        AudioPlatformError::NoDefaultDevice
    } else {
        AudioPlatformError::StreamOpenFailed(err.to_string())
    }
}

fn initialize_wasapi_client(
    audio_client: &IAudioClient3,
    mix_ptr: *const WAVEFORMATEX,
    mix_info: MixFormatInfo,
    preferred_period_frames: u32,
) -> Result<(), AudioPlatformError> {
    if mix_info.is_f32 {
        let mut default_period = 0u32;
        let mut fundamental_period = 0u32;
        let mut min_period = 0u32;
        let mut max_period = 0u32;
        let period_res = unsafe {
            audio_client.GetSharedModeEnginePeriod(
                mix_ptr,
                &mut default_period,
                &mut fundamental_period,
                &mut min_period,
                &mut max_period,
            )
        };
        if period_res.is_ok() {
            let period = clamp_wasapi_period(
                preferred_period_frames,
                min_period,
                max_period,
                fundamental_period,
                default_period,
            );
            let init3_res = unsafe {
                audio_client.InitializeSharedAudioStream(
                    AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
                    period,
                    mix_ptr,
                    None,
                )
            };
            if init3_res.is_ok() {
                return Ok(());
            }
        }
        unsafe {
            audio_client.Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
                0,
                0,
                mix_ptr,
                None,
            )
        }
        .map_err(|err| AudioPlatformError::StreamOpenFailed(err.to_string()))
    } else {
        let float_ext = build_float_extensible_format(mix_info.sample_rate, mix_info.channels);
        let float_ptr: *const WAVEFORMATEX = &float_ext.Format;
        let flags = AUDCLNT_STREAMFLAGS_EVENTCALLBACK
            | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
            | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
        unsafe { audio_client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 0, 0, float_ptr, None) }
            .map_err(|_| AudioPlatformError::UnsupportedFormat {
                sample_rate: mix_info.sample_rate,
                channels: mix_info.channels,
            })
    }
}

struct PreparedWasapi {
    _com: ComGuard,
    _mmcss: MmcssGuard,
    _notifications: NotificationGuard,
    _mix_guard: CoTaskMemGuard,
    audio_client: IAudioClient3,
    render_client: IAudioRenderClient,
    audio_event: SendEvent,
    spec: StreamSpec,
}

fn prepare_wasapi(
    preferred_period_frames: u32,
    on_event: Arc<DeviceEventCallback>,
) -> Result<PreparedWasapi, AudioPlatformError> {
    let com = ComGuard::init_multithreaded()?;
    let mmcss = MmcssGuard::enter_pro_audio();
    let enumerator: IMMDeviceEnumerator =
        unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
            .map_err(|err| AudioPlatformError::BackendUnavailable(err.to_string()))?;
    let client: IMMNotificationClient = DeviceNotificationClient {
        on_event: Arc::clone(&on_event),
    }
    .into();
    unsafe { enumerator.RegisterEndpointNotificationCallback(&client) }
        .map_err(|err| AudioPlatformError::StreamOpenFailed(err.to_string()))?;
    let notifications = NotificationGuard {
        enumerator: enumerator.clone(),
        client,
    };

    let device = unsafe { enumerator.GetDefaultAudioEndpoint(eRender, eConsole) }
        .map_err(map_device_lookup_error)?;
    let audio_client: IAudioClient3 = unsafe { device.Activate(CLSCTX_ALL, None) }
        .map_err(|err| AudioPlatformError::StreamOpenFailed(err.to_string()))?;
    let mix_ptr = unsafe { audio_client.GetMixFormat() }
        .map_err(|err| AudioPlatformError::StreamOpenFailed(err.to_string()))?;
    let mix_guard = CoTaskMemGuard(mix_ptr);
    let mix_info = inspect_wave_format(mix_ptr)?;

    initialize_wasapi_client(&audio_client, mix_ptr, mix_info, preferred_period_frames)?;

    let buffer_frames = unsafe { audio_client.GetBufferSize() }
        .map_err(|err| AudioPlatformError::StreamOpenFailed(err.to_string()))?;
    if buffer_frames == 0 {
        return Err(AudioPlatformError::StreamOpenFailed(
            "wasapi returned zero buffer size".to_owned(),
        ));
    }

    let audio_event = SendEvent::new()?;
    unsafe { audio_client.SetEventHandle(audio_event.0) }
        .map_err(|err| AudioPlatformError::StreamOpenFailed(err.to_string()))?;
    let render_client: IAudioRenderClient = unsafe { audio_client.GetService() }
        .map_err(|err| AudioPlatformError::StreamOpenFailed(err.to_string()))?;

    let spec = StreamSpec {
        sample_rate: mix_info.sample_rate,
        channels: mix_info.channels,
        period_frames: buffer_frames,
    };

    Ok(PreparedWasapi {
        _com: com,
        _mmcss: mmcss,
        _notifications: notifications,
        _mix_guard: mix_guard,
        audio_client,
        render_client,
        audio_event,
        spec,
    })
}

fn render_available_frames(
    audio_client: &IAudioClient3,
    render_client: &IAudioRenderClient,
    spec: StreamSpec,
    stereo_scratch: &mut [f32],
    render: &mut RenderCallback,
) -> Result<(), WinError> {
    let padding = unsafe { audio_client.GetCurrentPadding() }?;
    let avail = spec.period_frames.saturating_sub(padding);
    if avail == 0 {
        return Ok(());
    }
    let data_ptr = unsafe { render_client.GetBuffer(avail) }?;
    let frames_usize = avail as usize;
    if spec.channels == 2 {
        let out_slice =
            unsafe { std::slice::from_raw_parts_mut(data_ptr.cast::<f32>(), frames_usize * 2) };
        let status = render(out_slice, spec);
        let flags = if status == RenderStatus::Silent {
            AUDCLNT_BUFFERFLAGS_SILENT.0 as u32
        } else {
            0
        };
        unsafe { render_client.ReleaseBuffer(avail, flags) }
    } else {
        let stereo_len = frames_usize * 2;
        let scratch_slice = &mut stereo_scratch[..stereo_len];
        let status = render(scratch_slice, spec);
        if status == RenderStatus::Silent {
            unsafe { render_client.ReleaseBuffer(avail, AUDCLNT_BUFFERFLAGS_SILENT.0 as u32) }
        } else {
            let out_len = frames_usize * usize::from(spec.channels);
            let out_slice =
                unsafe { std::slice::from_raw_parts_mut(data_ptr.cast::<f32>(), out_len) };
            downmix_or_expand_stereo(scratch_slice, out_slice, spec.channels);
            unsafe { render_client.ReleaseBuffer(avail, 0) }
        }
    }
}

fn run_wasapi_worker(
    preferred_period_frames: u32,
    mut render: RenderCallback,
    on_event: Arc<DeviceEventCallback>,
    control: Arc<WasapiControl>,
    init_tx: mpsc::SyncSender<Result<StreamSpec, AudioPlatformError>>,
) {
    let prepared = match prepare_wasapi(preferred_period_frames, Arc::clone(&on_event)) {
        Ok(p) => p,
        Err(err) => {
            let _ = init_tx.send(Err(err));
            return;
        }
    };

    let spec = prepared.spec;
    let mut stereo_scratch = if spec.channels != 2 {
        vec![0.0f32; (spec.period_frames as usize) * 2]
    } else {
        Vec::new()
    };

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
                    let prefill_res = render_available_frames(
                        &prepared.audio_client,
                        &prepared.render_client,
                        spec,
                        &mut stereo_scratch,
                        &mut render,
                    );
                    let start_res =
                        prefill_res.and_then(|()| unsafe { prepared.audio_client.Start() });
                    match start_res {
                        Ok(()) => {
                            applied_running = true;
                            guard.applied_running = true;
                            control.running_flag.store(true, Ordering::Release);
                            guard.ack_seq = guard.seq;
                            control.condvar.notify_all();
                            false
                        }
                        Err(err) if err.code() == AUDCLNT_E_DEVICE_INVALIDATED => {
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
                    let stop_res = unsafe { prepared.audio_client.Stop() };
                    match stop_res {
                        Ok(()) => {
                            applied_running = false;
                            guard.applied_running = false;
                            control.running_flag.store(false, Ordering::Release);
                            guard.ack_seq = guard.seq;
                            control.condvar.notify_all();
                            false
                        }
                        Err(err) if err.code() == AUDCLNT_E_DEVICE_INVALIDATED => {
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
            let _ = unsafe { WaitForSingleObject(control.wake_event.0, INFINITE) };
            continue;
        }

        let handles = [control.wake_event.0, prepared.audio_event.0];
        let wait_res = unsafe { WaitForMultipleObjects(&handles, false, 2000) };
        if wait_res == WAIT_OBJECT_0 {
            continue;
        }
        if wait_res == WAIT_EVENT(WAIT_OBJECT_0.0 + 1) || wait_res == WAIT_TIMEOUT {
            match render_available_frames(
                &prepared.audio_client,
                &prepared.render_client,
                spec,
                &mut stereo_scratch,
                &mut render,
            ) {
                Ok(()) => {}
                Err(err) if err.code() == AUDCLNT_E_DEVICE_INVALIDATED => {
                    {
                        let mut guard = control.state.lock();
                        guard.invalidated = true;
                        guard.applied_running = false;
                        control.running_flag.store(false, Ordering::Release);
                        control.condvar.notify_all();
                    }
                    (on_event)(OutputDeviceEvent::StreamInvalidated);
                    break;
                }
                Err(err) => {
                    log::warn!("wasapi render loop error: {err}");
                    {
                        let mut guard = control.state.lock();
                        guard.invalidated = true;
                        guard.applied_running = false;
                        control.running_flag.store(false, Ordering::Release);
                        control.condvar.notify_all();
                    }
                    (on_event)(OutputDeviceEvent::StreamInvalidated);
                    break;
                }
            }
        } else {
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
        unsafe {
            let _ = prepared.audio_client.Stop();
        }
    }
    let mut guard = control.state.lock();
    guard.applied_running = false;
    control.condvar.notify_all();
}

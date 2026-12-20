use std::{
    cell::UnsafeCell,
    ffi::c_void,
    mem::size_of,
    ptr::{self, NonNull},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use objc2_audio_toolbox::{
    AURenderCallbackStruct, AudioComponentDescription, AudioComponentFindNext,
    AudioComponentInstanceDispose, AudioComponentInstanceNew, AudioOutputUnitStart,
    AudioOutputUnitStop, AudioUnit, AudioUnitGetProperty, AudioUnitInitialize,
    AudioUnitRenderActionFlags, AudioUnitSetProperty, AudioUnitUninitialize,
    kAudioOutputUnitProperty_CurrentDevice, kAudioUnitManufacturer_Apple,
    kAudioUnitProperty_MaximumFramesPerSlice, kAudioUnitProperty_SetRenderCallback,
    kAudioUnitProperty_StreamFormat, kAudioUnitScope_Global, kAudioUnitScope_Input,
    kAudioUnitSubType_HALOutput, kAudioUnitType_Output,
};
use objc2_core_audio::{
    AudioObjectAddPropertyListener, AudioObjectGetPropertyData, AudioObjectID,
    AudioObjectPropertyAddress, AudioObjectRemovePropertyListener, AudioObjectSetPropertyData,
    kAudioDevicePropertyBufferFrameSize, kAudioDevicePropertyBufferFrameSizeRange,
    kAudioDevicePropertyNominalSampleRate, kAudioHardwarePropertyDefaultOutputDevice,
    kAudioObjectPropertyElementMain, kAudioObjectPropertyScopeGlobal,
    kAudioObjectPropertyScopeOutput, kAudioObjectSystemObject, kAudioObjectUnknown,
};
use objc2_core_audio_types::{
    AudioBuffer, AudioBufferList, AudioStreamBasicDescription, AudioTimeStamp, AudioValueRange,
    kAudioFormatFlagIsFloat, kAudioFormatFlagIsPacked, kAudioFormatFlagsNativeEndian,
    kAudioFormatLinearPCM,
};

use crate::{
    api::{
        AudioOutputBackend, AudioOutputStream, DeviceEventCallback, OutputDeviceEvent,
        RenderCallback, RenderStatus, StreamSpec,
    },
    error::AudioPlatformError,
    negotiate::{clamp_coreaudio_buffer_frames, downmix_or_expand_stereo},
};

const DEFAULT_MAX_FRAMES_PER_SLICE: u32 = 4096;

#[derive(Clone, Copy, Debug, Default)]
pub struct CoreAudioBackend;

impl CoreAudioBackend {
    pub fn new() -> Self {
        Self
    }
}

impl AudioOutputBackend for CoreAudioBackend {
    fn name(&self) -> &'static str {
        "coreaudio-audiounit"
    }

    fn open_default_stream(
        &self,
        preferred_period_frames: u32,
        render: RenderCallback,
        on_event: DeviceEventCallback,
    ) -> Result<Box<dyn AudioOutputStream>, AudioPlatformError> {
        let device_id = query_default_output_device()?;
        let sample_rate = query_nominal_sample_rate(device_id)?;
        let period_frames = negotiate_buffer_frames(device_id, preferred_period_frames);

        let desc = AudioComponentDescription {
            componentType: kAudioUnitType_Output,
            componentSubType: kAudioUnitSubType_HALOutput,
            componentManufacturer: kAudioUnitManufacturer_Apple,
            componentFlags: 0,
            componentFlagsMask: 0,
        };
        let component = unsafe { AudioComponentFindNext(ptr::null_mut(), NonNull::from(&desc)) };
        if component.is_null() {
            return Err(AudioPlatformError::BackendUnavailable(
                "CoreAudio HAL output AudioComponent not found".to_owned(),
            ));
        }

        let mut unit: AudioUnit = ptr::null_mut();
        let new_status = unsafe { AudioComponentInstanceNew(component, NonNull::from(&mut unit)) };
        if new_status != 0 || unit.is_null() {
            return Err(AudioPlatformError::StreamOpenFailed(format!(
                "AudioComponentInstanceNew failed: OSStatus {new_status}"
            )));
        }

        let set_device_status = unsafe {
            AudioUnitSetProperty(
                unit,
                kAudioOutputUnitProperty_CurrentDevice,
                kAudioUnitScope_Global,
                0,
                (&raw const device_id).cast::<c_void>(),
                size_of::<AudioObjectID>() as u32,
            )
        };
        if set_device_status != 0 {
            unsafe {
                let _ = AudioComponentInstanceDispose(unit);
            }
            return Err(AudioPlatformError::StreamOpenFailed(format!(
                "AudioUnitSetProperty(CurrentDevice) failed: OSStatus {set_device_status}"
            )));
        }

        let asbd = AudioStreamBasicDescription {
            mSampleRate: f64::from(sample_rate),
            mFormatID: kAudioFormatLinearPCM,
            mFormatFlags: kAudioFormatFlagIsFloat
                | kAudioFormatFlagsNativeEndian
                | kAudioFormatFlagIsPacked,
            mBytesPerPacket: 8,
            mFramesPerPacket: 1,
            mBytesPerFrame: 8,
            mChannelsPerFrame: 2,
            mBitsPerChannel: 32,
            mReserved: 0,
        };
        let set_fmt_status = unsafe {
            AudioUnitSetProperty(
                unit,
                kAudioUnitProperty_StreamFormat,
                kAudioUnitScope_Input,
                0,
                (&raw const asbd).cast::<c_void>(),
                size_of::<AudioStreamBasicDescription>() as u32,
            )
        };
        if set_fmt_status != 0 {
            unsafe {
                let _ = AudioComponentInstanceDispose(unit);
            }
            return Err(AudioPlatformError::UnsupportedFormat {
                sample_rate,
                channels: 2,
            });
        }

        let max_frames = query_or_set_max_frames_per_slice(unit, period_frames);
        let spec = StreamSpec {
            sample_rate,
            channels: 2,
            period_frames,
        };

        let state = Box::new(CallbackState {
            render: UnsafeCell::new(render),
            on_event: Arc::new(on_event),
            spec,
            scratch: UnsafeCell::new(vec![0.0f32; (max_frames as usize) * 2]),
            running: AtomicBool::new(false),
        });
        let state_ptr = Box::into_raw(state);

        let cb_struct = AURenderCallbackStruct {
            inputProc: Some(render_callback_proc),
            inputProcRefCon: state_ptr.cast::<c_void>(),
        };
        let set_cb_status = unsafe {
            AudioUnitSetProperty(
                unit,
                kAudioUnitProperty_SetRenderCallback,
                kAudioUnitScope_Input,
                0,
                (&raw const cb_struct).cast::<c_void>(),
                size_of::<AURenderCallbackStruct>() as u32,
            )
        };
        if set_cb_status != 0 {
            unsafe {
                let _ = AudioComponentInstanceDispose(unit);
                drop(Box::from_raw(state_ptr));
            }
            return Err(AudioPlatformError::StreamOpenFailed(format!(
                "AudioUnitSetProperty(SetRenderCallback) failed: OSStatus {set_cb_status}"
            )));
        }

        let init_status = unsafe { AudioUnitInitialize(unit) };
        if init_status != 0 {
            unsafe {
                let _ = AudioComponentInstanceDispose(unit);
                drop(Box::from_raw(state_ptr));
            }
            return Err(AudioPlatformError::StreamOpenFailed(format!(
                "AudioUnitInitialize failed: OSStatus {init_status}"
            )));
        }

        let default_dev_addr = AudioObjectPropertyAddress {
            mSelector: kAudioHardwarePropertyDefaultOutputDevice,
            mScope: kAudioObjectPropertyScopeGlobal,
            mElement: kAudioObjectPropertyElementMain,
        };
        let sample_rate_addr = AudioObjectPropertyAddress {
            mSelector: kAudioDevicePropertyNominalSampleRate,
            mScope: kAudioObjectPropertyScopeOutput,
            mElement: kAudioObjectPropertyElementMain,
        };

        let system_obj = kAudioObjectSystemObject as AudioObjectID;
        let default_listener_added = unsafe {
            AudioObjectAddPropertyListener(
                system_obj,
                NonNull::from(&default_dev_addr),
                Some(property_listener_proc),
                state_ptr.cast::<c_void>(),
            )
        } == 0;

        let rate_listener_added = unsafe {
            AudioObjectAddPropertyListener(
                device_id,
                NonNull::from(&sample_rate_addr),
                Some(property_listener_proc),
                state_ptr.cast::<c_void>(),
            )
        } == 0;

        Ok(Box::new(CoreAudioStream {
            unit,
            device_id,
            spec,
            state_ptr,
            default_listener_added,
            rate_listener_added,
        }))
    }
}

struct CallbackState {
    render: UnsafeCell<RenderCallback>,
    on_event: Arc<DeviceEventCallback>,
    spec: StreamSpec,
    scratch: UnsafeCell<Vec<f32>>,
    running: AtomicBool,
}

struct CoreAudioStream {
    unit: AudioUnit,
    device_id: AudioObjectID,
    spec: StreamSpec,
    state_ptr: *mut CallbackState,
    default_listener_added: bool,
    rate_listener_added: bool,
}

unsafe impl Send for CoreAudioStream {}

impl AudioOutputStream for CoreAudioStream {
    fn spec(&self) -> StreamSpec {
        self.spec
    }

    fn start(&mut self) -> Result<(), AudioPlatformError> {
        let state = unsafe { &*self.state_ptr };
        if state.running.load(Ordering::Acquire) {
            return Ok(());
        }
        state.running.store(true, Ordering::Release);
        let status = unsafe { AudioOutputUnitStart(self.unit) };
        if status != 0 {
            state.running.store(false, Ordering::Release);
            return Err(AudioPlatformError::StreamStartFailed(format!(
                "AudioOutputUnitStart failed: OSStatus {status}"
            )));
        }
        Ok(())
    }

    fn stop(&mut self) -> Result<(), AudioPlatformError> {
        let state = unsafe { &*self.state_ptr };
        if !state.running.load(Ordering::Acquire) {
            return Ok(());
        }
        state.running.store(false, Ordering::Release);
        let status = unsafe { AudioOutputUnitStop(self.unit) };
        if status != 0 {
            return Err(AudioPlatformError::StreamStopFailed(format!(
                "AudioOutputUnitStop failed: OSStatus {status}"
            )));
        }
        Ok(())
    }

    fn is_running(&self) -> bool {
        let state = unsafe { &*self.state_ptr };
        state.running.load(Ordering::Acquire)
    }
}

impl Drop for CoreAudioStream {
    fn drop(&mut self) {
        let state = unsafe { &*self.state_ptr };
        state.running.store(false, Ordering::Release);
        unsafe {
            let _ = AudioOutputUnitStop(self.unit);
            let _ = AudioUnitUninitialize(self.unit);
            let _ = AudioComponentInstanceDispose(self.unit);
        }
        if self.default_listener_added {
            let default_dev_addr = AudioObjectPropertyAddress {
                mSelector: kAudioHardwarePropertyDefaultOutputDevice,
                mScope: kAudioObjectPropertyScopeGlobal,
                mElement: kAudioObjectPropertyElementMain,
            };
            unsafe {
                let _ = AudioObjectRemovePropertyListener(
                    kAudioObjectSystemObject as AudioObjectID,
                    NonNull::from(&default_dev_addr),
                    Some(property_listener_proc),
                    self.state_ptr.cast::<c_void>(),
                );
            }
        }
        if self.rate_listener_added {
            let sample_rate_addr = AudioObjectPropertyAddress {
                mSelector: kAudioDevicePropertyNominalSampleRate,
                mScope: kAudioObjectPropertyScopeOutput,
                mElement: kAudioObjectPropertyElementMain,
            };
            unsafe {
                let _ = AudioObjectRemovePropertyListener(
                    self.device_id,
                    NonNull::from(&sample_rate_addr),
                    Some(property_listener_proc),
                    self.state_ptr.cast::<c_void>(),
                );
            }
        }
        unsafe {
            drop(Box::from_raw(self.state_ptr));
        }
    }
}

fn query_default_output_device() -> Result<AudioObjectID, AudioPlatformError> {
    let addr = AudioObjectPropertyAddress {
        mSelector: kAudioHardwarePropertyDefaultOutputDevice,
        mScope: kAudioObjectPropertyScopeGlobal,
        mElement: kAudioObjectPropertyElementMain,
    };
    let mut device_id: AudioObjectID = kAudioObjectUnknown;
    let mut size = size_of::<AudioObjectID>() as u32;
    let status = unsafe {
        AudioObjectGetPropertyData(
            kAudioObjectSystemObject as AudioObjectID,
            NonNull::from(&addr),
            0,
            ptr::null(),
            NonNull::from(&mut size),
            NonNull::from(&mut device_id).cast::<c_void>(),
        )
    };
    if status != 0 || device_id == kAudioObjectUnknown {
        return Err(AudioPlatformError::NoDefaultDevice);
    }
    Ok(device_id)
}

fn query_nominal_sample_rate(device_id: AudioObjectID) -> Result<u32, AudioPlatformError> {
    let addr = AudioObjectPropertyAddress {
        mSelector: kAudioDevicePropertyNominalSampleRate,
        mScope: kAudioObjectPropertyScopeOutput,
        mElement: kAudioObjectPropertyElementMain,
    };
    let mut rate = 0.0f64;
    let mut size = size_of::<f64>() as u32;
    let status = unsafe {
        AudioObjectGetPropertyData(
            device_id,
            NonNull::from(&addr),
            0,
            ptr::null(),
            NonNull::from(&mut size),
            NonNull::from(&mut rate).cast::<c_void>(),
        )
    };
    if status != 0 || !rate.is_finite() || rate <= 0.0 {
        return Err(AudioPlatformError::UnsupportedFormat {
            sample_rate: 0,
            channels: 2,
        });
    }
    Ok(rate.round() as u32)
}

fn negotiate_buffer_frames(device_id: AudioObjectID, preferred_period_frames: u32) -> u32 {
    let range_addr = AudioObjectPropertyAddress {
        mSelector: kAudioDevicePropertyBufferFrameSizeRange,
        mScope: kAudioObjectPropertyScopeOutput,
        mElement: kAudioObjectPropertyElementMain,
    };
    let mut range = AudioValueRange {
        mMinimum: 0.0,
        mMaximum: 0.0,
    };
    let mut range_size = size_of::<AudioValueRange>() as u32;
    let range_status = unsafe {
        AudioObjectGetPropertyData(
            device_id,
            NonNull::from(&range_addr),
            0,
            ptr::null(),
            NonNull::from(&mut range_size),
            NonNull::from(&mut range).cast::<c_void>(),
        )
    };
    let target = if range_status == 0 && range.mMaximum >= range.mMinimum && range.mMaximum > 0.0 {
        clamp_coreaudio_buffer_frames(
            preferred_period_frames,
            range.mMinimum.round().max(1.0) as u32,
            range.mMaximum.round().max(1.0) as u32,
        )
    } else {
        preferred_period_frames.max(128)
    };

    let size_addr = AudioObjectPropertyAddress {
        mSelector: kAudioDevicePropertyBufferFrameSize,
        mScope: kAudioObjectPropertyScopeOutput,
        mElement: kAudioObjectPropertyElementMain,
    };
    let set_size_status = unsafe {
        AudioObjectSetPropertyData(
            device_id,
            NonNull::from(&size_addr),
            0,
            ptr::null(),
            size_of::<u32>() as u32,
            NonNull::from(&target).cast::<c_void>(),
        )
    };
    if set_size_status != 0 {
        log::debug!(
            "CoreAudio buffer frame size request {target} rejected: OSStatus {set_size_status}"
        );
    }

    let mut actual = target;
    let mut actual_size = size_of::<u32>() as u32;
    let get_status = unsafe {
        AudioObjectGetPropertyData(
            device_id,
            NonNull::from(&size_addr),
            0,
            ptr::null(),
            NonNull::from(&mut actual_size),
            NonNull::from(&mut actual).cast::<c_void>(),
        )
    };
    if get_status == 0 && actual > 0 {
        actual
    } else {
        target
    }
}

fn query_or_set_max_frames_per_slice(unit: AudioUnit, period_frames: u32) -> u32 {
    let target = period_frames.max(DEFAULT_MAX_FRAMES_PER_SLICE);
    let _ = unsafe {
        AudioUnitSetProperty(
            unit,
            kAudioUnitProperty_MaximumFramesPerSlice,
            kAudioUnitScope_Global,
            0,
            (&raw const target).cast::<c_void>(),
            size_of::<u32>() as u32,
        )
    };
    let mut actual = target;
    let mut size = size_of::<u32>() as u32;
    let status = unsafe {
        AudioUnitGetProperty(
            unit,
            kAudioUnitProperty_MaximumFramesPerSlice,
            kAudioUnitScope_Global,
            0,
            NonNull::from(&mut actual).cast::<c_void>(),
            NonNull::from(&mut size),
        )
    };
    if status == 0 && actual > 0 {
        actual
    } else {
        target
    }
}

fn zero_audio_buffers(buffers: &mut [AudioBuffer]) {
    for buf in buffers {
        if !buf.mData.is_null() && buf.mDataByteSize > 0 {
            let len = buf.mDataByteSize as usize / size_of::<f32>();
            let slice = unsafe { std::slice::from_raw_parts_mut(buf.mData.cast::<f32>(), len) };
            slice.fill(0.0);
        }
    }
}

unsafe extern "C-unwind" fn render_callback_proc(
    in_ref_con: NonNull<c_void>,
    mut io_action_flags: NonNull<AudioUnitRenderActionFlags>,
    _in_time_stamp: NonNull<AudioTimeStamp>,
    _in_bus_number: u32,
    in_number_frames: u32,
    io_data: *mut AudioBufferList,
) -> i32 {
    if io_data.is_null() {
        return 0;
    }
    let state = unsafe { &*in_ref_con.cast::<CallbackState>().as_ptr() };
    let abl = unsafe { &mut *io_data };
    let buffers = unsafe {
        std::slice::from_raw_parts_mut(abl.mBuffers.as_mut_ptr(), abl.mNumberBuffers as usize)
    };
    if !state.running.load(Ordering::Acquire) {
        zero_audio_buffers(buffers);
        unsafe {
            *io_action_flags.as_mut() |=
                AudioUnitRenderActionFlags::UnitRenderAction_OutputIsSilence;
        }
        return 0;
    }

    let frames = in_number_frames as usize;
    if buffers.len() == 1
        && buffers[0].mNumberChannels == 2
        && !buffers[0].mData.is_null()
        && (buffers[0].mDataByteSize as usize) >= frames * 2 * size_of::<f32>()
    {
        let out =
            unsafe { std::slice::from_raw_parts_mut(buffers[0].mData.cast::<f32>(), frames * 2) };
        let render = unsafe { &mut *state.render.get() };
        let status = render(out, state.spec);
        if status == RenderStatus::Silent {
            out.fill(0.0);
            unsafe {
                *io_action_flags.as_mut() |=
                    AudioUnitRenderActionFlags::UnitRenderAction_OutputIsSilence;
            }
        }
        return 0;
    }

    let scratch = unsafe { &mut *state.scratch.get() };
    let max_scratch_frames = scratch.len() / 2;
    let render_frames = frames.min(max_scratch_frames);
    let render = unsafe { &mut *state.render.get() };
    let status = if render_frames > 0 {
        render(&mut scratch[..render_frames * 2], state.spec)
    } else {
        RenderStatus::Silent
    };

    if status == RenderStatus::Silent {
        zero_audio_buffers(buffers);
        unsafe {
            *io_action_flags.as_mut() |=
                AudioUnitRenderActionFlags::UnitRenderAction_OutputIsSilence;
        }
        return 0;
    }

    if buffers.len() == 1 && !buffers[0].mData.is_null() {
        let ch = u16::try_from(buffers[0].mNumberChannels).unwrap_or(2);
        let max_samples = buffers[0].mDataByteSize as usize / size_of::<f32>();
        let out =
            unsafe { std::slice::from_raw_parts_mut(buffers[0].mData.cast::<f32>(), max_samples) };
        downmix_or_expand_stereo(&scratch[..render_frames * 2], out, ch);
        let written = render_frames.saturating_mul(usize::from(ch)).min(out.len());
        out[written..].fill(0.0);
    } else {
        for (ch_idx, buf) in buffers.iter_mut().enumerate() {
            if buf.mData.is_null() || buf.mDataByteSize == 0 {
                continue;
            }
            let max_samples = buf.mDataByteSize as usize / size_of::<f32>();
            let out =
                unsafe { std::slice::from_raw_parts_mut(buf.mData.cast::<f32>(), max_samples) };
            let copy_frames = render_frames.min(out.len());
            if ch_idx < 2 {
                for i in 0..copy_frames {
                    out[i] = scratch[i * 2 + ch_idx];
                }
                out[copy_frames..].fill(0.0);
            } else {
                out.fill(0.0);
            }
        }
    }
    0
}

unsafe extern "C-unwind" fn property_listener_proc(
    _in_object_id: AudioObjectID,
    in_number_addresses: u32,
    in_addresses: NonNull<AudioObjectPropertyAddress>,
    in_client_data: *mut c_void,
) -> i32 {
    if in_client_data.is_null() {
        return 0;
    }
    let state = unsafe { &*in_client_data.cast::<CallbackState>() };
    let addrs =
        unsafe { std::slice::from_raw_parts(in_addresses.as_ptr(), in_number_addresses as usize) };
    for addr in addrs {
        if addr.mSelector == kAudioHardwarePropertyDefaultOutputDevice {
            (state.on_event)(OutputDeviceEvent::DefaultDeviceChanged);
        } else if addr.mSelector == kAudioDevicePropertyNominalSampleRate {
            (state.on_event)(OutputDeviceEvent::StreamInvalidated);
        }
    }
    0
}

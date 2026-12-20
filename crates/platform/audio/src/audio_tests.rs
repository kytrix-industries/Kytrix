use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};

use crate::{
    api::{
        AudioOutputBackend, AudioOutputStream, MemoryAudioBackend, NullAudioBackend,
        OutputDeviceEvent, RenderStatus, StreamSpec,
    },
    error::AudioPlatformError,
    native::NativeAudioBackend,
    negotiate::{
        build_spa_audio_raw_pod, clamp_coreaudio_buffer_frames, clamp_wasapi_period,
        downmix_or_expand_stereo, format_pipewire_latency_prop,
    },
};

fn assert_send<T: Send>() {}
fn assert_sync<T: Sync>() {}

#[test]
fn audio_platform_error_display_and_equality() {
    let errors = [
        (
            AudioPlatformError::NoDefaultDevice,
            "no default audio output device",
        ),
        (
            AudioPlatformError::DeviceInvalidated,
            "audio output device invalidated",
        ),
        (
            AudioPlatformError::UnsupportedFormat {
                sample_rate: 96_000,
                channels: 8,
            },
            "unsupported audio output format: 96000 Hz, 8 ch",
        ),
        (
            AudioPlatformError::StreamOpenFailed("open err".to_owned()),
            "failed to open audio output stream: open err",
        ),
        (
            AudioPlatformError::StreamStartFailed("start err".to_owned()),
            "failed to start audio output stream: start err",
        ),
        (
            AudioPlatformError::StreamStopFailed("stop err".to_owned()),
            "failed to stop audio output stream: stop err",
        ),
        (
            AudioPlatformError::BackendUnavailable("no pipewire".to_owned()),
            "audio backend unavailable: no pipewire",
        ),
    ];

    for (err, expected) in errors {
        assert_eq!(err.to_string(), expected);
        assert_eq!(err.clone(), err);
    }
}

#[test]
fn null_audio_backend_always_returns_no_default_device() {
    assert_send::<NullAudioBackend>();
    assert_sync::<NullAudioBackend>();
    assert_send::<Box<dyn AudioOutputStream>>();

    let backend = NullAudioBackend;
    assert_eq!(backend.name(), "null");
    let res =
        backend.open_default_stream(128, Box::new(|_, _| RenderStatus::Silent), Box::new(|_| {}));
    assert!(matches!(res, Err(AudioPlatformError::NoDefaultDevice)));
}

#[test]
fn memory_audio_backend_pause_resume_telemetry_and_events() {
    assert_send::<MemoryAudioBackend>();
    assert_sync::<MemoryAudioBackend>();

    let backend = MemoryAudioBackend::new();
    let controller = backend.controller();
    assert_eq!(backend.name(), "memory");
    assert_eq!(controller.open_count(), 0);

    let (idle_samples, idle_status) = controller.pump_frames(64);
    assert_eq!(idle_samples, vec![0.0; 128]);
    assert_eq!(idle_status, RenderStatus::Silent);

    controller.set_next_spec(StreamSpec {
        sample_rate: 44_100,
        channels: 2,
        period_frames: 0,
    });

    let emit_active = Arc::new(AtomicBool::new(true));
    let emit_active_cb = Arc::clone(&emit_active);
    let events = Arc::new(Mutex::new(Vec::new()));
    let events_cb = Arc::clone(&events);

    let mut stream = backend
        .open_default_stream(
            256,
            Box::new(move |buf, spec| {
                assert_eq!(spec.sample_rate, 44_100);
                assert_eq!(spec.channels, 2);
                assert_eq!(spec.period_frames, 256);
                if emit_active_cb.load(Ordering::Acquire) {
                    for (idx, sample) in buf.iter_mut().enumerate() {
                        *sample = (idx as f32) * 0.01;
                    }
                    RenderStatus::Active
                } else {
                    buf.fill(99.0);
                    RenderStatus::Silent
                }
            }),
            Box::new(move |ev| {
                events_cb.lock().expect("lock events").push(ev);
            }),
        )
        .expect("open memory stream");

    assert_eq!(controller.open_count(), 1);
    assert_eq!(
        stream.spec(),
        StreamSpec {
            sample_rate: 44_100,
            channels: 2,
            period_frames: 256,
        }
    );
    assert!(!stream.is_running());

    let (stopped_samples, stopped_status) = controller.pump_frames(4);
    assert_eq!(stopped_samples, vec![0.0; 8]);
    assert_eq!(stopped_status, RenderStatus::Silent);
    assert_eq!(controller.active_block_count(), 0);
    assert_eq!(controller.silent_block_count(), 0);

    stream.start().expect("start");
    stream.start().expect("idempotent start");
    assert!(stream.is_running());
    assert_eq!(controller.start_count(), 1);

    let (active_samples, active_status) = controller.pump_frames(4);
    assert_eq!(active_status, RenderStatus::Active);
    assert_eq!(active_samples.len(), 8);
    assert!((active_samples[3] - 0.03).abs() < 1e-6);
    assert_eq!(controller.active_block_count(), 1);

    emit_active.store(false, Ordering::Release);
    let (silent_samples, silent_status) = controller.pump_frames(4);
    assert_eq!(silent_status, RenderStatus::Silent);
    assert_eq!(silent_samples, vec![0.0; 8]);
    assert_eq!(controller.silent_block_count(), 1);

    stream.stop().expect("stop");
    stream.stop().expect("idempotent stop");
    assert!(!stream.is_running());
    assert_eq!(controller.stop_count(), 1);

    let (parked_samples, parked_status) = controller.pump_frames(4);
    assert_eq!(parked_samples, vec![0.0; 8]);
    assert_eq!(parked_status, RenderStatus::Silent);
    assert_eq!(controller.active_block_count(), 1);
    assert_eq!(controller.silent_block_count(), 1);

    stream.start().expect("resume");
    assert!(stream.is_running());
    assert_eq!(controller.start_count(), 2);

    controller.trigger_device_event(OutputDeviceEvent::DefaultDeviceChanged);
    controller.trigger_device_event(OutputDeviceEvent::StreamInvalidated);
    assert_eq!(
        *events.lock().expect("lock events"),
        vec![
            OutputDeviceEvent::DefaultDeviceChanged,
            OutputDeviceEvent::StreamInvalidated,
        ]
    );

    let backend_clone = backend.clone();
    let replacement = backend_clone
        .open_default_stream(
            128,
            Box::new(|buf, _| {
                buf.fill(0.25);
                RenderStatus::Active
            }),
            Box::new(|_| {}),
        )
        .expect("open replacement");
    drop(stream);
    let mut replacement = replacement;
    replacement.start().expect("start replacement");
    let (rep_samples, rep_status) = controller.pump_frames(2);
    assert_eq!(rep_status, RenderStatus::Active);
    assert_eq!(rep_samples, vec![0.25; 4]);

    controller.set_fail_open(true);
    let open_before = controller.open_count();
    let failed =
        backend.open_default_stream(128, Box::new(|_, _| RenderStatus::Silent), Box::new(|_| {}));
    assert!(matches!(failed, Err(AudioPlatformError::NoDefaultDevice)));
    assert_eq!(controller.open_count(), open_before);
}

#[test]
fn clamp_wasapi_period_cases() {
    assert_eq!(clamp_wasapi_period(128, 128, 480, 128, 480), 128);
    assert_eq!(clamp_wasapi_period(128, 48, 480, 48, 480), 144);
    assert_eq!(clamp_wasapi_period(64, 128, 480, 128, 480), 128);
    assert_eq!(clamp_wasapi_period(1000, 128, 480, 128, 480), 384);
    assert_eq!(clamp_wasapi_period(0, 48, 480, 48, 480), 480);
    assert_eq!(clamp_wasapi_period(150, 48, 480, 1, 480), 150);
    assert_eq!(clamp_wasapi_period(128, 0, 0, 0, 480), 480);
    assert_eq!(clamp_wasapi_period(128, 0, 0, 0, 0), 128);
}

#[test]
fn clamp_coreaudio_buffer_frames_cases() {
    assert_eq!(clamp_coreaudio_buffer_frames(128, 32, 1024), 128);
    assert_eq!(clamp_coreaudio_buffer_frames(16, 64, 1024), 64);
    assert_eq!(clamp_coreaudio_buffer_frames(4096, 64, 1024), 1024);
    assert_eq!(clamp_coreaudio_buffer_frames(128, 0, 0), 128);
}

#[test]
fn format_pipewire_latency_prop_cases() {
    assert_eq!(format_pipewire_latency_prop(128, 48_000), "128/48000");
    assert_eq!(format_pipewire_latency_prop(8, 48_000), "32/48000");
    assert_eq!(format_pipewire_latency_prop(8192, 96_000), "2048/96000");
    assert_eq!(format_pipewire_latency_prop(128, 0), "128/48000");
}

#[test]
fn build_spa_audio_raw_pod_layout_and_values() {
    let pod = build_spa_audio_raw_pod(44_100, 6);
    assert_eq!(pod.len(), 136);

    let word = |idx: usize| -> u32 {
        let start = idx * 4;
        u32::from_le_bytes(pod[start..start + 4].try_into().expect("4 bytes"))
    };

    assert_eq!(word(0), 128);
    assert_eq!(word(1), 15);
    assert_eq!(word(2), 0x0004_0003);
    assert_eq!(word(3), 3);

    assert_eq!(word(4), 1);
    assert_eq!(word(5), 0);
    assert_eq!(word(6), 4);
    assert_eq!(word(7), 3);
    assert_eq!(word(8), 1);
    assert_eq!(word(9), 0);

    assert_eq!(word(10), 2);
    assert_eq!(word(11), 0);
    assert_eq!(word(12), 4);
    assert_eq!(word(13), 3);
    assert_eq!(word(14), 1);
    assert_eq!(word(15), 0);

    assert_eq!(word(16), 0x0001_0001);
    assert_eq!(word(17), 0);
    assert_eq!(word(18), 4);
    assert_eq!(word(19), 3);
    assert_eq!(word(20), 0x0000_011b);
    assert_eq!(word(21), 0);

    assert_eq!(word(22), 0x0001_0003);
    assert_eq!(word(23), 0);
    assert_eq!(word(24), 4);
    assert_eq!(word(25), 4);
    assert_eq!(word(26), 44_100);
    assert_eq!(word(27), 0);

    assert_eq!(word(28), 0x0001_0004);
    assert_eq!(word(29), 0);
    assert_eq!(word(30), 4);
    assert_eq!(word(31), 4);
    assert_eq!(word(32), 6);
    assert_eq!(word(33), 0);
}

#[test]
fn downmix_or_expand_stereo_cases() {
    let stereo = [0.25f32, -0.75, 0.5, 0.5];

    let mut mono = [99.0f32; 2];
    downmix_or_expand_stereo(&stereo, &mut mono, 1);
    assert!((mono[0] - (-0.25)).abs() < 1e-6);
    assert!((mono[1] - 0.5).abs() < 1e-6);

    let mut copy = [0.0f32; 4];
    downmix_or_expand_stereo(&stereo, &mut copy, 2);
    assert_eq!(copy, stereo);

    let mut surround = [99.0f32; 12];
    downmix_or_expand_stereo(&stereo, &mut surround, 6);
    assert_eq!(
        surround,
        [
            0.25, -0.75, 0.0, 0.0, 0.0, 0.0, 0.5, 0.5, 0.0, 0.0, 0.0, 0.0
        ]
    );

    let mut zero_ch = [42.0f32; 2];
    downmix_or_expand_stereo(&stereo, &mut zero_ch, 0);
    assert_eq!(zero_ch, [42.0, 42.0]);

    let mut short = [0.0f32; 1];
    downmix_or_expand_stereo(&stereo, &mut short, 1);
    assert!((short[0] - (-0.25)).abs() < 1e-6);
}

#[test]
fn native_backend_reports_expected_platform_name() {
    let native = NativeAudioBackend::new();
    assert_send::<NativeAudioBackend>();
    assert_sync::<NativeAudioBackend>();
    #[cfg(target_os = "windows")]
    assert_eq!(native.name(), "wasapi-iaudioclient3");
    #[cfg(target_os = "macos")]
    assert_eq!(native.name(), "coreaudio-audiounit");
    #[cfg(target_os = "linux")]
    assert_eq!(native.name(), "linux-pipewire-alsa");
}

#[cfg(target_os = "windows")]
#[test]
fn wasapi_format_inspection_and_extensible_builder() {
    use windows::Win32::Media::Multimedia::{
        KSDATAFORMAT_SUBTYPE_IEEE_FLOAT, WAVE_FORMAT_IEEE_FLOAT,
    };

    use crate::windows::{
        MixFormatInfo, build_float_extensible_format, inspect_wave_format_values,
    };

    let direct = inspect_wave_format_values(WAVE_FORMAT_IEEE_FLOAT as u16, 2, 48_000, 32, 0, None)
        .expect("direct float");
    assert_eq!(
        direct,
        MixFormatInfo {
            sample_rate: 48_000,
            channels: 2,
            is_f32: true,
        }
    );

    let ext_float = inspect_wave_format_values(
        0xFFFE,
        6,
        48_000,
        32,
        22,
        Some(KSDATAFORMAT_SUBTYPE_IEEE_FLOAT),
    )
    .expect("ext float");
    assert!(ext_float.is_f32);

    let pcm16 = inspect_wave_format_values(1, 2, 44_100, 16, 0, None).expect("pcm16");
    assert!(!pcm16.is_f32);

    let invalid = inspect_wave_format_values(1, 0, 48_000, 16, 0, None);
    assert!(matches!(
        invalid,
        Err(AudioPlatformError::UnsupportedFormat {
            sample_rate: 48_000,
            channels: 0
        })
    ));

    let built = build_float_extensible_format(48_000, 2);
    let fmt = built.Format;
    let format_tag = fmt.wFormatTag;
    let channels = fmt.nChannels;
    let sample_rate = fmt.nSamplesPerSec;
    let bits_per_sample = fmt.wBitsPerSample;
    let block_align = fmt.nBlockAlign;
    let avg_bytes_per_sec = fmt.nAvgBytesPerSec;
    let cb_size = fmt.cbSize;
    let subformat = built.SubFormat;
    assert_eq!(format_tag, 0xFFFE);
    assert_eq!(channels, 2);
    assert_eq!(sample_rate, 48_000);
    assert_eq!(bits_per_sample, 32);
    assert_eq!(block_align, 8);
    assert_eq!(avg_bytes_per_sec, 384_000);
    assert_eq!(cb_size, 22);
    assert_eq!(subformat, KSDATAFORMAT_SUBTYPE_IEEE_FLOAT);
}

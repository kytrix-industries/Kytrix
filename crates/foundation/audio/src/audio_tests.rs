use std::{
    collections::BTreeSet,
    fs,
    path::Path,
    str::FromStr,
    sync::{Arc, atomic::AtomicUsize},
    time::{Duration, Instant},
};

use crossbeam_queue::ArrayQueue;
use fearless_simd::Level;
use platform_audio::{
    api::{MemoryAudioBackend, NullAudioBackend, OutputDeviceEvent, RenderStatus, StreamSpec},
    error::AudioPlatformError,
};
use proptest::prelude::*;
use smol_str::SmolStr;

use crate::{
    catalog::{
        BUILTIN_PRESETS, DEFAULT_PRESET, decode_bank_entries, decode_master_bank,
        prepare_bank_for_rate, preset_index, preset_index_by_str,
    },
    dsp::{
        MAX_RESAMPLED_FRAMES, SincResamplerLut, active_simd_level, mix_add_scaled_f32_with_level,
        resample_stereo_interleaved, soft_limit, soft_limit_slice_with_level,
        trim_leading_silence_in_place, volume_percent_to_gain,
    },
    error::AudioError,
    flac::{
        decode_flac_bytes, decode_flac_bytes_with_limit, parse_flac_stream_info,
        validate_track_spec,
    },
    hub::AudioHub,
    mixer::{MAX_VOICES, RtMixer, SharedGains},
    types::{AudioPolicyConfig, AudioPriority, CueRoute, PlayRequest, SoundCueId, SoundPresetId},
};

fn flac_crc8(data: &[u8]) -> u8 {
    let mut crc = 0u8;
    for &b in data {
        crc ^= b;
        for _ in 0..8 {
            if (crc & 0x80) != 0 {
                crc = (crc << 1) ^ 0x07;
            } else {
                crc <<= 1;
            }
        }
    }
    crc
}

fn flac_crc16(data: &[u8]) -> u16 {
    let mut crc = 0u16;
    for &b in data {
        crc ^= u16::from(b) << 8;
        for _ in 0..8 {
            if (crc & 0x8000) != 0 {
                crc = (crc << 1) ^ 0x8005;
            } else {
                crc <<= 1;
            }
        }
    }
    crc
}

fn encode_verbatim_flac(sample_rate: u32, channels: u8, bps: u8, frames: &[Vec<i32>]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(b"fLaC");

    let n_frames = frames.len() as u64;
    let block_size = frames.len().max(1) as u16;
    let mut si = [0u8; 34];
    si[0..2].copy_from_slice(&block_size.to_be_bytes());
    si[2..4].copy_from_slice(&block_size.to_be_bytes());
    let sr_ch_bps_samples = ((u64::from(sample_rate) & 0xFFFFF) << 44)
        | (u64::from((channels - 1) & 0x7) << 41)
        | (u64::from((bps - 1) & 0x1F) << 36)
        | (n_frames & 0xF_FFFF_FFFF);
    si[10..18].copy_from_slice(&sr_ch_bps_samples.to_be_bytes());

    out.push(0x80);
    out.extend_from_slice(&[0x00, 0x00, 34]);
    out.extend_from_slice(&si);

    if frames.is_empty() {
        return out;
    }

    let frame_start = out.len();
    out.push(0xFF);
    out.push(0xF8);

    let bs_code = 0x06u8;
    let sr_code = 0x00u8;
    out.push((bs_code << 4) | sr_code);

    let ch_assign = channels - 1;
    let bps_code = match bps {
        8 => 1,
        16 => 4,
        24 => 6,
        32 => 0,
        _ => panic!("unsupported test bps"),
    };
    out.push((ch_assign << 4) | (bps_code << 1));
    out.push(0x00);
    out.push((frames.len() - 1) as u8);
    let hdr_crc = flac_crc8(&out[frame_start..]);
    out.push(hdr_crc);

    let byte_width = usize::from(bps / 8);
    for ch in 0..usize::from(channels) {
        out.push(0x02);
        for frame in frames {
            let sample = frame[ch];
            let be = sample.to_be_bytes();
            out.extend_from_slice(&be[4 - byte_width..]);
        }
    }

    let frame_crc = flac_crc16(&out[frame_start..]);
    out.extend_from_slice(&frame_crc.to_be_bytes());
    out
}

fn wait_until(timeout: Duration, mut pred: impl FnMut() -> bool) -> bool {
    let start = Instant::now();
    while start.elapsed() < timeout {
        if pred() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    pred()
}

fn derive_expected_preset_fields(stem: &str) -> (String, String) {
    let bytes = stem.as_bytes();
    let mut words = Vec::new();
    let mut current = String::new();
    for (i, &b) in bytes.iter().enumerate() {
        if b == b'_' || b == b'-' || b == b' ' {
            if !current.is_empty() {
                words.push(std::mem::take(&mut current));
            }
            continue;
        }
        if !current.is_empty() {
            let prev = *current.as_bytes().last().unwrap();
            let next = bytes
                .get(i + 1)
                .copied()
                .filter(|&n| n != b'_' && n != b'-' && n != b' ');
            let split = ((prev.is_ascii_lowercase() || prev.is_ascii_digit())
                && b.is_ascii_uppercase())
                || (prev.is_ascii_uppercase()
                    && b.is_ascii_uppercase()
                    && next.is_some_and(|n| n.is_ascii_lowercase()));
            if split {
                words.push(std::mem::take(&mut current));
            }
        }
        current.push(b as char);
    }
    if !current.is_empty() {
        words.push(current);
    }
    let id = words
        .iter()
        .map(|w| w.to_ascii_lowercase())
        .collect::<Vec<_>>()
        .join("_");
    let display_name = words
        .iter()
        .map(|w| {
            if w.len() >= 2 && w.bytes().all(|b| b.is_ascii_uppercase()) {
                w.clone()
            } else {
                let mut chars = w.chars();
                let first = chars.next().unwrap().to_ascii_uppercase();
                let mut out = String::with_capacity(w.len());
                out.push(first);
                for ch in chars {
                    out.push(ch.to_ascii_lowercase());
                }
                out
            }
        })
        .collect::<Vec<_>>()
        .join(" ");
    (id, display_name)
}

#[test]
fn audio_error_display_and_equality() {
    let errs = [
        (
            AudioError::InvalidFlac("bad".to_owned()),
            "invalid flac stream: bad",
        ),
        (AudioError::EmptyAudio, "audio stream contains no samples"),
        (
            AudioError::InvalidSampleRate(0),
            "invalid audio sample rate: 0",
        ),
        (
            AudioError::InvalidChannelCount(0),
            "invalid audio channel count: 0",
        ),
        (
            AudioError::UnknownPreset(SmolStr::new_static("nope")),
            "unknown sound preset: nope",
        ),
        (
            AudioError::ControlThreadSpawn("os err".to_owned()),
            "failed to spawn audio control thread: os err",
        ),
        (
            AudioError::from(AudioPlatformError::NoDefaultDevice),
            "no default audio output device",
        ),
    ];
    for (err, expected) in errs {
        assert_eq!(err.to_string(), expected);
        assert_eq!(err.clone(), err);
    }
}

#[test]
fn types_and_catalog_bijection_with_assets_dir() {
    let assets_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets");
    let mut disk_entries = Vec::new();
    for entry in fs::read_dir(&assets_dir).expect("read audio assets dir") {
        let entry = entry.expect("dir entry");
        if !entry.file_type().expect("file type").is_file() {
            continue;
        }
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) == Some("flac") {
            let stem = path.file_stem().and_then(|s| s.to_str()).unwrap();
            disk_entries.push(derive_expected_preset_fields(stem));
        }
    }
    disk_entries.sort_by(|a, b| a.0.cmp(&b.0));

    assert!(!disk_entries.is_empty());
    assert_eq!(BUILTIN_PRESETS.len(), disk_entries.len());
    assert_eq!(SoundPresetId::ALL.len(), BUILTIN_PRESETS.len());
    assert_eq!(DEFAULT_PRESET, BUILTIN_PRESETS[0].id);

    assert!(AudioPriority::Low < AudioPriority::Normal);
    assert!(AudioPriority::Normal < AudioPriority::High);
    assert!(AudioPriority::High < AudioPriority::Critical);

    let cue = SoundCueId::new("test.cue");
    assert_eq!(cue.as_str(), "test.cue");

    let default_policy = AudioPolicyConfig::default();
    assert!(!default_policy.muted);
    assert_eq!(default_policy.master_volume, 100);
    assert_eq!(default_policy.alerts_volume, 100);
    assert!(default_policy.cue_overrides.is_empty());

    let mut seen_ids = BTreeSet::new();
    for (idx, (meta, (expected_id, expected_display))) in
        BUILTIN_PRESETS.iter().zip(disk_entries.iter()).enumerate()
    {
        assert_eq!(meta.id.as_str(), expected_id);
        assert_eq!(meta.display_name, expected_display);
        assert!(seen_ids.insert(meta.id.as_str()));
        if idx > 0 {
            assert!(BUILTIN_PRESETS[idx - 1].id.as_str() < meta.id.as_str());
        }
        assert_eq!(SoundPresetId::ALL[idx], meta.id);
        assert_eq!(preset_index(meta.id), Some(idx as u16));
        assert_eq!(preset_index_by_str(meta.id.as_str()), Some(idx as u16));
        assert_eq!(SoundPresetId::from_str(meta.id.as_str()), Ok(meta.id));
    }

    assert_eq!(preset_index(SoundPresetId::new("missing")), None);
    assert_eq!(preset_index_by_str("missing"), None);
    assert_eq!(
        SoundPresetId::from_str("missing"),
        Err(AudioError::UnknownPreset(SmolStr::new_static("missing")))
    );
}

#[test]
fn all_builtin_flac_assets_decode_cleanly_and_support_48k_zero_copy() {
    for meta in BUILTIN_PRESETS {
        let info = parse_flac_stream_info(meta.flac_bytes).expect("parse builtin stream info");
        assert_eq!(info.sample_rate, 48_000, "preset {}", meta.id.as_str());
        assert_eq!(info.channels, 2, "preset {}", meta.id.as_str());
        assert_eq!(info.bits_per_sample, 16, "preset {}", meta.id.as_str());
        assert!(info.total_frames > 0, "preset {}", meta.id.as_str());

        let pcm = decode_flac_bytes(meta.flac_bytes).expect("decode builtin flac");
        assert_eq!(pcm.sample_rate, 48_000, "preset {}", meta.id.as_str());
        assert_eq!(pcm.channels, 2, "preset {}", meta.id.as_str());
        assert!(!pcm.samples.is_empty(), "preset {}", meta.id.as_str());
        assert_eq!(pcm.samples.len() % 2, 0);
        for &s in &pcm.samples {
            assert!(s.is_finite());
            assert!((-1.0..=1.0).contains(&s));
        }
    }

    let master = decode_master_bank().expect("decode master bank");
    assert_eq!(master.len(), BUILTIN_PRESETS.len());
    assert!(!master.is_empty());
    assert!(master.clip(0).is_some());
    assert!(master.clip(BUILTIN_PRESETS.len()).is_none());

    let snap_48k = prepare_bank_for_rate(&master, 48_000);
    assert_eq!(snap_48k.sample_rate(), 48_000);
    assert_eq!(snap_48k.len(), BUILTIN_PRESETS.len());
    for i in 0..master.len() {
        let master_clip = master.clip(i).unwrap();
        let snap_clip = snap_48k.clip(i as u16).unwrap();
        assert_eq!(master_clip.samples.len(), snap_clip.len());
        assert!(std::ptr::eq(
            master_clip.samples.as_ptr(),
            snap_clip.as_ptr()
        ));
    }

    let snap_44k = prepare_bank_for_rate(&master, 44_100);
    assert_eq!(snap_44k.sample_rate(), 44_100);
    assert_eq!(snap_44k.len(), BUILTIN_PRESETS.len());
    assert!(!snap_44k.is_empty());
    assert!(snap_44k.clip(0).is_some());
    assert!(!std::ptr::eq(
        master.clip(0).unwrap().samples.as_ptr(),
        snap_44k.clip(0).unwrap().as_ptr()
    ));
    assert!(snap_44k.clip(99).is_none());

    let snap_zero = prepare_bank_for_rate(&master, 0);
    assert_eq!(snap_zero.sample_rate(), 48_000);
    assert!(std::ptr::eq(
        master.clip(0).unwrap().samples.as_ptr(),
        snap_zero.clip(0).unwrap().as_ptr()
    ));
}

#[test]
fn flac_decoder_and_stream_info_handle_bit_depths_channels_and_errors() {
    let mono_8 = encode_verbatim_flac(
        48_000,
        1,
        8,
        &[
            vec![64],
            vec![-64],
            vec![0],
            vec![0],
            vec![0],
            vec![0],
            vec![0],
            vec![0],
            vec![0],
            vec![0],
            vec![0],
            vec![0],
            vec![0],
            vec![0],
            vec![0],
            vec![0],
        ],
    );
    let info_mono = parse_flac_stream_info(&mono_8).expect("mono stream info");
    assert_eq!(info_mono.sample_rate, 48_000);
    assert_eq!(info_mono.channels, 1);
    assert_eq!(info_mono.bits_per_sample, 8);
    assert_eq!(info_mono.total_frames, 16);

    let decoded_8 = decode_flac_bytes(&mono_8).expect("decode 8-bit mono");
    assert_eq!(decoded_8.sample_rate, 48_000);
    assert_eq!(decoded_8.channels, 2);
    assert_eq!(decoded_8.source_channels, 1);
    assert_eq!(decoded_8.samples.len(), 32);
    assert!((decoded_8.samples[0] - decoded_8.samples[1]).abs() < 1e-6);
    assert!(decoded_8.samples[0] > 0.45);
    assert!(decoded_8.samples[2] < -0.45);

    let mut frames_16 = vec![vec![16_384, -16_384]; 16];
    frames_16[1] = vec![0, 0];
    let stereo_16 = encode_verbatim_flac(44_100, 2, 16, &frames_16);
    let decoded_16 = decode_flac_bytes(&stereo_16).expect("decode 16-bit stereo");
    assert_eq!(decoded_16.sample_rate, 44_100);
    assert_eq!(decoded_16.channels, 2);
    assert_eq!(decoded_16.source_channels, 2);
    assert!((decoded_16.samples[0] - 0.5).abs() < 1e-3);
    assert!((decoded_16.samples[1] + 0.5).abs() < 1e-3);

    let frames_24 = vec![vec![4_194_304, -4_194_304]; 16];
    let stereo_24 = encode_verbatim_flac(48_000, 2, 24, &frames_24);
    let decoded_24 = decode_flac_bytes(&stereo_24).expect("decode 24-bit stereo");
    assert!((decoded_24.samples[0] - 0.5).abs() < 1e-4);
    assert!((decoded_24.samples[1] + 0.5).abs() < 1e-4);

    let frames_32 = vec![vec![1_073_741_824, -1_073_741_824]; 16];
    let stereo_32 = encode_verbatim_flac(96_000, 2, 32, &frames_32);
    let decoded_32 = decode_flac_bytes(&stereo_32).expect("decode 32-bit stereo");
    assert_eq!(decoded_32.sample_rate, 96_000);
    assert!((decoded_32.samples[0] - 0.5).abs() < 1e-5);
    assert!((decoded_32.samples[1] + 0.5).abs() < 1e-5);

    let frames_quad = vec![vec![8_192, -8_192, 1_000, 2_000]; 16];
    let quad_16 = encode_verbatim_flac(48_000, 4, 16, &frames_quad);
    let info_quad = parse_flac_stream_info(&quad_16).expect("quad stream info");
    assert_eq!(info_quad.channels, 4);
    let decoded_quad = decode_flac_bytes(&quad_16).expect("decode 4-ch");
    assert_eq!(decoded_quad.channels, 2);
    assert_eq!(decoded_quad.source_channels, 4);
    assert_eq!(decoded_quad.samples.len(), 32);
    assert!((decoded_quad.samples[0] - 0.25).abs() < 1e-3);
    assert!((decoded_quad.samples[1] + 0.25).abs() < 1e-3);

    assert!(matches!(
        decode_flac_bytes_with_limit(&stereo_16, 8),
        Err(AudioError::InvalidFlac(_))
    ));
    assert_eq!(
        validate_track_spec(Some(48_000), usize::from(u16::MAX) + 1),
        Err(AudioError::InvalidChannelCount(u16::MAX))
    );

    assert!(matches!(
        parse_flac_stream_info(&stereo_16[..41]),
        Err(AudioError::InvalidFlac(_))
    ));
    let mut bad_magic = [0u8; 42];
    bad_magic[0..4].copy_from_slice(b"RIFF");
    assert!(matches!(
        parse_flac_stream_info(&bad_magic),
        Err(AudioError::InvalidFlac(_))
    ));
    let mut bad_block_type = stereo_16[..42].to_vec();
    bad_block_type[4] = 0x81;
    assert!(matches!(
        parse_flac_stream_info(&bad_block_type),
        Err(AudioError::InvalidFlac(_))
    ));
    let mut bad_block_len = stereo_16[..42].to_vec();
    bad_block_len[7] = 33;
    assert!(matches!(
        parse_flac_stream_info(&bad_block_len),
        Err(AudioError::InvalidFlac(_))
    ));
    let zero_sr = encode_verbatim_flac(0, 2, 16, &[]);
    assert!(matches!(
        parse_flac_stream_info(&zero_sr),
        Err(AudioError::InvalidSampleRate(0))
    ));

    assert!(matches!(
        validate_track_spec(None, 2),
        Err(AudioError::InvalidSampleRate(0))
    ));
    assert!(matches!(
        validate_track_spec(Some(48_000), 0),
        Err(AudioError::InvalidChannelCount(0))
    ));

    assert!(matches!(
        decode_flac_bytes(&[]),
        Err(AudioError::EmptyAudio)
    ));
    assert!(matches!(
        decode_flac_bytes(b"RIFF0000WAVE"),
        Err(AudioError::InvalidFlac(_))
    ));

    let zero_frames = encode_verbatim_flac(48_000, 2, 16, &[]);
    assert!(matches!(
        decode_flac_bytes(&zero_frames),
        Err(AudioError::InvalidFlac(_) | AudioError::EmptyAudio)
    ));

    let mut corrupt_frame = stereo_16.clone();
    corrupt_frame[49] = 0xFE;
    let body_end = corrupt_frame.len() - 2;
    let new_crc = flac_crc16(&corrupt_frame[42..body_end]);
    corrupt_frame[body_end..].copy_from_slice(&new_crc.to_be_bytes());
    assert!(matches!(
        decode_flac_bytes(&corrupt_frame),
        Err(AudioError::InvalidFlac(_))
    ));

    let mut bad_crc_frame = stereo_16.clone();
    bad_crc_frame[49] = 0xFE;
    assert!(matches!(
        decode_flac_bytes(&bad_crc_frame),
        Err(AudioError::EmptyAudio)
    ));

    let mut truncated_frame = stereo_16;
    truncated_frame.truncate(45);
    assert!(matches!(
        decode_flac_bytes(&truncated_frame),
        Err(AudioError::InvalidFlac(_))
    ));

    let bad_entries: [&[u8]; 1] = [b"not-flac"];
    assert!(matches!(
        decode_bank_entries(&bad_entries),
        Err(AudioError::InvalidFlac(_))
    ));

    let silent_flac = encode_verbatim_flac(48_000, 2, 16, &vec![vec![0, 0]; 16]);
    let silent_entries: [&[u8]; 1] = [&silent_flac];
    assert!(matches!(
        decode_bank_entries(&silent_entries),
        Err(AudioError::EmptyAudio)
    ));
}

#[test]
fn dsp_trim_resample_soft_limit_simd_and_volume() {
    let padded = [0.0, 0.0, 0.00001, -0.00001, 0.5, -0.5, 0.0, 0.0, 0.25];
    let mut in_place_empty = Vec::new();
    trim_leading_silence_in_place(&mut in_place_empty, 1e-4);
    assert!(in_place_empty.is_empty());

    let mut in_place_silent = vec![0.0, 0.0, 1e-5, -1e-5];
    trim_leading_silence_in_place(&mut in_place_silent, 1e-4);
    assert!(in_place_silent.is_empty());

    let mut in_place_nan_thr = vec![0.0, 0.0, 0.25, -0.25];
    trim_leading_silence_in_place(&mut in_place_nan_thr, f32::NAN);
    assert_eq!(in_place_nan_thr, vec![0.25, -0.25]);

    let mut in_place_frame0 = vec![0.5, -0.5, 0.0, 0.0];
    trim_leading_silence_in_place(&mut in_place_frame0, 1e-4);
    assert_eq!(in_place_frame0, vec![0.5, -0.5, 0.0, 0.0]);

    let mut in_place_odd_frame0 = vec![0.5, -0.5, 0.25];
    trim_leading_silence_in_place(&mut in_place_odd_frame0, 1e-4);
    assert_eq!(in_place_odd_frame0, vec![0.5, -0.5]);

    let mut in_place_offset_odd = padded.to_vec();
    trim_leading_silence_in_place(&mut in_place_offset_odd, 1e-4);
    assert_eq!(in_place_offset_odd, vec![0.5, -0.5, 0.0, 0.0]);

    let eq = resample_stereo_interleaved(&[0.1, -0.2, 0.3, -0.4, 0.5], 48_000, 48_000);
    assert_eq!(eq, vec![0.1, -0.2, 0.3, -0.4]);
    let eq_nan = resample_stereo_interleaved(&[f32::NAN, f32::INFINITY], 48_000, 48_000);
    assert_eq!(eq_nan, vec![0.0, 0.0]);
    assert!(resample_stereo_interleaved(&[], 48_000, 44_100).is_empty());
    assert!(resample_stereo_interleaved(&[0.5, 0.5], 0, 44_100).is_empty());
    assert!(resample_stereo_interleaved(&[0.5, 0.5], 48_000, 0).is_empty());

    let dc = vec![0.4f32; 200];
    let dc_down = resample_stereo_interleaved(&dc, 48_000, 44_100);
    assert!((dc_down[dc_down.len() / 2] - 0.4).abs() < 1e-3);
    let dc_up = resample_stereo_interleaved(&dc, 44_100, 96_000);
    assert!((dc_up[dc_up.len() / 2] - 0.4).abs() < 1e-3);

    let lut = SincResamplerLut::new(48_000, 44_100);
    let mut out_simd = Vec::new();
    let mut out_fallback = Vec::new();
    lut.resample_stereo_into_with_level(active_simd_level(), &dc, &mut out_simd);
    lut.resample_stereo_into_with_level(Level::baseline(), &dc, &mut out_fallback);
    assert_eq!(out_simd.len(), out_fallback.len());
    for (a, b) in out_simd.iter().zip(out_fallback.iter()) {
        assert!((a - b).abs() < 1e-5);
    }

    let huge_lut = SincResamplerLut::new(1, u32::MAX);
    assert_eq!(huge_lut.estimated_output_frames(100), MAX_RESAMPLED_FRAMES);
    assert_eq!(huge_lut.estimated_output_frames(0), 0);

    let nan_src = vec![f32::NAN; 64];
    let nan_resampled = resample_stereo_interleaved(&nan_src, 48_000, 44_100);
    assert!(nan_resampled.iter().all(|&s| s == 0.0));

    assert_eq!(soft_limit(0.0), 0.0);
    assert_eq!(soft_limit(0.75), 0.75);
    assert_eq!(soft_limit(-0.75), -0.75);
    assert_eq!(soft_limit(f32::NAN), 0.0);
    assert_eq!(soft_limit(f32::INFINITY), 1.0);
    assert_eq!(soft_limit(f32::NEG_INFINITY), -1.0);
    assert!(soft_limit(10.0) < 1.0 && soft_limit(10.0) > 0.75);
    assert!((soft_limit(-10.0) + soft_limit(10.0)).abs() < 1e-6);

    let test_vals = vec![
        0.0f32,
        -0.5,
        0.75,
        -0.75,
        0.9,
        -1.5,
        10.0,
        f32::MAX,
        f32::MIN,
        f32::NAN,
        f32::INFINITY,
        f32::NEG_INFINITY,
        0.33,
        -2.2,
        0.8,
        100.0,
        -0.8,
        0.1,
        -0.1,
    ];
    let mut simd_buf = test_vals.clone();
    let mut fallback_buf = test_vals.clone();
    soft_limit_slice_with_level(active_simd_level(), &mut simd_buf);
    soft_limit_slice_with_level(Level::baseline(), &mut fallback_buf);
    for ((&raw, &a), &b) in test_vals.iter().zip(&simd_buf).zip(&fallback_buf) {
        let scalar = soft_limit(raw);
        assert!(a.is_finite() && b.is_finite());
        assert!(
            (a - scalar).abs() < 1e-6,
            "simd mismatch for {raw}: {a} vs {scalar}"
        );
        assert!(
            (b - scalar).abs() < 1e-6,
            "fallback mismatch for {raw}: {b} vs {scalar}"
        );
    }

    let mix_src = vec![0.25f32; 19];
    let mut mix_simd = vec![0.5f32; 19];
    let mut mix_fb = vec![0.5f32; 19];
    mix_add_scaled_f32_with_level(active_simd_level(), &mut mix_simd, &mix_src, 0.5);
    mix_add_scaled_f32_with_level(Level::baseline(), &mut mix_fb, &mix_src, 0.5);
    for (&a, &b) in mix_simd.iter().zip(&mix_fb) {
        assert!((a - 0.625).abs() < 1e-6);
        assert!((a - b).abs() < 1e-6);
    }

    assert_eq!(volume_percent_to_gain(0), 0.0);
    assert!((volume_percent_to_gain(50) - 0.25).abs() < 1e-6);
    assert_eq!(volume_percent_to_gain(100), 1.0);
    assert_eq!(volume_percent_to_gain(255), 1.0);
}

#[test]
fn mixer_voices_stealing_smoothing_and_deferred_reclaim() {
    let master = decode_master_bank().unwrap();
    let longest_idx = (0..master.len())
        .max_by_key(|&i| master.clip(i).map_or(0, |c| c.samples.len()))
        .unwrap() as u16;
    let shortest_idx = (0..master.len())
        .min_by_key(|&i| master.clip(i).map_or(usize::MAX, |c| c.samples.len()))
        .unwrap() as u16;

    let bank_48k = prepare_bank_for_rate(&master, 48_000);
    let bank_44k = prepare_bank_for_rate(&master, 44_100);
    let bank_96k = prepare_bank_for_rate(&master, 96_000);
    let bank_32k = prepare_bank_for_rate(&master, 32_000);
    let bank_24k = prepare_bank_for_rate(&master, 24_000);
    let bank_16k = prepare_bank_for_rate(&master, 16_000);
    let bank_22k = prepare_bank_for_rate(&master, 22_050);

    let cmd_rx = Arc::new(ArrayQueue::new(128));
    let bank_rx = Arc::new(ArrayQueue::new(8));
    let reclaim_tx = Arc::new(ArrayQueue::new(1));
    let gains = Arc::new(SharedGains::new(1.0, 1.0, false));
    let active_metric = Arc::new(AtomicUsize::new(0));
    let mut mixer = RtMixer::new(
        Arc::clone(&bank_48k),
        Arc::clone(&cmd_rx),
        Arc::clone(&bank_rx),
        Arc::clone(&reclaim_tx),
        Arc::clone(&gains),
        Arc::clone(&active_metric),
    );

    let mut empty_out = [];
    assert_eq!(
        mixer.render_interleaved(&mut empty_out, 48_000),
        RenderStatus::Silent
    );

    let mut canary = [42.0f32; 64];
    assert_eq!(
        mixer.render_interleaved(&mut canary, 48_000),
        RenderStatus::Silent
    );
    assert_eq!(canary, [42.0f32; 64]);

    assert!(
        cmd_rx
            .push(PlayRequest {
                stop_generation: gains.stop_generation(),
                gain: 1.0,
                preset_idx: 999,
                priority: AudioPriority::Low,
            })
            .is_ok()
    );
    assert_eq!(
        mixer.render_interleaved(&mut canary, 48_000),
        RenderStatus::Silent
    );

    for i in 0..MAX_VOICES {
        let prio = if i == 0 {
            AudioPriority::Low
        } else {
            AudioPriority::Critical
        };
        assert!(
            cmd_rx
                .push(PlayRequest {
                    stop_generation: gains.stop_generation(),
                    gain: 0.25,
                    preset_idx: longest_idx,
                    priority: prio,
                })
                .is_ok()
        );
    }
    let mut out = [0.0f32; 512];
    assert_eq!(
        mixer.render_interleaved(&mut out, 48_000),
        RenderStatus::Active
    );
    assert_eq!(mixer.active_voice_count(), MAX_VOICES);
    for &s in &out {
        assert!((-1.0..=1.0).contains(&s));
    }

    assert!(
        cmd_rx
            .push(PlayRequest {
                stop_generation: gains.stop_generation(),
                gain: 0.5,
                preset_idx: longest_idx,
                priority: AudioPriority::High,
            })
            .is_ok()
    );
    assert_eq!(
        mixer.render_interleaved(&mut out, 48_000),
        RenderStatus::Active
    );

    assert!(
        cmd_rx
            .push(PlayRequest {
                stop_generation: gains.stop_generation(),
                gain: 0.5,
                preset_idx: longest_idx,
                priority: AudioPriority::Low,
            })
            .is_ok()
    );
    assert_eq!(
        mixer.render_interleaved(&mut out, 48_000),
        RenderStatus::Active
    );

    gains.set_gains(0.5, 0.5, false);
    for _ in 0..24 {
        assert_eq!(
            mixer.render_interleaved(&mut out, 48_000),
            RenderStatus::Active
        );
    }

    assert!(bank_rx.push(bank_44k).is_ok());
    assert!(bank_rx.push(bank_96k).is_ok());
    assert!(bank_rx.push(bank_32k).is_ok());
    assert!(bank_rx.push(bank_24k).is_ok());
    assert!(bank_rx.push(bank_16k).is_ok());
    assert!(bank_rx.push(bank_22k).is_ok());
    assert_eq!(
        mixer.render_interleaved(&mut out, 16_000),
        RenderStatus::Active
    );
    assert_eq!(mixer.bank_sample_rate(), 16_000);
    assert_eq!(reclaim_tx.len(), 1);
    assert_eq!(mixer.deferred_reclaim_count(), 4);
    assert_eq!(bank_rx.len(), 1);

    for _ in 0..6 {
        while reclaim_tx.pop().is_some() {}
        assert_eq!(
            mixer.render_interleaved(&mut out, 22_050),
            RenderStatus::Active
        );
    }
    assert_eq!(mixer.bank_sample_rate(), 22_050);
    assert_eq!(mixer.deferred_reclaim_count(), 0);
    assert!(bank_rx.is_empty());

    gains.trigger_stop_all();
    assert_eq!(
        mixer.render_interleaved(&mut out, 22_050),
        RenderStatus::Silent
    );
    assert_eq!(mixer.active_voice_count(), 0);

    gains.set_gains(1.0, 1.0, true);
    assert_eq!(gains.target_gain(), 0.0);
    assert_eq!(
        mixer.render_interleaved(&mut out, 22_050),
        RenderStatus::Silent
    );

    gains.set_gains(1.0, 1.0, false);
    assert!(
        cmd_rx
            .push(PlayRequest {
                stop_generation: gains.stop_generation(),
                gain: 1.0,
                preset_idx: shortest_idx,
                priority: AudioPriority::Normal,
            })
            .is_ok()
    );
    let mut active_blocks = 0usize;
    while mixer.render_interleaved(&mut out, 22_050) == RenderStatus::Active {
        active_blocks += 1;
        assert!(active_blocks < 1000);
    }
    assert!(active_blocks > 1);
    assert_eq!(mixer.active_voice_count(), 0);
}

#[test]
fn mixer_and_shared_gains_sanitize_nan_inf_and_negative_gains() {
    assert_eq!(SharedGains::new(f32::NAN, 1.0, false).target_gain(), 0.0);
    assert_eq!(
        SharedGains::new(1.0, f32::INFINITY, false).target_gain(),
        0.0
    );
    assert_eq!(
        SharedGains::new(f32::NEG_INFINITY, 1.0, false).target_gain(),
        0.0
    );
    assert_eq!(SharedGains::new(-0.5, 1.0, false).target_gain(), 0.0);
    assert_eq!(SharedGains::new(1e30, 1e30, false).target_gain(), 0.0);

    let gains = Arc::new(SharedGains::new(1.0, 1.0, false));
    gains.set_gains(f32::NAN, 1.0, false);
    assert_eq!(gains.target_gain(), 0.0);
    gains.set_gains(1.0, f32::INFINITY, false);
    assert_eq!(gains.target_gain(), 0.0);
    gains.set_gains(1.0, -2.0, false);
    assert_eq!(gains.target_gain(), 0.0);
    gains.set_gains(1.0, 1.0, false);
    assert_eq!(gains.target_gain(), 1.0);

    let master = decode_master_bank().unwrap();
    let bank_48k = prepare_bank_for_rate(&master, 48_000);
    let cmd_rx = Arc::new(ArrayQueue::new(32));
    let bank_rx = Arc::new(ArrayQueue::new(4));
    let reclaim_tx = Arc::new(ArrayQueue::new(4));
    let active_metric = Arc::new(AtomicUsize::new(0));
    let mut mixer = RtMixer::new(
        Arc::clone(&bank_48k),
        Arc::clone(&cmd_rx),
        bank_rx,
        reclaim_tx,
        Arc::clone(&gains),
        active_metric,
    );

    let idx = preset_index(DEFAULT_PRESET).unwrap();
    for bad_gain in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -1.5] {
        assert!(
            cmd_rx
                .push(PlayRequest {
                    stop_generation: gains.stop_generation(),
                    gain: bad_gain,
                    preset_idx: idx,
                    priority: AudioPriority::High,
                })
                .is_ok()
        );
        let mut out = [0.0f32; 256];
        assert_eq!(
            mixer.render_interleaved(&mut out, 48_000),
            RenderStatus::Silent
        );
        for &s in &out {
            assert!(s.is_finite());
            assert_eq!(s, 0.0);
        }
        gains.trigger_stop_all();
        assert_eq!(
            mixer.render_interleaved(&mut out, 48_000),
            RenderStatus::Silent
        );
    }

    assert!(
        cmd_rx
            .push(PlayRequest {
                stop_generation: gains.stop_generation(),
                gain: 1.0,
                preset_idx: idx,
                priority: AudioPriority::High,
            })
            .is_ok()
    );
    let mut valid_out = [0.0f32; 256];
    assert_eq!(
        mixer.render_interleaved(&mut valid_out, 48_000),
        RenderStatus::Active
    );
    assert!(
        valid_out
            .iter()
            .all(|s| s.is_finite() && (-1.0..=1.0).contains(s))
    );
    assert!(valid_out.iter().any(|&s| s.abs() > 1e-6));
}

#[test]
fn hub_headless_degradation_and_recording_spy() {
    let default_idx = preset_index(DEFAULT_PRESET).unwrap();
    let cues = vec![(
        SoundCueId::new("news.alert"),
        CueRoute {
            preset_idx: default_idx,
            priority: AudioPriority::High,
        },
    )];

    let hub = AudioHub::new(
        Arc::new(NullAudioBackend),
        cues,
        AudioPolicyConfig::default(),
    )
    .expect("headless hub succeeds")
    .with_cue_recording();

    let tel = hub.telemetry();
    assert_eq!(tel.backend_name, "null");
    assert_eq!(tel.stream_spec, None);
    assert!(!tel.running);
    assert!(!tel.suspended_muted);

    assert!(hub.play_cue("news.alert"));
    assert!(!hub.play_cue("unknown.cue"));
    assert_eq!(hub.count_cue("news.alert"), 1);
    assert_eq!(hub.recorded_cues(), vec![SmolStr::new_static("news.alert")]);
    hub.clear_recorded_cues();
    assert_eq!(hub.count_cue("news.alert"), 0);

    let plain_hub = AudioHub::new(
        Arc::new(NullAudioBackend),
        Vec::new(),
        AudioPolicyConfig::default(),
    )
    .unwrap();
    assert!(plain_hub.recorded_cues().is_empty());
    assert_eq!(plain_hub.count_cue("news.alert"), 0);
    plain_hub.clear_recorded_cues();
}

#[test]
fn hub_hot_swap_rates_mute_suspend_and_fault_recovery() {
    let backend = Arc::new(MemoryAudioBackend::new());
    let controller = backend.controller();
    let default_idx = preset_index(DEFAULT_PRESET).unwrap();
    let secondary_preset = BUILTIN_PRESETS.get(1).unwrap_or(&BUILTIN_PRESETS[0]).id;
    let last_preset = BUILTIN_PRESETS.last().unwrap().id;
    let cues = vec![(
        SoundCueId::new("news.alert"),
        CueRoute {
            preset_idx: default_idx,
            priority: AudioPriority::High,
        },
    )];

    let muted_init = AudioPolicyConfig {
        muted: true,
        ..AudioPolicyConfig::default()
    };
    let hub = AudioHub::new(backend, cues, muted_init).expect("hub init");
    assert_eq!(controller.open_count(), 1);
    assert_eq!(controller.start_count(), 0);
    assert!(!hub.telemetry().running);
    assert!(hub.telemetry().suspended_muted);
    assert!(!hub.play_cue("news.alert"));
    assert!(!hub.play_preset(secondary_preset, AudioPriority::Normal));

    let unmuted = AudioPolicyConfig::default();
    hub.apply_policy(&unmuted);
    assert!(wait_until(Duration::from_secs(5), || {
        hub.telemetry().running
    }));
    assert_eq!(controller.start_count(), 1);

    assert!(hub.play_cue("news.alert"));
    let (samples_48k, status_48k) = controller.pump_frames(128);
    assert_eq!(status_48k, RenderStatus::Active);
    assert!(samples_48k.iter().any(|&x| x.abs() > 1e-4));

    hub.register_cues(&[(
        SoundCueId::new("ui.click"),
        CueRoute {
            preset_idx: preset_index(last_preset).unwrap(),
            priority: AudioPriority::Low,
        },
    )]);
    assert!(hub.play_cue("ui.click"));

    let mut overridden = AudioPolicyConfig::default();
    overridden.cue_overrides.insert(
        SmolStr::new_static("news.alert"),
        SmolStr::new_static(secondary_preset.as_str()),
    );
    overridden.cue_overrides.insert(
        SmolStr::new_static("ui.click"),
        SmolStr::new_static("does_not_exist"),
    );
    hub.apply_policy(&overridden);
    assert!(hub.play_cue("news.alert"));

    controller.set_next_spec(StreamSpec {
        sample_rate: 44_100,
        channels: 2,
        period_frames: 128,
    });
    controller.trigger_device_event(OutputDeviceEvent::DefaultDeviceChanged);
    assert!(wait_until(Duration::from_secs(5), || {
        hub.telemetry()
            .stream_spec
            .is_some_and(|s| s.sample_rate == 44_100)
    }));
    assert!(hub.play_cue("news.alert"));
    let (_, status_44k) = controller.pump_frames(128);
    assert_eq!(status_44k, RenderStatus::Active);

    controller.set_next_spec(StreamSpec {
        sample_rate: 96_000,
        channels: 2,
        period_frames: 128,
    });
    controller.trigger_device_event(OutputDeviceEvent::DefaultDeviceChanged);
    assert!(wait_until(Duration::from_secs(5), || {
        hub.telemetry()
            .stream_spec
            .is_some_and(|s| s.sample_rate == 96_000)
    }));
    assert_eq!(hub.telemetry().hot_swap_count, 2);
    assert!(hub.play_preset(last_preset, AudioPriority::Critical));
    let (_, status_96k) = controller.pump_frames(128);
    assert_eq!(status_96k, RenderStatus::Active);

    controller.set_fail_open(true);
    controller.trigger_device_event(OutputDeviceEvent::StreamInvalidated);
    assert!(wait_until(Duration::from_secs(5), || {
        hub.telemetry().stream_spec.is_none() && !hub.telemetry().running
    }));

    let mute_policy = AudioPolicyConfig {
        muted: true,
        ..AudioPolicyConfig::default()
    };
    assert!(!hub.play_preset(SoundPresetId::new("missing"), AudioPriority::Low));
    hub.apply_policy(&mute_policy);
    assert!(!hub.play_cue("news.alert"));
    assert!(!hub.play_preset(DEFAULT_PRESET, AudioPriority::High));
}

#[test]
fn hub_mute_stops_active_stream_and_drops_commands_when_queue_full() {
    let backend = Arc::new(MemoryAudioBackend::new());
    let controller = backend.controller();
    let cues = vec![(
        SoundCueId::new("news.alert"),
        CueRoute {
            preset_idx: preset_index(DEFAULT_PRESET).unwrap(),
            priority: AudioPriority::High,
        },
    )];
    let hub = AudioHub::new(backend, cues, AudioPolicyConfig::default()).unwrap();
    assert!(hub.play_cue("news.alert"));
    let (_, st) = controller.pump_frames(128);
    assert_eq!(st, RenderStatus::Active);

    let mute = AudioPolicyConfig {
        muted: true,
        ..AudioPolicyConfig::default()
    };
    hub.apply_policy(&mute);
    assert!(wait_until(Duration::from_secs(5), || {
        !hub.telemetry().running && controller.stop_count() >= 1
    }));

    hub.apply_policy(&AudioPolicyConfig::default());
    assert!(wait_until(Duration::from_secs(5), || {
        hub.telemetry().running
    }));

    for _ in 0..300 {
        let _ = hub.play_cue("news.alert");
        let _ = hub.play_preset(DEFAULT_PRESET, AudioPriority::Normal);
    }
    assert!(hub.telemetry().dropped_commands > 0);
}

struct RecoverableMockStream {
    spec: StreamSpec,
    running: bool,
}

impl platform_audio::api::AudioOutputStream for RecoverableMockStream {
    fn spec(&self) -> StreamSpec {
        self.spec
    }

    fn start(&mut self) -> Result<(), AudioPlatformError> {
        self.running = true;
        Ok(())
    }

    fn stop(&mut self) -> Result<(), AudioPlatformError> {
        self.running = false;
        Ok(())
    }

    fn is_running(&self) -> bool {
        self.running
    }
}

struct RecoverableMockBackend {
    fail_open: std::sync::atomic::AtomicBool,
    last_listener: parking_lot::Mutex<Option<platform_audio::api::DeviceEventCallback>>,
}

impl platform_audio::api::AudioOutputBackend for RecoverableMockBackend {
    fn name(&self) -> &'static str {
        "recoverable-mock"
    }

    fn open_default_stream(
        &self,
        preferred_period_frames: u32,
        _render: platform_audio::api::RenderCallback,
        on_event: platform_audio::api::DeviceEventCallback,
    ) -> Result<Box<dyn platform_audio::api::AudioOutputStream>, AudioPlatformError> {
        *self.last_listener.lock() = Some(on_event);
        if self.fail_open.load(std::sync::atomic::Ordering::Acquire) {
            return Err(AudioPlatformError::NoDefaultDevice);
        }
        Ok(Box::new(RecoverableMockStream {
            spec: StreamSpec {
                sample_rate: 48_000,
                channels: 2,
                period_frames: preferred_period_frames,
            },
            running: false,
        }))
    }
}

#[test]
fn hub_recovers_from_headless_mode_on_default_device_changed() {
    let backend = Arc::new(RecoverableMockBackend {
        fail_open: std::sync::atomic::AtomicBool::new(true),
        last_listener: parking_lot::Mutex::new(None),
    });
    let hub = AudioHub::new(
        Arc::clone(&backend) as Arc<dyn platform_audio::api::AudioOutputBackend>,
        Vec::new(),
        AudioPolicyConfig::default(),
    )
    .expect("headless init");
    assert!(hub.telemetry().stream_spec.is_none());
    assert!(!hub.telemetry().running);

    backend
        .fail_open
        .store(false, std::sync::atomic::Ordering::Release);
    if let Some(cb) = backend.last_listener.lock().as_ref() {
        cb(OutputDeviceEvent::DefaultDeviceChanged);
    }

    assert!(wait_until(Duration::from_secs(5), || {
        hub.telemetry().stream_spec.is_some() && hub.telemetry().running
    }));
}

#[test]
fn concurrent_play_cue_flood_policy_churn_rate_switches_and_clean_drop() {
    let backend = Arc::new(MemoryAudioBackend::new());
    let controller = backend.controller();
    let secondary_preset = BUILTIN_PRESETS.get(1).unwrap_or(&BUILTIN_PRESETS[0]).id;
    let third_preset = BUILTIN_PRESETS.get(2).unwrap_or(&BUILTIN_PRESETS[0]).id;
    let last_preset = BUILTIN_PRESETS.last().unwrap().id;
    let cues = vec![
        (
            SoundCueId::new("news.alert"),
            CueRoute {
                preset_idx: preset_index(DEFAULT_PRESET).unwrap(),
                priority: AudioPriority::High,
            },
        ),
        (
            SoundCueId::new("ui.tap"),
            CueRoute {
                preset_idx: preset_index(secondary_preset).unwrap(),
                priority: AudioPriority::Low,
            },
        ),
    ];
    let hub = Arc::new(AudioHub::new(backend, cues, AudioPolicyConfig::default()).unwrap());
    let stop_flag = Arc::new(std::sync::atomic::AtomicBool::new(false));

    let mut handles = Vec::new();
    for tid in 0..4 {
        let hub_c = Arc::clone(&hub);
        handles.push(std::thread::spawn(move || {
            for i in 0..1_200 {
                let cue = if (i + tid) % 2 == 0 {
                    "news.alert"
                } else {
                    "ui.tap"
                };
                let _ = hub_c.play_cue(cue);
                if i % 50 == 0 {
                    let _ = hub_c.play_preset(third_preset, AudioPriority::Critical);
                }
            }
        }));
    }

    let ctrl_c = controller.clone();
    let stop_pump = Arc::clone(&stop_flag);
    let pump_handle = std::thread::spawn(move || {
        let mut pumped = 0usize;
        while !stop_pump.load(std::sync::atomic::Ordering::Acquire) {
            let (buf, _) = ctrl_c.pump_frames(128);
            for &s in &buf {
                assert!(s.is_finite());
                assert!((-1.0..=1.0).contains(&s));
            }
            pumped += 1;
            std::thread::yield_now();
        }
        pumped
    });

    let hub_ctrl = Arc::clone(&hub);
    let ctrl_thread = std::thread::spawn(move || {
        let rates = [44_100u32, 96_000, 48_000];
        for (step, &rate) in rates.iter().enumerate() {
            let mut overrides = std::collections::BTreeMap::new();
            overrides.insert(
                SmolStr::new_static("news.alert"),
                SmolStr::new_static(if step % 2 == 0 {
                    last_preset.as_str()
                } else {
                    DEFAULT_PRESET.as_str()
                }),
            );
            hub_ctrl.apply_policy(&AudioPolicyConfig {
                muted: step % 2 == 1,
                master_volume: 80,
                alerts_volume: 90,
                cue_overrides: overrides,
            });
            hub_ctrl.register_cues(&[(
                SoundCueId::new("ui.tap"),
                CueRoute {
                    preset_idx: preset_index(third_preset).unwrap(),
                    priority: AudioPriority::Normal,
                },
            )]);
            controller.set_next_spec(StreamSpec {
                sample_rate: rate,
                channels: 2,
                period_frames: 128,
            });
            controller.trigger_device_event(if step == 1 {
                OutputDeviceEvent::StreamInvalidated
            } else {
                OutputDeviceEvent::DefaultDeviceChanged
            });
            std::thread::sleep(Duration::from_millis(8));
        }
        hub_ctrl.apply_policy(&AudioPolicyConfig::default());
    });

    for h in handles {
        h.join().expect("flood thread");
    }
    ctrl_thread.join().expect("ctrl thread");
    assert!(wait_until(Duration::from_secs(5), || {
        hub.telemetry()
            .stream_spec
            .is_some_and(|s| s.sample_rate == 48_000)
            && hub.telemetry().running
    }));

    stop_flag.store(true, std::sync::atomic::Ordering::Release);
    let pumped = pump_handle.join().expect("pump thread");
    assert!(pumped > 0);
    drop(hub);

    let headless = AudioHub::new(
        Arc::new(NullAudioBackend),
        Vec::new(),
        AudioPolicyConfig::default(),
    )
    .unwrap();
    let _ = headless.play_cue("missing");
    drop(headless);
}

#[test]
fn rate_switch_under_full_command_queue_preserves_resampled_bank() {
    let master = decode_master_bank().unwrap();
    let shortest_idx = (0..master.len())
        .min_by_key(|&i| master.clip(i).map_or(usize::MAX, |c| c.samples.len()))
        .unwrap() as u16;
    let snap_96k = prepare_bank_for_rate(&master, 96_000);
    let expected_frames = snap_96k.clip(shortest_idx).unwrap().len() / 2;
    let expected_blocks = expected_frames.div_ceil(128);

    let backend = Arc::new(MemoryAudioBackend::new());
    let controller = backend.controller();
    let cues = vec![(
        SoundCueId::new("short.cue"),
        CueRoute {
            preset_idx: shortest_idx,
            priority: AudioPriority::High,
        },
    )];
    let hub = AudioHub::new(backend, cues, AudioPolicyConfig::default()).unwrap();

    for _ in 0..300 {
        let _ = hub.play_cue("short.cue");
    }

    controller.set_next_spec(StreamSpec {
        sample_rate: 96_000,
        channels: 2,
        period_frames: 128,
    });
    controller.trigger_device_event(OutputDeviceEvent::DefaultDeviceChanged);
    assert!(wait_until(Duration::from_secs(5), || {
        hub.telemetry()
            .stream_spec
            .is_some_and(|s| s.sample_rate == 96_000)
    }));

    for _ in 0..300 {
        let _ = controller.pump_frames(128);
    }
    while controller.pump_frames(128).1 == RenderStatus::Active {}

    assert!(hub.play_cue("short.cue"));
    let mut active_blocks_96k = 0usize;
    while controller.pump_frames(128).1 == RenderStatus::Active {
        active_blocks_96k += 1;
        assert!(active_blocks_96k <= expected_blocks + 64);
    }

    assert_eq!(
        active_blocks_96k, expected_blocks,
        "SwapBank was dropped when cmd_queue was full during rate switch!"
    );
}

#[test]
fn soft_limit_extremes_and_corrupt_truncated_flac_boundaries() {
    for x in [
        0.0f32,
        -0.0f32,
        f32::MIN_POSITIVE,
        -f32::MIN_POSITIVE,
        0.75,
        -0.75,
        1.0,
        -1.0,
        1e30,
        -1e30,
        f32::MAX,
        f32::MIN,
        f32::NAN,
        f32::INFINITY,
        f32::NEG_INFINITY,
    ] {
        let y = soft_limit(x);
        assert!(y.is_finite(), "soft_limit({x}) not finite: {y}");
        assert!(
            (-1.0..=1.0).contains(&y),
            "soft_limit({x}) out of range: {y}"
        );
    }
    assert_eq!(soft_limit(f32::MAX), 1.0);
    assert_eq!(soft_limit(f32::MIN), -1.0);

    for bad in [
        b"" as &[u8],
        b"fLa",
        b"fLaC",
        b"fLaC\x80\x00\x00\x22",
        b"fLaC\x04\x00\x00\x04\x00\x00\x00\x00",
        b"fLaC\x81\x00\x00\x04\x00\x00\x00\x00",
    ] {
        let res = decode_flac_bytes(bad);
        assert!(
            res.is_err(),
            "expected error for corrupt/truncated flac {:?}",
            bad
        );
    }

    let valid = encode_verbatim_flac(48_000, 2, 16, &vec![vec![1000, -1000]; 16]);
    for cut in 1..42 {
        let res = decode_flac_bytes(&valid[..cut]);
        assert!(
            res.is_err(),
            "expected error for truncated header len={cut}"
        );
    }

    let mut huge_n_frames_header = Vec::with_capacity(42);
    huge_n_frames_header.extend_from_slice(b"fLaC");
    huge_n_frames_header.push(0x80);
    huge_n_frames_header.extend_from_slice(&[0x00, 0x00, 34]);
    let mut si = [0u8; 34];
    si[0..2].copy_from_slice(&16u16.to_be_bytes());
    si[2..4].copy_from_slice(&16u16.to_be_bytes());
    let huge_sr_ch_bps_samples =
        ((48_000u64 & 0xFFFFF) << 44) | (1u64 << 41) | (15u64 << 36) | ((1u64 << 36) - 1);
    si[10..18].copy_from_slice(&huge_sr_ch_bps_samples.to_be_bytes());
    huge_n_frames_header.extend_from_slice(&si);
    assert!(matches!(
        decode_flac_bytes(&huge_n_frames_header),
        Err(AudioError::InvalidFlac(_))
    ));

    let mut huge_with_frames = valid;
    huge_with_frames[8..42].copy_from_slice(&si);
    let decoded_huge = decode_flac_bytes(&huge_with_frames).expect("clamped prealloc decodes");
    assert_eq!(decoded_huge.sample_rate, 48_000);
    assert_eq!(decoded_huge.samples.len(), 32);
}

#[test]
fn mute_stops_voices_even_under_full_command_queue() {
    let master = decode_master_bank().unwrap();
    let shortest_idx = (0..master.len())
        .min_by_key(|&i| master.clip(i).map_or(usize::MAX, |c| c.samples.len()))
        .unwrap() as u16;
    let backend = Arc::new(MemoryAudioBackend::new());
    let controller = backend.controller();
    let cues = vec![(
        SoundCueId::new("short.cue"),
        CueRoute {
            preset_idx: shortest_idx,
            priority: AudioPriority::High,
        },
    )];
    let hub = AudioHub::new(backend, cues, AudioPolicyConfig::default()).unwrap();

    for _ in 0..300 {
        let _ = hub.play_cue("short.cue");
    }
    assert!(hub.telemetry().dropped_commands > 0);

    let mute = AudioPolicyConfig {
        muted: true,
        ..AudioPolicyConfig::default()
    };
    hub.apply_policy(&mute);
    assert!(wait_until(Duration::from_secs(5), || {
        !hub.telemetry().running
    }));

    hub.apply_policy(&AudioPolicyConfig::default());
    assert!(wait_until(Duration::from_secs(5), || {
        hub.telemetry().running
    }));
    let (_, status) = controller.pump_frames(128);
    assert_eq!(status, RenderStatus::Silent);
}

#[test]
fn mixer_priority_tie_preemption_slot_reuse_gain_boundary_and_odd_buffers() {
    let master = decode_master_bank().unwrap();
    let longest_idx = (0..master.len())
        .max_by_key(|&i| master.clip(i).map_or(0, |c| c.samples.len()))
        .unwrap() as u16;
    let shortest_idx = (0..master.len())
        .min_by_key(|&i| master.clip(i).map_or(usize::MAX, |c| c.samples.len()))
        .unwrap() as u16;
    let bank_48k = prepare_bank_for_rate(&master, 48_000);

    let cmd_rx = Arc::new(ArrayQueue::new(64));
    let bank_rx = Arc::new(ArrayQueue::new(4));
    let reclaim_tx = Arc::new(ArrayQueue::new(4));
    let gains = Arc::new(SharedGains::new(1.0, 1.0, false));
    let active_metric = Arc::new(AtomicUsize::new(0));
    let mut mixer = RtMixer::new(
        Arc::clone(&bank_48k),
        Arc::clone(&cmd_rx),
        bank_rx,
        reclaim_tx,
        Arc::clone(&gains),
        Arc::clone(&active_metric),
    );

    assert!(
        cmd_rx
            .push(PlayRequest {
                stop_generation: gains.stop_generation(),
                gain: 1.0,
                preset_idx: longest_idx,
                priority: AudioPriority::Normal,
            })
            .is_ok()
    );
    for _ in 1..MAX_VOICES {
        assert!(
            cmd_rx
                .push(PlayRequest {
                    stop_generation: gains.stop_generation(),
                    gain: 0.0,
                    preset_idx: longest_idx,
                    priority: AudioPriority::Normal,
                })
                .is_ok()
        );
    }
    let mut out = [0.0f32; 256];
    assert_eq!(
        mixer.render_interleaved(&mut out, 48_000),
        RenderStatus::Active
    );
    assert_eq!(mixer.active_voice_count(), MAX_VOICES);
    assert!(out.iter().any(|&s| s.abs() > 1e-4));

    assert!(
        cmd_rx
            .push(PlayRequest {
                stop_generation: gains.stop_generation(),
                gain: 1.0,
                preset_idx: longest_idx,
                priority: AudioPriority::Low,
            })
            .is_ok()
    );
    assert_eq!(
        mixer.render_interleaved(&mut out, 48_000),
        RenderStatus::Active
    );
    assert_eq!(mixer.active_voice_count(), MAX_VOICES);

    assert!(
        cmd_rx
            .push(PlayRequest {
                stop_generation: gains.stop_generation(),
                gain: 0.0,
                preset_idx: longest_idx,
                priority: AudioPriority::Normal,
            })
            .is_ok()
    );
    assert_eq!(
        mixer.render_interleaved(&mut out, 48_000),
        RenderStatus::Silent
    );
    assert_eq!(mixer.active_voice_count(), MAX_VOICES);
    assert!(
        out.iter().all(|&s| s == 0.0),
        "equal-priority preemption must evict the oldest Normal voice"
    );

    gains.trigger_stop_all();
    assert_eq!(
        mixer.render_interleaved(&mut out, 48_000),
        RenderStatus::Silent
    );

    assert!(
        cmd_rx
            .push(PlayRequest {
                stop_generation: gains.stop_generation(),
                gain: 1.0,
                preset_idx: longest_idx,
                priority: AudioPriority::Critical,
            })
            .is_ok()
    );
    for _ in 1..MAX_VOICES {
        assert!(
            cmd_rx
                .push(PlayRequest {
                    stop_generation: gains.stop_generation(),
                    gain: 0.0,
                    preset_idx: longest_idx,
                    priority: AudioPriority::Low,
                })
                .is_ok()
        );
    }
    assert_eq!(
        mixer.render_interleaved(&mut out, 48_000),
        RenderStatus::Active
    );
    assert_eq!(mixer.active_voice_count(), MAX_VOICES);
    assert!(out.iter().any(|&s| s.abs() > 1e-4));

    assert!(
        cmd_rx
            .push(PlayRequest {
                stop_generation: gains.stop_generation(),
                gain: 0.0,
                preset_idx: longest_idx,
                priority: AudioPriority::Critical,
            })
            .is_ok()
    );
    assert_eq!(
        mixer.render_interleaved(&mut out, 48_000),
        RenderStatus::Active
    );
    assert!(
        out.iter().any(|&s| s.abs() > 1e-4),
        "incoming Critical voice must evict newer Low voice rather than older Critical voice"
    );

    gains.trigger_stop_all();
    assert_eq!(
        mixer.render_interleaved(&mut out, 48_000),
        RenderStatus::Silent
    );

    assert!(
        cmd_rx
            .push(PlayRequest {
                stop_generation: gains.stop_generation(),
                gain: 1.0,
                preset_idx: shortest_idx,
                priority: AudioPriority::Critical,
            })
            .is_ok()
    );
    for _ in 1..MAX_VOICES {
        assert!(
            cmd_rx
                .push(PlayRequest {
                    stop_generation: gains.stop_generation(),
                    gain: 0.0,
                    preset_idx: longest_idx,
                    priority: AudioPriority::Critical,
                })
                .is_ok()
        );
    }
    let shortest_frames = bank_48k.clip(shortest_idx).unwrap().len() / 2;
    let drain_blocks = shortest_frames.div_ceil(128) + 1;
    for _ in 0..drain_blocks {
        let _ = mixer.render_interleaved(&mut out, 48_000);
    }
    assert_eq!(mixer.active_voice_count(), MAX_VOICES - 1);

    assert!(
        cmd_rx
            .push(PlayRequest {
                stop_generation: gains.stop_generation(),
                gain: 1.0,
                preset_idx: longest_idx,
                priority: AudioPriority::Low,
            })
            .is_ok()
    );
    assert_eq!(
        mixer.render_interleaved(&mut out, 48_000),
        RenderStatus::Active
    );
    assert_eq!(mixer.active_voice_count(), MAX_VOICES);
    assert!(out.iter().any(|&s| s.abs() > 1e-4));

    let mut odd_one = [9.0f32; 1];
    assert_eq!(
        mixer.render_interleaved(&mut odd_one, 48_000),
        RenderStatus::Silent
    );
    assert_eq!(odd_one, [9.0f32]);

    let mut odd_three = [9.0f32; 3];
    assert_eq!(
        mixer.render_interleaved(&mut odd_three, 48_000),
        RenderStatus::Active
    );
    assert!(odd_three[0].is_finite() && (-1.0..=1.0).contains(&odd_three[0]));
    assert!(odd_three[1].is_finite() && (-1.0..=1.0).contains(&odd_three[1]));
    assert_eq!(odd_three[2], 9.0);

    gains.set_gains(f32::NAN, 1.0, false);
    let mut chunked_out = [0.0f32; 600];
    assert_eq!(
        mixer.render_interleaved(&mut chunked_out, 48_000),
        RenderStatus::Active
    );
    assert!(
        chunked_out
            .iter()
            .all(|s| s.is_finite() && (-1.0..=1.0).contains(s))
    );

    gains.set_gains(1.0, f32::INFINITY, false);
    assert_eq!(
        mixer.render_interleaved(&mut chunked_out, 48_000),
        RenderStatus::Active
    );
    assert!(
        chunked_out
            .iter()
            .all(|s| s.is_finite() && (-1.0..=1.0).contains(s))
    );

    gains.set_gains(-0.5, 1.0, false);
    assert_eq!(
        mixer.render_interleaved(&mut chunked_out, 48_000),
        RenderStatus::Active
    );
    assert!(
        chunked_out
            .iter()
            .all(|s| s.is_finite() && (-1.0..=1.0).contains(s))
    );

    gains.set_gains(1.0, 1.0, false);
    assert_eq!(
        mixer.render_interleaved(&mut chunked_out, 48_000),
        RenderStatus::Active
    );
    assert!(chunked_out.iter().any(|&s| s.abs() > 1e-4));

    gains.trigger_stop_all();
    assert_eq!(
        mixer.render_interleaved(&mut out, 48_000),
        RenderStatus::Silent
    );
    gains.set_gains(1.0, 1.0 - 5e-7, false);
    assert_eq!(
        mixer.render_interleaved(&mut out, 48_000),
        RenderStatus::Silent
    );
    gains.set_gains(1.0, 0.99, false);
    assert_eq!(
        mixer.render_interleaved(&mut out, 48_000),
        RenderStatus::Silent
    );
}

#[test]
fn flac_8ch_and_exact_42_byte_header_boundary() {
    let frames_oct = vec![vec![4_096, -4_096, 100, 200, 300, 400, 500, 600]; 16];
    let oct_16 = encode_verbatim_flac(48_000, 8, 16, &frames_oct);
    let exact_hdr = parse_flac_stream_info(&oct_16[..42]).expect("42-byte header boundary");
    assert_eq!(exact_hdr.channels, 8);
    assert_eq!(exact_hdr.sample_rate, 48_000);
    assert_eq!(exact_hdr.bits_per_sample, 16);
    assert_eq!(exact_hdr.total_frames, 16);

    let decoded_oct = decode_flac_bytes(&oct_16).expect("decode 8-ch");
    assert_eq!(decoded_oct.channels, 2);
    assert_eq!(decoded_oct.source_channels, 8);
    assert_eq!(decoded_oct.samples.len(), 32);
    assert!((decoded_oct.samples[0] - 0.125).abs() < 1e-3);
    assert!((decoded_oct.samples[1] + 0.125).abs() < 1e-3);
}

#[test]
fn post_unmute_immediate_play_cue_is_not_dropped_by_pending_stop_generation() {
    let backend = Arc::new(MemoryAudioBackend::new());
    let controller = backend.controller();
    let cues = vec![(
        SoundCueId::new("preview.cue"),
        CueRoute {
            preset_idx: preset_index(DEFAULT_PRESET).unwrap(),
            priority: AudioPriority::High,
        },
    )];
    let hub = AudioHub::new(backend, cues, AudioPolicyConfig::default()).unwrap();

    assert!(hub.play_cue("preview.cue"));
    let (_, st1) = controller.pump_frames(128);
    assert_eq!(st1, RenderStatus::Active);

    hub.apply_policy(&AudioPolicyConfig {
        muted: true,
        ..AudioPolicyConfig::default()
    });
    assert!(wait_until(Duration::from_secs(5), || {
        !hub.telemetry().running
    }));

    hub.apply_policy(&AudioPolicyConfig::default());
    assert!(wait_until(Duration::from_secs(5), || {
        hub.telemetry().running
    }));
    assert!(hub.play_cue("preview.cue"));

    let (samples, status) = controller.pump_frames(128);
    assert_eq!(status, RenderStatus::Active);
    assert!(
        samples.iter().any(|&s| s.abs() > 1e-4),
        "post-unmute play_cue must render audible samples instead of being wiped by prior stop_all"
    );
}

#[test]
fn concurrent_apply_policy_mute_churn_reconciles_to_final_state() {
    let backend = Arc::new(MemoryAudioBackend::new());
    let hub = Arc::new(AudioHub::new(backend, Vec::new(), AudioPolicyConfig::default()).unwrap());

    std::thread::scope(|scope| {
        for tid in 0..4 {
            let hub_c = Arc::clone(&hub);
            scope.spawn(move || {
                for step in 0..100u8 {
                    hub_c.apply_policy(&AudioPolicyConfig {
                        muted: (step as usize + tid) % 2 == 0,
                        master_volume: 50 + (step % 50),
                        alerts_volume: 100,
                        cue_overrides: std::collections::BTreeMap::new(),
                    });
                }
            });
        }
    });

    hub.apply_policy(&AudioPolicyConfig::default());
    assert!(wait_until(Duration::from_secs(5), || {
        hub.telemetry().running && !hub.telemetry().suspended_muted
    }));
}

#[test]
fn headless_play_cue_reprobes_real_backend_without_prior_event_listener() {
    let backend = Arc::new(MemoryAudioBackend::new());
    let controller = backend.controller();
    controller.set_fail_open(true);
    let cues = vec![(
        SoundCueId::new("reprobe.cue"),
        CueRoute {
            preset_idx: preset_index(DEFAULT_PRESET).unwrap(),
            priority: AudioPriority::High,
        },
    )];
    let hub = AudioHub::new(backend, cues, AudioPolicyConfig::default()).unwrap();
    assert!(hub.telemetry().stream_spec.is_none());
    assert!(!hub.telemetry().running);

    controller.set_fail_open(false);
    assert!(hub.play_cue("reprobe.cue"));
    assert!(wait_until(Duration::from_secs(5), || {
        hub.telemetry().stream_spec.is_some() && hub.telemetry().running
    }));
}

#[test]
fn hub_rate_cache_evicts_and_reuses_cached_banks_across_hot_swaps() {
    let backend = Arc::new(MemoryAudioBackend::new());
    let controller = backend.controller();
    let hub = AudioHub::new(backend, Vec::new(), AudioPolicyConfig::default()).unwrap();

    for rate in [44_100u32, 96_000, 32_000, 24_000, 44_100, 48_000] {
        controller.set_next_spec(StreamSpec {
            sample_rate: rate,
            channels: 2,
            period_frames: 128,
        });
        controller.trigger_device_event(OutputDeviceEvent::DefaultDeviceChanged);
        assert!(wait_until(Duration::from_secs(5), || {
            hub.telemetry()
                .stream_spec
                .is_some_and(|s| s.sample_rate == rate)
        }));
    }
}

#[test]
fn hub_routing_table_supports_more_than_inline_capacity_and_updates() {
    let backend = Arc::new(MemoryAudioBackend::new());
    let default_idx = preset_index(DEFAULT_PRESET).unwrap();
    let alt_preset = BUILTIN_PRESETS[1].id;
    let alt_idx = preset_index(alt_preset).unwrap();
    let cue_ids: [&'static str; 36] = [
        "c00", "c01", "c02", "c03", "c04", "c05", "c06", "c07", "c08", "c09", "c10", "c11", "c12",
        "c13", "c14", "c15", "c16", "c17", "c18", "c19", "c20", "c21", "c22", "c23", "c24", "c25",
        "c26", "c27", "c28", "c29", "c30", "c31", "c32", "c33", "c34", "c35",
    ];
    let initial_cues = cue_ids[..34]
        .iter()
        .map(|&id| {
            (
                SoundCueId::new(id),
                CueRoute {
                    preset_idx: default_idx,
                    priority: AudioPriority::Normal,
                },
            )
        })
        .collect();
    let hub = AudioHub::new(backend, initial_cues, AudioPolicyConfig::default()).unwrap();
    assert!(hub.play_cue("c00"));
    assert!(hub.play_cue("c33"));
    assert!(!hub.play_cue("c35"));

    let mut policy = AudioPolicyConfig::default();
    policy.cue_overrides.insert(
        SmolStr::new_static("c33"),
        SmolStr::new_static(alt_preset.as_str()),
    );
    hub.apply_policy(&policy);
    assert!(hub.play_cue("c33"));

    hub.register_cues(&[
        (
            SoundCueId::new("c00"),
            CueRoute {
                preset_idx: alt_idx,
                priority: AudioPriority::High,
            },
        ),
        (
            SoundCueId::new("c35"),
            CueRoute {
                preset_idx: default_idx,
                priority: AudioPriority::High,
            },
        ),
    ]);
    assert!(hub.play_cue("c00"));
    assert!(hub.play_cue("c35"));
}

proptest! {
    #[test]
    fn prop_parse_flac_stream_info_never_panics(bytes in prop::collection::vec(any::<u8>(), 0..96)) {
        let _ = parse_flac_stream_info(&bytes);
    }

    #[test]
    fn prop_soft_limit_is_bounded_odd_and_monotonic(x in -1_000_000.0f32..=1_000_000.0f32) {
        let y = soft_limit(x);
        prop_assert!(y.is_finite());
        prop_assert!((-1.0..=1.0).contains(&y));
        let neg_y = soft_limit(-x);
        prop_assert!((y + neg_y).abs() < 1e-6);
        if x.abs() <= 0.75 {
            prop_assert_eq!(y, x);
        }
    }

    #[test]
    fn prop_volume_percent_to_gain_monotonic(a in 0u8..=255u8, b in 0u8..=255u8) {
        let ga = volume_percent_to_gain(a);
        let gb = volume_percent_to_gain(b);
        prop_assert!((0.0..=1.0).contains(&ga));
        prop_assert!((0.0..=1.0).contains(&gb));
        if a <= b {
            prop_assert!(ga <= gb);
        } else {
            prop_assert!(ga >= gb);
        }
    }

    #[test]
    fn prop_resampler_preserves_bounds(
        samples in prop::collection::vec(-1.0f32..=1.0f32, 4..128),
        src_rate in prop::sample::select(vec![16_000u32, 22_050, 44_100, 48_000, 96_000]),
        dst_rate in prop::sample::select(vec![16_000u32, 22_050, 44_100, 48_000, 96_000]),
    ) {
        let even_len = (samples.len() / 2) * 2;
        let out = resample_stereo_interleaved(&samples[..even_len], src_rate, dst_rate);
        prop_assert_eq!(out.len() % 2, 0);
        for s in out {
            prop_assert!(s.is_finite());
            prop_assert!((-1.0..=1.0).contains(&s));
        }
    }
}

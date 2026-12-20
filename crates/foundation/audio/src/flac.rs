use std::io::{Cursor, ErrorKind};

use symphonia::{
    core::{
        audio::{AudioBuffer, AudioBufferRef, Signal},
        codecs::{Decoder, DecoderOptions},
        errors::Error as SymphoniaError,
        formats::{FormatOptions, FormatReader},
        io::{MediaSource, MediaSourceStream},
    },
    default::{codecs::FlacDecoder, formats::FlacReader},
};

use crate::error::AudioError;

const I32_TO_F32_SCALE: f32 = 1.0 / 2_147_483_648.0;
const MAX_INITIAL_PREALLOC_FRAMES: u64 = 48_000 * 10;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FlacStreamInfo {
    pub sample_rate: u32,
    pub channels: u16,
    pub bits_per_sample: u16,
    pub total_frames: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DecodedPcm {
    pub sample_rate: u32,
    pub channels: u16,
    pub samples: Vec<f32>,
}

pub fn parse_flac_stream_info(bytes: &[u8]) -> Result<FlacStreamInfo, AudioError> {
    if bytes.len() < 42 {
        return Err(AudioError::InvalidFlac(
            "flac header shorter than 42 bytes".to_owned(),
        ));
    }
    if &bytes[0..4] != b"fLaC" {
        return Err(AudioError::InvalidFlac(
            "missing fLaC magic header".to_owned(),
        ));
    }
    if (bytes[4] & 0x7F) != 0 {
        return Err(AudioError::InvalidFlac(
            "first metadata block is not STREAMINFO".to_owned(),
        ));
    }
    let block_len = u32::from_be_bytes([0, bytes[5], bytes[6], bytes[7]]);
    if block_len != 34 {
        return Err(AudioError::InvalidFlac(format!(
            "invalid STREAMINFO length {block_len}"
        )));
    }
    let packed = u64::from_be_bytes([
        bytes[18], bytes[19], bytes[20], bytes[21], bytes[22], bytes[23], bytes[24], bytes[25],
    ]);
    let raw_sample_rate = ((packed >> 44) & 0xF_FFFF) as u32;
    let channels = (((packed >> 41) & 0x7) as u16) + 1;
    let bits_per_sample = (((packed >> 36) & 0x1F) as u16) + 1;
    let total_frames = packed & 0xF_FFFF_FFFF;
    let sample_rate = validate_track_spec(Some(raw_sample_rate), usize::from(channels))?;
    Ok(FlacStreamInfo {
        sample_rate,
        channels,
        bits_per_sample,
        total_frames,
    })
}

pub fn decode_flac_bytes(bytes: &[u8]) -> Result<DecodedPcm, AudioError> {
    if bytes.is_empty() {
        return Err(AudioError::EmptyAudio);
    }
    decode_flac_source(Box::new(Cursor::new(bytes.to_vec())))
}

pub(crate) fn decode_flac_static(bytes: &'static [u8]) -> Result<DecodedPcm, AudioError> {
    decode_flac_source(Box::new(Cursor::new(bytes)))
}

pub(crate) fn validate_track_spec(
    sample_rate: Option<u32>,
    channels: usize,
) -> Result<u32, AudioError> {
    let rate = sample_rate
        .filter(|&sr| sr > 0)
        .ok_or(AudioError::InvalidSampleRate(0))?;
    if channels == 0 || channels > usize::from(u16::MAX) {
        return Err(AudioError::InvalidChannelCount(channels as u16));
    }
    Ok(rate)
}

fn decode_flac_source(source: Box<dyn MediaSource>) -> Result<DecodedPcm, AudioError> {
    let mss = MediaSourceStream::new(source, Default::default());
    let mut reader = FlacReader::try_new(mss, &FormatOptions::default())
        .map_err(|err| AudioError::InvalidFlac(err.to_string()))?;

    let track = &reader.tracks()[0];
    let source_channels = track.codec_params.channels.map_or(0, |c| c.count());
    let sample_rate = validate_track_spec(track.codec_params.sample_rate, source_channels)?;

    let mut decoder = FlacDecoder::try_new(&track.codec_params, &DecoderOptions::default())
        .map_err(|err| AudioError::InvalidFlac(err.to_string()))?;

    let estimated_frames = track
        .codec_params
        .n_frames
        .unwrap_or(0)
        .min(MAX_INITIAL_PREALLOC_FRAMES) as usize;
    let mut out_samples = Vec::with_capacity(estimated_frames * 2);

    loop {
        let packet = match reader.next_packet() {
            Ok(pkt) => pkt,
            Err(SymphoniaError::IoError(err)) if err.kind() == ErrorKind::UnexpectedEof => break,
            Err(err) => return Err(AudioError::InvalidFlac(err.to_string())),
        };
        let decoded = decoder
            .decode(&packet)
            .map_err(|err| AudioError::InvalidFlac(err.to_string()))?;
        if let AudioBufferRef::S32(buf) = decoded {
            append_s32_stereo_normalized(&buf, &mut out_samples);
        }
    }

    if out_samples.is_empty() {
        return Err(AudioError::EmptyAudio);
    }

    Ok(DecodedPcm {
        sample_rate,
        channels: source_channels as u16,
        samples: out_samples,
    })
}

fn append_s32_stereo_normalized(buf: &AudioBuffer<i32>, out_stereo: &mut Vec<f32>) {
    let frames = buf.frames();
    let ch_count = buf.spec().channels.count();
    let start = out_stereo.len();
    out_stereo.resize(start + frames * 2, 0.0);
    let dst = out_stereo[start..].as_chunks_mut::<2>().0;
    if ch_count == 1 {
        for (&s, pair) in buf.chan(0).iter().zip(dst.iter_mut()) {
            let v = (s as f32) * I32_TO_F32_SCALE;
            pair[0] = v;
            pair[1] = v;
        }
    } else {
        let left = buf.chan(0);
        let right = buf.chan(1);
        for ((&l, &r), pair) in left.iter().zip(right.iter()).zip(dst.iter_mut()) {
            pair[0] = (l as f32) * I32_TO_F32_SCALE;
            pair[1] = (r as f32) * I32_TO_F32_SCALE;
        }
    }
}

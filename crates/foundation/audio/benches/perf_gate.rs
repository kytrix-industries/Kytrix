use std::{
    fmt::Write as _,
    hint::black_box,
    sync::{Arc, atomic::AtomicUsize},
    time::{Duration, Instant},
};

use audio::{
    catalog::{
        BUILTIN_PRESETS, DEFAULT_PRESET, decode_master_bank, prepare_bank_for_rate, preset_index,
    },
    hub::AudioHub,
    mixer::{RtMixer, SharedGains},
    types::{AudioPolicyConfig, AudioPriority, CueRoute, PlayRequest, SoundCueId},
};
use crossbeam_queue::ArrayQueue;
use platform_audio::api::{MemoryAudioBackend, RenderStatus};

struct PerfMetric {
    name: &'static str,
    median_us: f64,
    ci_low_us: Option<f64>,
    ci_high_us: Option<f64>,
    max_us_redline: f64,
}

struct PerfSuite {
    os: &'static str,
    arch: &'static str,
    backend: &'static str,
    profile: String,
    rounds: usize,
    metrics: Vec<PerfMetric>,
}

impl PerfSuite {
    fn new() -> Self {
        let profile = match std::env::var("KYTRIX_PERF_PROFILE") {
            Ok(v) if !v.trim().is_empty() => v.trim().to_owned(),
            _ if cfg!(debug_assertions) => String::from("dev"),
            _ => String::from("perf-gate"),
        };
        let rounds = std::env::var("KYTRIX_PERF_ROUNDS")
            .ok()
            .and_then(|s| s.trim().parse::<usize>().ok())
            .unwrap_or(1)
            .max(1);
        Self {
            os: std::env::consts::OS,
            arch: std::env::consts::ARCH,
            backend: "none",
            profile,
            rounds,
            metrics: Vec::new(),
        }
    }

    fn spin_warmup_cpu() {
        if !cfg!(debug_assertions) {
            let start = Instant::now();
            let mut acc = 0x9E37_79B9_7F4A_7C15u64;
            while start.elapsed() < Duration::from_millis(40) {
                for _ in 0..1024 {
                    acc = black_box(
                        acc.wrapping_mul(6_364_136_223_846_793_005)
                            .wrapping_add(1_442_695_040_888_963_407),
                    );
                }
            }
            black_box(acc);
        }
    }

    fn measure_batched_us(
        &mut self,
        name: &'static str,
        warmup: usize,
        iters: usize,
        max_us_redline: f64,
        mut f: impl FnMut(),
    ) {
        if self.rounds <= 1 {
            let median_us = measure_batched_once_us(warmup, iters, cfg!(debug_assertions), &mut f);
            self.metrics.push(PerfMetric {
                name,
                median_us,
                ci_low_us: None,
                ci_high_us: None,
                max_us_redline,
            });
            return;
        }
        let _ = measure_batched_once_us(warmup, iters, cfg!(debug_assertions), &mut f);
        let mut vals = Vec::with_capacity(self.rounds);
        for round_idx in 0..self.rounds {
            if round_idx > 0 {
                std::thread::sleep(Duration::from_millis(1));
            }
            vals.push(measure_batched_once_us(
                warmup,
                iters,
                cfg!(debug_assertions),
                &mut f,
            ));
        }
        let (median_us, ci_low_us, ci_high_us) = summarize_rounds(vals);
        self.metrics.push(PerfMetric {
            name,
            median_us,
            ci_low_us,
            ci_high_us,
            max_us_redline,
        });
    }

    fn measure_prepared_batch_us<S>(
        &mut self,
        name: &'static str,
        batch_size: usize,
        iters: usize,
        max_us_redline: f64,
        mut state: S,
        mut prepare: impl FnMut(&mut S),
        mut step: impl FnMut(&mut S),
    ) {
        let mut measure_once = || -> f64 {
            if cfg!(debug_assertions) {
                prepare(&mut state);
                step(&mut state);
                let mut samples = Vec::with_capacity(3);
                for _ in 0..3 {
                    prepare(&mut state);
                    let t0 = Instant::now();
                    step(&mut state);
                    samples.push(t0.elapsed().as_secs_f64() * 1_000_000.0);
                }
                samples.sort_by(f64::total_cmp);
                return samples[samples.len() / 2];
            }
            prepare(&mut state);
            for _ in 0..16 {
                step(&mut state);
            }
            let n = iters.max(1);
            let mut samples = Vec::with_capacity(n);
            for _ in 0..n {
                prepare(&mut state);
                let t0 = Instant::now();
                for _ in 0..batch_size {
                    step(&mut state);
                }
                samples.push((t0.elapsed().as_secs_f64() * 1_000_000.0) / (batch_size as f64));
            }
            samples.sort_by(f64::total_cmp);
            samples[samples.len() / 2]
        };

        if self.rounds <= 1 {
            let median_us = measure_once();
            self.metrics.push(PerfMetric {
                name,
                median_us,
                ci_low_us: None,
                ci_high_us: None,
                max_us_redline,
            });
            return;
        }
        let _ = measure_once();
        let mut vals = Vec::with_capacity(self.rounds);
        for round_idx in 0..self.rounds {
            if round_idx > 0 {
                std::thread::sleep(Duration::from_millis(1));
            }
            vals.push(measure_once());
        }
        let (median_us, ci_low_us, ci_high_us) = summarize_rounds(vals);
        self.metrics.push(PerfMetric {
            name,
            median_us,
            ci_low_us,
            ci_high_us,
            max_us_redline,
        });
    }

    fn to_json(&self) -> String {
        let mut out = String::with_capacity(2048);
        out.push_str("{\"os\":\"");
        push_json_escaped(&mut out, self.os);
        out.push_str("\",\"arch\":\"");
        push_json_escaped(&mut out, self.arch);
        out.push_str("\",\"backend\":\"");
        push_json_escaped(&mut out, self.backend);
        out.push_str("\",\"profile\":\"");
        push_json_escaped(&mut out, &self.profile);
        out.push_str("\",\"metrics\":[");
        for (i, m) in self.metrics.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            out.push_str("{\"name\":\"");
            push_json_escaped(&mut out, m.name);
            let _ = write!(out, "\",\"median_us\":{:.3}", m.median_us);
            if let (Some(lo), Some(hi)) = (m.ci_low_us, m.ci_high_us) {
                let _ = write!(out, ",\"ci_low_us\":{lo:.3},\"ci_high_us\":{hi:.3}");
            }
            let _ = write!(out, ",\"max_us_redline\":{:.3}}}", m.max_us_redline);
        }
        out.push_str("]}");
        out
    }

    fn finish(self) {
        let xtask_mode = std::env::var_os("KYTRIX_PERF_GATE_XTASK").is_some();
        let enforce_redlines = !cfg!(debug_assertions);
        for m in &self.metrics {
            let passed = m.median_us.is_finite() && m.median_us <= m.max_us_redline;
            let tag = if passed { "PASS" } else { "FAIL" };
            println!(
                "[{tag}] {} median={:.3}us redline={:.3}us",
                m.name, m.median_us, m.max_us_redline
            );
        }
        if xtask_mode {
            println!("\nPERF_GATE_JSON:{}", self.to_json());
            return;
        }
        if enforce_redlines {
            for m in &self.metrics {
                assert!(
                    m.median_us.is_finite() && m.median_us <= m.max_us_redline,
                    "perf redline `{}` failed: median={:.2}us > {:.2}us",
                    m.name,
                    m.median_us,
                    m.max_us_redline
                );
            }
        }
    }
}

fn measure_batched_once_us(warmup: usize, iters: usize, debug: bool, f: &mut impl FnMut()) -> f64 {
    if debug {
        f();
        let mut samples = Vec::with_capacity(3);
        for _ in 0..3 {
            let t0 = Instant::now();
            f();
            samples.push(t0.elapsed().as_secs_f64() * 1_000_000.0);
        }
        samples.sort_by(f64::total_cmp);
        return samples[samples.len() / 2];
    }
    for _ in 0..warmup {
        f();
    }
    let mut batch = 1usize;
    loop {
        let t0 = Instant::now();
        for _ in 0..batch {
            f();
        }
        let elapsed_us = t0.elapsed().as_secs_f64() * 1_000_000.0;
        if elapsed_us >= 250.0 || batch >= 16_384 {
            break;
        }
        batch = (batch * 2).min(16_384);
    }
    let n = iters.max(1);
    let mut samples = Vec::with_capacity(n);
    for _ in 0..n {
        let t0 = Instant::now();
        for _ in 0..batch {
            f();
        }
        samples.push((t0.elapsed().as_secs_f64() * 1_000_000.0) / (batch as f64));
    }
    samples.sort_by(f64::total_cmp);
    samples[samples.len() / 2]
}

fn summarize_rounds(mut vals: Vec<f64>) -> (f64, Option<f64>, Option<f64>) {
    vals.sort_by(f64::total_cmp);
    let mid = vals.len() / 2;
    let median_us = if vals.len() % 2 == 1 {
        vals[mid]
    } else {
        (vals[mid - 1] + vals[mid]) * 0.5
    };
    if vals.len() >= 4 {
        (median_us, Some(vals[1]), Some(vals[vals.len() - 2]))
    } else {
        (median_us, vals.first().copied(), vals.last().copied())
    }
}

fn push_json_escaped(out: &mut String, s: &str) {
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
}

fn seed_voices(
    mixer: &mut RtMixer,
    cmd_rx: &ArrayQueue<PlayRequest>,
    shared_gains: &SharedGains,
    voice_count: usize,
    preset_idx: u16,
) {
    let stop_gen = shared_gains.trigger_stop_all();
    let mut prime = [0.0f32; 256];
    let _ = mixer.render_interleaved(&mut prime, 48_000);
    for _ in 0..voice_count {
        let _ = cmd_rx.push(PlayRequest {
            stop_generation: stop_gen,
            gain: 0.25,
            preset_idx,
            priority: AudioPriority::High,
        });
    }
    let status = mixer.render_interleaved(&mut prime, 48_000);
    assert_eq!(status, RenderStatus::Active);
    assert_eq!(mixer.active_voice_count(), voice_count);
}

fn main() {
    PerfSuite::spin_warmup_cpu();
    let mut suite = PerfSuite::new();

    let master = decode_master_bank().unwrap();
    let default_idx = preset_index(DEFAULT_PRESET).unwrap();
    let secondary_preset = BUILTIN_PRESETS.get(1).unwrap_or(&BUILTIN_PRESETS[0]).id;
    let secondary_idx = preset_index(secondary_preset).unwrap();
    let longest_preset_idx = (0..master.len())
        .max_by_key(|&i| master.clip(i).map_or(0, |c| c.samples.len()))
        .unwrap_or(0) as u16;

    let production_cue_ids = [
        "news.alert",
        "calendar.live",
        "calendar.major",
        "calendar.pinned",
        "audio.cue.liq_long",
        "audio.cue.liq_short",
        "audio.cue.wallet_in",
        "audio.cue.wallet_out",
        "audio.cue.wallet_in_whale",
        "audio.cue.wallet_out_whale",
        "audio.cue.hl_fill",
        "audio.cue.hl_deposit",
        "audio.cue.hl_withdraw",
        "audio.cue.x_post",
        "audio.cue.x_breaking",
        "widget.prediction_market.cue.whale_trade",
        "widget.prediction_market.cue.resolved",
        "ui.confirm",
        "ui.tap",
        "ui.longest",
    ];
    let cues: Vec<(SoundCueId, CueRoute)> = production_cue_ids
        .iter()
        .enumerate()
        .map(|(i, &id)| {
            let preset_idx = match i {
                0 => default_idx,
                1 => secondary_idx,
                19 => longest_preset_idx,
                _ => (i % master.len()) as u16,
            };
            (
                SoundCueId::new(id),
                CueRoute {
                    preset_idx,
                    priority: AudioPriority::High,
                },
            )
        })
        .collect();

    let backend = Arc::new(MemoryAudioBackend::new());
    let controller = backend.controller();
    let hub = AudioHub::new(backend, cues, AudioPolicyConfig::default()).unwrap();

    suite.measure_prepared_batch_us(
        "audio_play_cue_hot_us",
        128,
        64,
        1.5,
        (&hub, &controller, 0usize),
        |(_, ctrl, _)| {
            let _ = ctrl.pump_frames(128);
        },
        |(h, _, idx)| {
            let cue = production_cue_ids[*idx % production_cue_ids.len()];
            *idx = idx.wrapping_add(1);
            let ok = h.play_cue(black_box(cue));
            assert!(ok);
            black_box(ok);
        },
    );

    suite.measure_prepared_batch_us(
        "audio_play_preset_hot_us",
        128,
        64,
        1.5,
        (&hub, &controller),
        |(_, ctrl)| {
            let _ = ctrl.pump_frames(128);
        },
        |(h, _)| {
            let ok = h.play_preset(black_box(DEFAULT_PRESET), AudioPriority::High);
            assert!(ok);
            black_box(ok);
        },
    );

    let bank = prepare_bank_for_rate(&master, 48_000);

    let cmd_rx_silent = Arc::new(ArrayQueue::new(64));
    let bank_rx_silent = Arc::new(ArrayQueue::new(4));
    let reclaim_tx_silent = Arc::new(ArrayQueue::new(16));
    let gains_silent = Arc::new(SharedGains::new(1.0, 1.0, false));
    let active_silent = Arc::new(AtomicUsize::new(0));
    let mut mixer_silent = RtMixer::new(
        Arc::clone(&bank),
        cmd_rx_silent,
        bank_rx_silent,
        reclaim_tx_silent,
        gains_silent,
        active_silent,
    );
    let mut out_silent = [0.0f32; 256];
    suite.measure_batched_us("audio_render_128f_silent_us", 128, 64, 2.0, || {
        let status = mixer_silent.render_interleaved(black_box(&mut out_silent), 48_000);
        black_box(status);
    });

    let cmd_rx_8 = Arc::new(ArrayQueue::new(64));
    let bank_rx_8 = Arc::new(ArrayQueue::new(4));
    let reclaim_tx_8 = Arc::new(ArrayQueue::new(16));
    let gains_8 = Arc::new(SharedGains::new(1.0, 1.0, false));
    let active_8 = Arc::new(AtomicUsize::new(0));
    let mut mixer_8 = RtMixer::new(
        Arc::clone(&bank),
        Arc::clone(&cmd_rx_8),
        bank_rx_8,
        reclaim_tx_8,
        Arc::clone(&gains_8),
        active_8,
    );
    let mut out_8 = [0.0f32; 256];
    suite.measure_prepared_batch_us(
        "audio_render_128f_8_voices_us",
        64,
        48,
        25.0,
        (&mut mixer_8, &mut out_8),
        |(mixer, _)| seed_voices(mixer, &cmd_rx_8, &gains_8, 8, longest_preset_idx),
        |(mixer, out)| {
            let status = mixer.render_interleaved(black_box(*out), 48_000);
            black_box(status);
        },
    );

    let cmd_rx_ramp = Arc::new(ArrayQueue::new(64));
    let bank_rx_ramp = Arc::new(ArrayQueue::new(4));
    let reclaim_tx_ramp = Arc::new(ArrayQueue::new(16));
    let gains_ramp = Arc::new(SharedGains::new(1.0, 1.0, false));
    let active_ramp = Arc::new(AtomicUsize::new(0));
    let mut mixer_ramp = RtMixer::new(
        Arc::clone(&bank),
        Arc::clone(&cmd_rx_ramp),
        bank_rx_ramp,
        reclaim_tx_ramp,
        Arc::clone(&gains_ramp),
        active_ramp,
    );
    let mut out_ramp = [0.0f32; 256];
    suite.measure_prepared_batch_us(
        "audio_render_128f_8_voices_gain_ramp_us",
        16,
        48,
        35.0,
        (&mut mixer_ramp, &mut out_ramp, false),
        |(mixer, _, flip)| {
            *flip = !*flip;
            let target = if *flip { 0.25 } else { 1.0 };
            gains_ramp.set_gains(target, 1.0, false);
            seed_voices(mixer, &cmd_rx_ramp, &gains_ramp, 8, longest_preset_idx);
            gains_ramp.set_gains(if *flip { 1.0 } else { 0.25 }, 1.0, false);
        },
        |(mixer, out, _)| {
            let status = mixer.render_interleaved(black_box(*out), 48_000);
            black_box(status);
        },
    );

    let cmd_rx_32 = Arc::new(ArrayQueue::new(64));
    let bank_rx_32 = Arc::new(ArrayQueue::new(4));
    let reclaim_tx_32 = Arc::new(ArrayQueue::new(16));
    let gains_32 = Arc::new(SharedGains::new(1.0, 1.0, false));
    let active_32 = Arc::new(AtomicUsize::new(0));
    let mut mixer_32 = RtMixer::new(
        Arc::clone(&bank),
        Arc::clone(&cmd_rx_32),
        bank_rx_32,
        reclaim_tx_32,
        Arc::clone(&gains_32),
        active_32,
    );
    let mut out_32 = [0.0f32; 256];
    suite.measure_prepared_batch_us(
        "audio_render_128f_32_voices_us",
        64,
        48,
        80.0,
        (&mut mixer_32, &mut out_32),
        |(mixer, _)| seed_voices(mixer, &cmd_rx_32, &gains_32, 32, longest_preset_idx),
        |(mixer, out)| {
            let status = mixer.render_interleaved(black_box(*out), 48_000);
            black_box(status);
        },
    );

    let mut policy_a = AudioPolicyConfig::default();
    policy_a
        .cue_overrides
        .insert("news.alert".into(), secondary_preset.as_str().into());
    let mut policy_b = AudioPolicyConfig::default();
    policy_b
        .cue_overrides
        .insert("news.alert".into(), DEFAULT_PRESET.as_str().into());
    let mut toggle = false;
    suite.measure_batched_us("audio_cue_table_hot_swap_us", 64, 48, 10.0, || {
        toggle = !toggle;
        let policy = if toggle { &policy_a } else { &policy_b };
        hub.apply_policy(black_box(policy));
    });

    suite.measure_batched_us("audio_flac_decode_all_presets_us", 4, 16, 15_000.0, || {
        let bank = decode_master_bank().unwrap();
        black_box(bank);
    });

    suite.measure_batched_us("audio_prepare_bank_48k_zero_copy_us", 64, 48, 2.0, || {
        let snap = prepare_bank_for_rate(black_box(&master), 48_000);
        black_box(snap);
    });

    suite.measure_batched_us("audio_prepare_bank_44k_resample_us", 2, 8, 25_000.0, || {
        let snap = prepare_bank_for_rate(black_box(&master), 44_100);
        black_box(snap);
    });

    suite.finish();
}

use std::{
    fmt::Write as _,
    hint::black_box,
    time::{Duration, Instant},
};

use data_core::{
    address::{EvmAddress, SolanaAddress},
    decimal::{
        Decimal, decimal_ceil_to_tick, decimal_floor_to_tick, format_decimal_places, parse_decimal,
    },
    stream::data_stream_channel,
};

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

    fn to_json(&self) -> String {
        let mut out = String::with_capacity(1024);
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

fn main() {
    PerfSuite::spin_warmup_cpu();
    let mut suite = PerfSuite::new();

    let dec_inputs = [
        "94123.50",
        "0.00125",
        "1250.7500",
        "-42.195",
        "1.25e-4",
        "100000",
        "0.55",
        "3289.123456",
    ];
    suite.measure_batched_us("data_core_parse_decimal_1000_us", 32, 32, 120.0, || {
        let mut acc = Decimal::ZERO;
        for i in 0..1_000usize {
            let v = parse_decimal(black_box(dec_inputs[i & 7])).unwrap();
            acc += v;
        }
        black_box(acc);
    });

    let fmt_vals = [
        Decimal::new(9412345, 2),
        Decimal::new(125, 5),
        Decimal::new(-42195, 3),
        Decimal::new(55, 2),
    ];
    suite.measure_batched_us(
        "data_core_format_decimal_places_1000_us",
        32,
        32,
        250.0,
        || {
            let mut len_acc = 0usize;
            for i in 0..1_000usize {
                let s = format_decimal_places(black_box(fmt_vals[i & 3]), 4);
                len_acc += s.len();
            }
            black_box(len_acc);
        },
    );

    let tick = Decimal::new(25, 2);
    suite.measure_batched_us("data_core_decimal_tick_snap_1000_us", 32, 32, 250.0, || {
        let mut acc = Decimal::ZERO;
        for i in 0..500usize {
            let p = fmt_vals[i & 3];
            acc += decimal_floor_to_tick(black_box(p), black_box(tick)).unwrap();
            acc += decimal_ceil_to_tick(black_box(p), black_box(tick)).unwrap();
        }
        black_box(acc);
    });

    let evm_inputs = [
        "0x0123456789abcdef0123456789abcdef01234567",
        "0xa0b86991c6218b36c1d19d4a2e9eb0ce3606eb48",
    ];
    suite.measure_batched_us(
        "data_core_evm_address_parse_format_1000_us",
        32,
        32,
        150.0,
        || {
            let mut acc = 0u8;
            for i in 0..1_000usize {
                let addr = EvmAddress::parse(black_box(evm_inputs[i & 1])).unwrap();
                let buf = addr.encode_hex_buf();
                acc ^= buf[2];
            }
            black_box(acc);
        },
    );

    let sol_inputs = [
        "So11111111111111111111111111111111111111112",
        "EPjFWdd5AufqSSqeM2qN1xzybapC8G4wEGGkZwyTDt1v",
    ];
    suite.measure_batched_us(
        "data_core_solana_address_parse_format_1000_us",
        32,
        32,
        2_500.0,
        || {
            let mut acc = 0usize;
            for i in 0..1_000usize {
                let addr = SolanaAddress::parse(black_box(sol_inputs[i & 1])).unwrap();
                let (_, len) = addr.encode_base58_buf();
                acc += len;
            }
            black_box(acc);
        },
    );

    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    suite.measure_batched_us("data_core_stream_push_recv_1000_us", 16, 24, 500.0, || {
        rt.block_on(async {
            let (prod, mut stream) = data_stream_channel::<u64>(64);
            let mut sum = 0u64;
            for chunk in 0..20u64 {
                for i in 0..50u64 {
                    let _ = prod.try_push(chunk * 50 + i);
                }
                for _ in 0..50 {
                    if let Some(data_core::stream::StreamEvent::Item(v)) = stream.recv().await {
                        sum = sum.wrapping_add(v);
                    }
                }
            }
            black_box(sum);
        });
    });

    suite.finish();
}

use std::{
    fmt::Write as _,
    hint::black_box,
    time::{Duration, Instant},
};

use i18n::{locale::Locale, t, translate::Translate};
use i18n_locales::catalog::{embedded, embedded_ref};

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

fn main() {
    PerfSuite::spin_warmup_cpu();
    let mut suite = PerfSuite::new();

    suite.measure_batched_us("i18n_embedded_init_us", 16, 64, 5.0, || {
        let cat = embedded();
        black_box(cat);
    });

    let tr = Translate::new(embedded(), Locale::En);
    let keys = [
        "window.pane.drag_handle",
        "widget.prediction_market.outcomes_liquidity",
        "shell.connection_center.status_connected",
        "widget.economic_calendar.next_up_major",
    ];
    let mut idx = 0usize;
    suite.measure_batched_us("i18n_static_lookup_hit_us", 256, 64, 0.5, || {
        let key = keys[idx & 3];
        idx = idx.wrapping_add(1);
        let text = tr.text(black_box(key));
        black_box(text);
    });

    suite.measure_batched_us("i18n_static_lookup_miss_us", 256, 64, 0.5, || {
        let missing = embedded_ref().try_text(
            Locale::En,
            black_box("widget.nonexistent.lookup_miss_probe_key"),
        );
        black_box(missing);
    });

    suite.measure_batched_us("i18n_format_inline_23b_us", 256, 64, 0.8, || {
        let text = t!(
            tr,
            black_box("shell.connection_center.rtt_ms"),
            ms = black_box(18u32)
        );
        black_box(text);
    });

    suite.measure_batched_us("i18n_format_medium_us", 256, 64, 1.5, || {
        let text = t!(
            tr,
            black_box("widget.fear_and_greed.updated_at"),
            time = black_box("2026-12-24 10:00:00"),
            tz = black_box("UTC")
        );
        black_box(text);
    });

    suite.finish();
}

use std::{
    fmt::Write as _,
    hint::black_box,
    time::{Duration, Instant},
};

use jiff::Timestamp;
use kytrix_model::{
    calendar::{
        CalendarCoverage, CompiledMarketCalendar, MarketCalendarDocument, MarketCalendarEntry,
        MarketEvalSnapshot, MarketGroup, MarketSessionKind, PinnedMarketEvalVec, SessionWindow,
        WeeklySchedule, test_default_calendar,
    },
    domains::{
        AsciiCode8, AsciiCode16, CalendarCategory, CalendarDate, CalendarEvent,
        CalendarEventMetrics, CalendarImportance, CalendarPolarity, SecondOfDay,
        compare_calendar_events, parse_x_handle_or_url,
    },
};
use smol_str::SmolStr;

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

fn build_bench_document() -> MarketCalendarDocument {
    let tz_list = [
        ("XNYS", "America/New_York", MarketGroup::Americas),
        ("XNAS", "America/New_York", MarketGroup::Americas),
        ("XLON", "Europe/London", MarketGroup::Europe),
        ("XETR", "Europe/Berlin", MarketGroup::Europe),
        ("XPAR", "Europe/Paris", MarketGroup::Europe),
        ("XTKS", "Asia/Tokyo", MarketGroup::AsiaPacific),
        ("XHKG", "Asia/Hong_Kong", MarketGroup::AsiaPacific),
        ("XSHG", "Asia/Shanghai", MarketGroup::AsiaPacific),
        ("XSES", "Asia/Singapore", MarketGroup::AsiaPacific),
        ("XKRX", "Asia/Seoul", MarketGroup::AsiaPacific),
        ("XASX", "Australia/Sydney", MarketGroup::AsiaPacific),
        ("XCME", "America/Chicago", MarketGroup::DerivativesFx),
        ("FX", "America/New_York", MarketGroup::DerivativesFx),
    ];
    let day = vec![
        SessionWindow {
            kind: MarketSessionKind::Pre,
            start_min: 480,
            end_min: 570,
        },
        SessionWindow {
            kind: MarketSessionKind::Open,
            start_min: 570,
            end_min: 960,
        },
        SessionWindow {
            kind: MarketSessionKind::Post,
            start_min: 960,
            end_min: 1200,
        },
    ];
    let markets = tz_list
        .into_iter()
        .map(|(mic, tz, group)| MarketCalendarEntry {
            mic: SmolStr::new_static(mic),
            group,
            timezone: SmolStr::new_static(tz),
            schedule: WeeklySchedule {
                mon: day.clone(),
                tue: day.clone(),
                wed: day.clone(),
                thu: day.clone(),
                fri: day.clone(),
                sat: Vec::new(),
                sun: Vec::new(),
            },
            overrides: Vec::new(),
        })
        .collect();
    MarketCalendarDocument {
        schema_version: 1,
        generated_at_ms: 1_735_689_600_000,
        coverage: CalendarCoverage {
            from: SmolStr::new_static("2025-01-01"),
            to: SmolStr::new_static("2028-12-31"),
        },
        markets,
    }
}

fn main() {
    PerfSuite::spin_warmup_cpu();
    let mut suite = PerfSuite::new();

    let cal = test_default_calendar();
    let compile_doc = build_bench_document();
    suite.measure_batched_us(
        "kytrix_model_calendar_compile_13_markets_us",
        16,
        24,
        50.0,
        || {
            let compiled = CompiledMarketCalendar::compile(1, black_box(compile_doc.clone()))
                .expect("bench doc compiles");
            black_box(compiled.market_count());
        },
    );

    let normal_ts: Timestamp = "2026-07-15T14:30:00Z".parse().unwrap();
    let mut all_buf: Vec<MarketEvalSnapshot> = Vec::with_capacity(cal.market_count());
    suite.measure_batched_us(
        "kytrix_model_calendar_eval_13_markets_us",
        64,
        32,
        15.0,
        || {
            cal.evaluate_all_into(black_box(normal_ts), &mut all_buf);
            black_box(all_buf.len());
        },
    );

    let dst_ts: Timestamp = "2026-03-08T06:30:00Z".parse().unwrap();
    suite.measure_batched_us(
        "kytrix_model_calendar_eval_13_markets_dst_us",
        64,
        32,
        25.0,
        || {
            cal.evaluate_all_into(black_box(dst_ts), &mut all_buf);
            black_box(all_buf.len());
        },
    );

    let pinned_indices: [u16; 5] = [0, 2, 7, 6, 12];
    let mut pinned_buf = PinnedMarketEvalVec::new();
    suite.measure_batched_us(
        "kytrix_model_calendar_eval_5_pinned_indices_us",
        64,
        32,
        8.0,
        || {
            let min_ts = cal.evaluate_pinned_indices_into(
                black_box(&pinned_indices),
                black_box(normal_ts),
                &mut pinned_buf,
            );
            black_box(min_ts);
        },
    );

    let x_inputs = [
        "@VitalikButerin",
        "https://x.com/Alice_1/status/123?s=20",
        "https://twitter.com/@Bob_42",
        "x.com/charlie_dev",
    ];
    suite.measure_batched_us("kytrix_model_parse_x_handle_1000_us", 32, 32, 200.0, || {
        let mut acc = 0usize;
        for i in 0..1_000usize {
            let h = parse_x_handle_or_url(black_box(x_inputs[i & 3])).unwrap();
            acc += h.len();
        }
        black_box(acc);
    });

    let countries = [
        AsciiCode16::new_static("US"),
        AsciiCode16::new_static("EU"),
        AsciiCode16::new_static("JP"),
        AsciiCode16::new_static("CN"),
    ];
    let currencies = [
        AsciiCode8::new_static("USD"),
        AsciiCode8::new_static("EUR"),
        AsciiCode8::new_static("JPY"),
        AsciiCode8::new_static("CNY"),
    ];
    let template_events: Vec<CalendarEvent> = (0..4_000usize)
        .map(|i| {
            let k = (i * 2654435761usize) % 4_000;
            CalendarEvent {
                event_id: SmolStr::new(format!("ev-{k:04}")),
                series_id: None,
                date: CalendarDate {
                    year: 2026,
                    month: ((k % 12) + 1) as u8,
                    day: ((k % 28) + 1) as u8,
                },
                seconds_of_day: SecondOfDay::new(((k % 24) * 3600) as u32),
                country_code: countries[k & 3],
                currency: Some(currencies[k & 3]),
                category: CalendarCategory::Inflation,
                name: SmolStr::new_static("CPI YoY"),
                importance: match k & 3 {
                    0 => CalendarImportance::High,
                    1 => CalendarImportance::Medium,
                    2 => CalendarImportance::Low,
                    _ => CalendarImportance::Unspecified,
                },
                reference: None,
                metrics: CalendarEventMetrics::default(),
                polarity: CalendarPolarity::HigherIsStronger,
            }
        })
        .collect();
    let mut sort_buf = Vec::with_capacity(template_events.len());
    suite.measure_batched_us(
        "kytrix_model_compare_calendar_events_4k_sort_us",
        8,
        16,
        3_000.0,
        || {
            sort_buf.clear();
            sort_buf.extend_from_slice(&template_events);
            sort_buf.sort_by(compare_calendar_events);
            black_box(sort_buf.first().map(|e| e.date));
        },
    );

    suite.finish();
}

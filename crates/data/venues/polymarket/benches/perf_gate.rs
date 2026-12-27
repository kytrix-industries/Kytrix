use std::{
    fmt::Write as _,
    hint::black_box,
    time::{Duration, Instant},
};

use ahash::AHashMap;
use data_core::decimal::Decimal;
use market_model::{
    prediction::{PredictionEventRef, PredictionLegRef, PredictionMarketRef},
    venue::{POLYMARKET_PREDICT, VenueId, VenueRoute},
};
use smol_str::SmolStr;
use venue_polymarket::{
    clob::{decode_price_history_json, decode_trades_json},
    gamma::decode_events_page_json,
    ws::{decode_order_book_updates, decode_series_updates, decode_trade_updates},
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

fn make_leg(event_id: &str, market_id: &str, leg_id: &str) -> PredictionLegRef {
    PredictionLegRef {
        market: PredictionMarketRef {
            event: PredictionEventRef {
                route: VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT),
                event_id: SmolStr::new(event_id),
            },
            market_id: SmolStr::new(market_id),
        },
        leg_id: SmolStr::new(leg_id),
    }
}

fn make_book_200_json() -> String {
    let mut bids = String::with_capacity(4096);
    let mut asks = String::with_capacity(4096);
    for i in 0..100usize {
        if i > 0 {
            bids.push(',');
            asks.push(',');
        }
        let bp = Decimal::new((4900 - i * 4) as i64, 4);
        let ap = Decimal::new((5100 + i * 4) as i64, 4);
        let sz = Decimal::new((1500 + i * 17) as i64, 2);
        let _ = write!(bids, r#"{{"price":"{bp}","size":"{sz}"}}"#);
        let _ = write!(asks, r#"{{"price":"{ap}","size":"{sz}"}}"#);
    }
    format!(
        r#"{{"event_type":"book","asset_id":"tok-bench-1","timestamp":"1713398400000","bids":[{bids}],"asks":[{asks}],"last_trade_price":"0.5000"}}"#
    )
}

fn make_price_change_10_json() -> String {
    let mut changes = String::with_capacity(1024);
    for i in 0..10usize {
        if i > 0 {
            changes.push(',');
        }
        let side = if i % 2 == 0 { "BUY" } else { "SELL" };
        let p = Decimal::new((4800 + i * 35) as i64, 4);
        let s = Decimal::new((200 + i * 50) as i64, 2);
        let _ = write!(
            changes,
            r#"{{"asset_id":"tok-bench-1","price":"{p}","size":"{s}","side":"{side}","best_bid":"0.49","best_ask":"0.51"}}"#
        );
    }
    format!(
        r#"{{"event_type":"price_change","timestamp":"1713398401000","price_changes":[{changes}]}}"#
    )
}

fn make_gamma_events_50_bytes() -> Vec<u8> {
    let tags = ["2", "1", "21", "120", "100328", "1401", "596", "101970"];
    let mut out = String::with_capacity(64 * 1024);
    out.push_str(r#"{"events":["#);
    for i in 0..50usize {
        if i > 0 {
            out.push(',');
        }
        let tid = tags[i % tags.len()];
        let _ = write!(
            out,
            r#"{{"id":"ev-{i:03}","slug":"pm-event-{i:03}","title":"Polymarket Event {i}","volume":"125000.50","volume24hr":"42000.25","liquidity":45000.25,"openInterest":81000.5,"endDate":"2026-12-31T00:00:00Z","tags":[{{"id":"{tid}","slug":"s","label":"Tag{tid}"}}],"markets":[{{"id":"m-{i}-a","groupItemTitle":"Option A","version":"v2","resolutionStatus":"active","active":true,"closed":false,"bestBid":0.61,"bestAsk":0.63,"spread":0.02,"oneDayPriceChange":0.04,"orderPriceMinTickSize":0.001,"outcomes":"[\"Yes\",\"No\"]","outcomePrices":"[\"0.62\",\"0.38\"]","positionIds":"[\"t-{i}-y\",\"t-{i}-n\"]"}},{{"id":"m-{i}-b","groupItemTitle":"Option B","version":"v2","resolutionStatus":"active","active":true,"closed":false,"bestBid":0.37,"bestAsk":0.39,"spread":0.02,"oneDayPriceChange":-0.04,"orderPriceMinTickSize":0.001,"outcomes":"[\"Yes\",\"No\"]","outcomePrices":"[\"0.38\",\"0.62\"]","positionIds":"[\"t-{i}-b-y\",\"t-{i}-b-n\"]"}}]}}"#
        );
    }
    out.push_str(r#"],"next_cursor":"c-50"}"#);
    out.into_bytes()
}

fn make_clob_history_20x500_pages() -> Vec<Vec<u8>> {
    let mut pages = Vec::with_capacity(20);
    for t in 0..20usize {
        let mut out = String::with_capacity(32 * 1024);
        out.push_str(r#"{"data":["#);
        for p in 0..500usize {
            if p > 0 {
                out.push(',');
            }
            let ts = 1_700_000_000i64 + (p as i64) * 60;
            let prob = Decimal::new((2000 + ((t * 31 + p * 7) % 6000)) as i64, 4);
            let _ = write!(
                out,
                r#"{{"timestamp":{ts},"price":{prob},"resolution_seconds":60}}"#
            );
        }
        out.push_str(
            r#"],"pagination":{"limit":500,"offset":0,"has_more":false,"next_cursor":null}}"#,
        );
        pages.push(out.into_bytes());
    }
    pages
}

fn make_clob_trades_500_bytes() -> Vec<u8> {
    let mut out = String::with_capacity(128 * 1024);
    out.push_str(r#"{"data":["#);
    for i in 0..500usize {
        if i > 0 {
            out.push(',');
        }
        let side = if i % 2 == 0 { "BUY" } else { "SELL" };
        let ts = 1_713_398_400i64 + (i as i64);
        let p = Decimal::new((4500 + (i % 1000)) as i64, 4);
        let _ = write!(
            out,
            r#"{{"token_id":"tok-bench-1","condition_id":"0x01471aae5379796e82e11f351b5bd8c2de000000000000000000000000000000","price":{p},"size":25.5,"side":"{side}","timestamp":{ts},"transaction_hash":"0xtx{i:04}"}}"#
        );
    }
    out.push_str(r#"],"pagination":{"limit":500,"offset":0,"has_more":false,"next_cursor":null}}"#);
    out.into_bytes()
}

fn main() {
    PerfSuite::spin_warmup_cpu();
    let mut suite = PerfSuite::new();

    let book_200 = make_book_200_json();
    let pc_10 = make_price_change_10_json();
    let trade_frame = r#"{"event_type":"last_trade_price","asset_id":"tok-bench-1","timestamp":"1713398410000","price":"0.64","size":"150","side":"BUY","transaction_hash":"0xhash1"}"#;
    let leg = make_leg("ev-bench", "m-bench", "tok-bench-1");
    let series_legs = vec![leg.clone(), make_leg("ev-bench", "m-bench", "tok-bench-2")];
    let mut leg_index = AHashMap::new();
    leg_index.insert(SmolStr::new_static("tok-bench-1"), 0);
    leg_index.insert(SmolStr::new_static("tok-bench-2"), 1);

    suite.measure_batched_us(
        "polymarket_ws_decode_book_200_levels_us",
        32,
        32,
        150.0,
        || {
            black_box(decode_order_book_updates(
                black_box(&book_200),
                "tok-bench-1",
            ));
        },
    );

    suite.measure_batched_us(
        "polymarket_ws_decode_price_change_10_us",
        64,
        48,
        25.0,
        || {
            black_box(decode_order_book_updates(black_box(&pc_10), "tok-bench-1"));
        },
    );

    suite.measure_batched_us(
        "polymarket_ws_decode_series_book_200_us",
        32,
        32,
        100.0,
        || {
            black_box(decode_series_updates(
                black_box(&book_200),
                &series_legs,
                &leg_index,
            ));
        },
    );

    suite.measure_batched_us(
        "polymarket_ws_decode_trades_ignore_book_200_us",
        32,
        32,
        60.0,
        || {
            black_box(decode_trade_updates(
                black_box(&book_200),
                "tok-bench-1",
                &leg,
            ));
        },
    );

    suite.measure_batched_us("polymarket_ws_decode_trade_us", 128, 64, 10.0, || {
        black_box(decode_trade_updates(
            black_box(trade_frame),
            "tok-bench-1",
            &leg,
        ));
    });

    let gamma_50 = make_gamma_events_50_bytes();
    suite.measure_batched_us(
        "polymarket_gamma_decode_events_50_us",
        16,
        24,
        1_200.0,
        || {
            black_box(decode_events_page_json(black_box(&gamma_50)).expect("gamma 50"));
        },
    );

    let history_20x500 = make_clob_history_20x500_pages();
    suite.measure_batched_us(
        "polymarket_clob_decode_history_20x500_us",
        8,
        16,
        5_000.0,
        || {
            for page in &history_20x500 {
                black_box(decode_price_history_json(black_box(page)).expect("history"));
            }
        },
    );

    let trades_500 = make_clob_trades_500_bytes();
    suite.measure_batched_us(
        "polymarket_clob_decode_trades_500_us",
        16,
        24,
        1_000.0,
        || {
            black_box(decode_trades_json(black_box(&trades_500), &leg, 500).expect("trades"));
        },
    );

    suite.finish();
}

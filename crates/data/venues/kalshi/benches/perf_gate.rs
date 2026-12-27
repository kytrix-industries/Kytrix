use std::{
    fmt::Write as _,
    hint::black_box,
    time::{Duration, Instant},
};

use ahash::AHashMap;
use aws_lc_rs::{
    encoding::AsDer,
    rsa::{KeyPair as RsaKeyPair, KeySize},
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use data_core::{decimal::Decimal, stream::data_stream_channel, time::UnixMillis};
use futures::FutureExt as _;
use market_model::prediction::{PredictionEventRef, PredictionLegRef, PredictionMarketRef};
use smol_str::SmolStr;
use venue_kalshi::{
    book::{
        DeltaApplyOutcome, KalshiReciprocalBook, apply_ws_delta, apply_ws_snapshot,
        project_delta_update,
    },
    credentials::{KalshiSigner, parse_and_normalize_rsa_key},
    dto::{
        KalshiEventsResponse, KalshiLegSide, WsOrderbookDeltaMsg, WsOrderbookSnapshotMsg,
        kalshi_predict_route, map_event_card,
    },
    ws::WsStreamSink,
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
                route: kalshi_predict_route(),
                event_id: SmolStr::new(event_id),
            },
            market_id: SmolStr::new(market_id),
        },
        leg_id: SmolStr::new(leg_id),
    }
}

fn make_snapshot_json_100() -> String {
    let mut yes = String::new();
    let mut no = String::new();
    for i in 0..50usize {
        if i > 0 {
            yes.push(',');
            no.push(',');
        }
        let yp = Decimal::new((10 + i) as i64, 2);
        let np = Decimal::new((10 + i) as i64, 2);
        let q = Decimal::new((100 + i * 5) as i64, 2);
        let _ = write!(yes, "[\"{yp}\",\"{q}\"]");
        let _ = write!(no, "[\"{np}\",\"{q}\"]");
    }
    format!(
        r#"{{"market_ticker":"KXBENCH-1","yes_dollars_fp":[{yes}],"no_dollars_fp":[{no}],"ts":1760000000}}"#
    )
}

fn make_events_page_json_50() -> Vec<u8> {
    let cats = [
        "Politics",
        "Economics",
        "Financials",
        "Climate and Weather",
        "Tech and Science",
        "Culture",
        "Sports",
        "Crypto",
    ];
    let mut buf = String::with_capacity(64 * 1024);
    buf.push_str(r#"{"events":["#);
    for i in 0..50usize {
        if i > 0 {
            buf.push(',');
        }
        let cat = cats[i % cats.len()];
        let _ = write!(
            buf,
            r#"{{"event_ticker":"KXEV-{i:03}","series_ticker":"KXSER-{i:02}","title":"Prediction Event {i}","category":"{cat}","mutually_exclusive":true,"markets":[{{"ticker":"KXEV-{i:03}-A","yes_sub_title":"Option A","status":"active","yes_bid_dollars":"0.5200","yes_ask_dollars":"0.5400","previous_yes_bid_dollars":"0.4800","previous_yes_ask_dollars":"0.5000","volume_fp":"12000.50","volume_24h_fp":"3400.00","open_interest_fp":"9500.00","price_level_structure":"tapered_deci_cent","price_ranges":[{{"start":"0.0000","end":"0.1000","step":"0.0010"}},{{"start":"0.1000","end":"0.9000","step":"0.0100"}},{{"start":"0.9000","end":"1.0000","step":"0.0010"}}],"close_time":"2026-12-31T23:59:59Z","expected_expiration_time":"2027-01-01T12:00:00Z"}},{{"ticker":"KXEV-{i:03}-B","yes_sub_title":"Option B","status":"active","yes_bid_dollars":"0.2800","yes_ask_dollars":"0.3000","previous_price_dollars":"0.3100","volume_fp":"8500.00","volume_24h_fp":"1200.00","open_interest_fp":"4200.00","price_ranges":[{{"start":"0.0000","end":"1.0000","step":"0.0100"}}],"close_time":"2026-12-31T23:59:59Z"}}]}}"#
        );
    }
    buf.push_str(r#"],"cursor":"next-50"}"#);
    buf.into_bytes()
}

fn generate_test_pem() -> String {
    let kp = RsaKeyPair::generate(KeySize::Rsa2048).expect("generate rsa2048");
    let der = kp.as_der().expect("der");
    let b64 = STANDARD.encode(der.as_ref());
    let mut pem = String::from("-----BEGIN PRIVATE KEY-----\\n");
    for chunk in b64.as_bytes().chunks(64) {
        pem.push_str(std::str::from_utf8(chunk).expect("utf8"));
        pem.push_str("\\n");
    }
    pem.push_str("-----END PRIVATE KEY-----");
    pem
}

fn main() {
    PerfSuite::spin_warmup_cpu();
    let mut suite = PerfSuite::new();

    let snap_json = make_snapshot_json_100();
    let snap_msg: WsOrderbookSnapshotMsg<'_> =
        serde_json::from_str(&snap_json).expect("valid snapshot json");
    let mut snap_book = KalshiReciprocalBook::new();
    let ts = UnixMillis::new(1_760_000_000_000).expect("ts");
    suite.measure_batched_us("kalshi_book_snapshot_100_levels_us", 64, 48, 25.0, || {
        apply_ws_snapshot(&mut snap_book, black_box(&snap_msg), Some(1));
        black_box(snap_book.project_replace_update(KalshiLegSide::Yes, ts));
    });

    let mut delta_book = KalshiReciprocalBook::new();
    apply_ws_snapshot(&mut delta_book, &snap_msg, Some(1));
    let delta_json = r#"{"market_ticker":"KXBENCH-1","price_dollars":"0.3500","delta_fp":"12.50","side":"yes","ts":1760000001}"#;
    let delta_msg: WsOrderbookDeltaMsg<'_> =
        serde_json::from_str(delta_json).expect("valid delta json");
    let mut delta_seq = 1u64;
    suite.measure_batched_us("kalshi_book_delta_apply_project_us", 128, 64, 5.0, || {
        delta_seq += 1;
        if let Some(DeltaApplyOutcome::Applied {
            side,
            price,
            new_quantity,
        }) = apply_ws_delta(&mut delta_book, black_box(&delta_msg), Some(delta_seq))
        {
            black_box(project_delta_update(
                KalshiLegSide::Yes,
                side,
                price,
                new_quantity,
                ts,
            ));
        }
    });

    let ob_snap_frame =
        format!(r#"{{"type":"orderbook_snapshot","sid":7,"seq":1,"msg":{snap_json}}}"#);
    let ob_delta_match_frame = r#"{"type":"orderbook_delta","sid":7,"msg":{"market_ticker":"KXBENCH-1","price_dollars":"0.3500","delta_fp":"5.00","side":"yes","ts":1760000001}}"#;
    let ob_delta_miss_frame = r#"{"type":"ticker","sid":9,"msg":{"market_ticker":"KXOTHER-9","price_dollars":"0.5100","yes_bid_dollars":"0.5000","yes_ask_dollars":"0.5200","ts":1760000002}}"#;
    let (ob_prod, mut ob_rx) = data_stream_channel(1024);
    let mut ob_sink = WsStreamSink::OrderBook {
        target_ticker: SmolStr::new_static("KXBENCH-1"),
        target_side: KalshiLegSide::Yes,
        book: KalshiReciprocalBook::new(),
        active_sid: None,
        needs_replace_emit: false,
        producer: ob_prod,
    };
    let _ = ob_sink.handle_text(&ob_snap_frame, None);
    let _ = ob_rx.recv().now_or_never();
    suite.measure_batched_us("kalshi_ws_decode_ob_delta_match_us", 64, 48, 15.0, || {
        black_box(ob_sink.handle_text(black_box(ob_delta_match_frame), None));
        let _ = ob_rx.recv().now_or_never();
    });

    suite.measure_batched_us("kalshi_ws_decode_ob_delta_miss_us", 128, 64, 5.0, || {
        black_box(ob_sink.handle_text(black_box(ob_delta_miss_frame), None));
    });

    let ticker_frame = r#"{"type":"ticker","sid":2,"msg":{"market_ticker":"KXBENCH-1","price_dollars":"0.5500","yes_bid_dollars":"0.5400","yes_ask_dollars":"0.5600","ts":1760000005}}"#;
    let series_legs = vec![
        (make_leg("EV-1", "KXBENCH-1", "yes"), KalshiLegSide::Yes),
        (make_leg("EV-1", "KXBENCH-1", "no"), KalshiLegSide::No),
        (make_leg("EV-1", "KXBENCH-2", "yes"), KalshiLegSide::Yes),
        (make_leg("EV-1", "KXBENCH-2", "no"), KalshiLegSide::No),
        (make_leg("EV-1", "KXBENCH-3", "yes"), KalshiLegSide::Yes),
        (make_leg("EV-1", "KXBENCH-3", "no"), KalshiLegSide::No),
    ];
    let mut legs_by_ticker = AHashMap::new();
    legs_by_ticker.insert(SmolStr::new_static("KXBENCH-1"), vec![0, 1]);
    legs_by_ticker.insert(SmolStr::new_static("KXBENCH-2"), vec![2, 3]);
    legs_by_ticker.insert(SmolStr::new_static("KXBENCH-3"), vec![4, 5]);
    let (ser_prod, mut ser_rx) = data_stream_channel(1024);
    let mut ser_sink = WsStreamSink::Series {
        legs: series_legs,
        legs_by_ticker,
        producer: ser_prod,
    };
    suite.measure_batched_us("kalshi_ws_decode_ticker_multi_leg_us", 64, 48, 15.0, || {
        black_box(ser_sink.handle_text(black_box(ticker_frame), None));
        let _ = ser_rx.recv().now_or_never();
    });

    let trade_frame = r#"{"type":"trade","sid":3,"msg":{"trade_id":"tr-99","market_ticker":"KXBENCH-1","yes_price_dollars":"0.5900","no_price_dollars":"0.4100","count_fp":"15.00","taker_side":"no","ts":1760000006}}"#;
    let (tr_prod, mut tr_rx) = data_stream_channel(1024);
    let mut tr_sink = WsStreamSink::Trades {
        target_ticker: SmolStr::new_static("KXBENCH-1"),
        leg: make_leg("EV-1", "KXBENCH-1", "yes"),
        side: KalshiLegSide::Yes,
        producer: tr_prod,
    };
    suite.measure_batched_us("kalshi_ws_decode_trade_us", 64, 48, 15.0, || {
        black_box(tr_sink.handle_text(black_box(trade_frame), None));
        let _ = tr_rx.recv().now_or_never();
    });

    let events_bytes = make_events_page_json_50();
    let route = kalshi_predict_route();
    suite.measure_batched_us("kalshi_rest_decode_events_50_us", 32, 32, 800.0, || {
        let resp: KalshiEventsResponse =
            serde_json::from_slice(black_box(&events_bytes)).expect("events json");
        let cards: Vec<_> = resp
            .events
            .iter()
            .filter_map(|raw| map_event_card(&route, raw))
            .collect();
        black_box(cards);
    });

    let test_pem = generate_test_pem();
    let signer = KalshiSigner::from_raw("kalshi-bench-key", &test_pem).expect("signer");
    suite.measure_batched_us("kalshi_rsa_pss_sign_headers_us", 8, 24, 2_500.0, || {
        let headers = signer
            .sign_headers(
                "GET",
                black_box("/trade-api/v2/events?limit=20&status=open"),
                1_760_000_000_123,
            )
            .expect("sign");
        black_box(headers);
    });

    suite.measure_batched_us("kalshi_pem_parse_normalize_us", 8, 24, 1_500.0, || {
        let parsed = parse_and_normalize_rsa_key(black_box(&test_pem)).expect("parse pem");
        black_box(parsed);
    });

    suite.finish();
}

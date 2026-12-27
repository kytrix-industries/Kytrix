use std::{
    fmt::Write as _,
    hint::black_box,
    io::Write as _,
    time::{Duration, Instant},
};

use ahash::AHashMap;
use bytes::{BufMut, Bytes, BytesMut};
use data_core::decimal::Decimal;
use flate2::{Compression, write::GzEncoder};
use http::Method;
use longbridge_proto::quote::{
    Command as QuoteCommand, MultiSecurityRequest, PrePostQuote, PushQuote, PushTrade,
    SecurityCalcIndex, SecurityQuote, Trade, TradeStatus,
};
use market_model::{
    instrument::ListingKey,
    market::TimeFrame,
    venue::{LONGBRIDGE_US, VenueId, VenueRoute},
};
use prost::Message;
use smol_str::SmolStr;
use venue_longbridge::{
    adapter::merge_equity_snapshots,
    auth::sign_request,
    candle_synth::{CandleSynthesizer, MarketCalendar},
    catalog::{parse_nasdaq_listed, parse_other_listed},
    credentials::LongbridgeCredentials,
    protocol::{
        DecodedFrame, FLAG_GZIP, FLAG_VERIFY, MAX_BODY_BYTES, PACKET_TYPE_PUSH, VERIFY_TAIL_BYTES,
        decode_frame_bytes, decode_frame_bytes_into, encode_proto_request, peek_proto_symbol,
    },
};
use zeroize::Zeroizing;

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
        let mut out = String::with_capacity(4096);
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

fn encode_push_frame(flags_extra: u8, cmd: u8, raw_body: &[u8]) -> Bytes {
    let body = if (flags_extra & FLAG_GZIP) != 0 {
        let mut enc = GzEncoder::new(Vec::new(), Compression::default());
        enc.write_all(raw_body).unwrap();
        enc.finish().unwrap()
    } else {
        raw_body.to_vec()
    };
    let tail = if (flags_extra & FLAG_VERIFY) != 0 {
        VERIFY_TAIL_BYTES
    } else {
        0
    };
    let len = body.len();
    let mut buf = BytesMut::with_capacity(5 + len + tail);
    buf.put_u8(PACKET_TYPE_PUSH | flags_extra);
    buf.put_u8(cmd);
    buf.put_u8(((len >> 16) & 0xFF) as u8);
    buf.put_u8(((len >> 8) & 0xFF) as u8);
    buf.put_u8((len & 0xFF) as u8);
    buf.extend_from_slice(&body);
    if tail > 0 {
        buf.extend_from_slice(&[0xCD; VERIFY_TAIL_BYTES]);
    }
    buf.freeze()
}

fn ny_ts(year: i16, month: i8, day: i8, hour: i8, min: i8) -> i64 {
    jiff::civil::Date::new(year, month, day)
        .unwrap()
        .at(hour, min, 0, 0)
        .to_zoned(jiff::tz::TimeZone::get("America/New_York").unwrap())
        .unwrap()
        .timestamp()
        .as_second()
}

fn build_symdir_payloads() -> (String, String) {
    let mut nasdaq = String::with_capacity(5_000 * 64);
    nasdaq.push_str(
        "Symbol|Security Name|Market Category|Test Issue|Financial Status|Round Lot Size|ETF|NextShares\n",
    );
    for i in 0..5_000usize {
        let etf = if i % 10 == 0 { "Y" } else { "N" };
        let _ = writeln!(
            nasdaq,
            "NQ{i:04}|Nasdaq Sample Corp #{i} Common Stock|Q|N|N|100|{etf}|N"
        );
    }
    nasdaq.push_str("File Creation Time: 070220261800|||||||\n");

    let exchanges = ["N", "A", "P", "Z", "V", "F"];
    let mut other = String::with_capacity(5_000 * 64);
    other.push_str(
        "ACT Symbol|Security Name|Exchange|CQS Symbol|ETF|Round Lot Size|Test Issue|NASDAQ Symbol\n",
    );
    for i in 0..5_000usize {
        let ex = exchanges[i % exchanges.len()];
        let etf = if i % 8 == 0 { "Y" } else { "N" };
        let _ = writeln!(
            other,
            "OT{i:04}-A|Other Listed Equity #{i}|{ex}|OT{i:04}.A|{etf}|100|N|OT{i:04}"
        );
    }
    other.push_str("File Creation Time: 070220261800|||||||\n");

    (nasdaq, other)
}

fn build_batch_snapshots_fixture() -> (
    AHashMap<SmolStr, ListingKey>,
    Vec<SecurityQuote>,
    Vec<SecurityCalcIndex>,
) {
    let route = VenueRoute::new_static(VenueId::Longbridge, LONGBRIDGE_US);
    let ts = ny_ts(2026, 7, 2, 10, 30);
    let mut map = AHashMap::with_capacity(500);
    let mut quotes = Vec::with_capacity(500);
    let mut calcs = Vec::with_capacity(500);

    for i in 0..500usize {
        let native = SmolStr::new(format!("SYM{i:03}.US"));
        let key = ListingKey::new(route.clone(), format!("SYM{i:03}/USD"));
        map.insert(native.clone(), key);
        let base_px = 50 + (i as i64 % 400);
        quotes.push(SecurityQuote {
            symbol: native.to_string(),
            last_done: format!("{base_px}.25"),
            prev_close: format!("{base_px}.00"),
            open: format!("{base_px}.10"),
            high: format!("{}.80", base_px + 1),
            low: format!("{}.90", base_px - 1),
            timestamp: ts,
            volume: 100_000 + (i as i64) * 137,
            turnover: format!("{}.50", base_px * 100_000),
            trade_status: TradeStatus::Normal as i32,
            pre_market_quote: if i % 4 == 0 {
                Some(PrePostQuote {
                    last_done: format!("{base_px}.15"),
                    timestamp: ts - 3600,
                    volume: 2_500,
                    turnover: "125000.00".to_owned(),
                    high: format!("{base_px}.30"),
                    low: format!("{base_px}.05"),
                    prev_close: format!("{base_px}.00"),
                })
            } else {
                None
            },
            ..SecurityQuote::default()
        });
        calcs.push(SecurityCalcIndex {
            symbol: native.to_string(),
            last_done: format!("{base_px}.25"),
            change_rate: "0.50".to_owned(),
            volume: 100_000 + (i as i64) * 137,
            turnover: format!("{}.50", base_px * 100_000),
            turnover_rate: "0.015".to_owned(),
            total_market_value: "125000000000".to_owned(),
            volume_ratio: "1.35".to_owned(),
            ..SecurityCalcIndex::default()
        });
    }

    (map, quotes, calcs)
}

fn main() {
    PerfSuite::spin_warmup_cpu();
    let mut suite = PerfSuite::new();

    let pq = PushQuote {
        symbol: "AAPL.US".to_owned(),
        sequence: 987_654,
        last_done: "215.42".to_owned(),
        open: "213.80".to_owned(),
        high: "216.10".to_owned(),
        low: "213.20".to_owned(),
        timestamp: ny_ts(2026, 7, 2, 10, 15),
        volume: 12_345_678,
        turnover: "2650000000.00".to_owned(),
        current_volume: 400,
        current_turnover: "86168.00".to_owned(),
        ..PushQuote::default()
    };
    let plain_push_frame =
        encode_push_frame(0, QuoteCommand::PushQuoteData as u8, &pq.encode_to_vec());
    suite.measure_batched_us("lb_protocol_decode_push_plain_us", 256, 64, 10.0, || {
        let decoded = decode_frame_bytes(black_box(plain_push_frame.clone())).unwrap();
        if let DecodedFrame::Push { body, .. } = decoded {
            let sym = peek_proto_symbol(&body).unwrap();
            black_box(sym);
        }
    });

    let trade_base_ts = ny_ts(2026, 7, 2, 10, 15);
    let pt = PushTrade {
        symbol: "NVDA.US".to_owned(),
        sequence: 1_234_567,
        trade: (0..50i64)
            .map(|i| Trade {
                price: format!("{}.{:02}", 130 + (i % 5), (i * 7) % 100),
                volume: 100 + i * 10,
                timestamp: trade_base_ts + i,
                trade_type: String::new(),
                direction: if i % 2 == 0 { 2 } else { 1 },
                trade_session: 0,
            })
            .collect(),
    };
    let gzip_verify_frame = encode_push_frame(
        FLAG_GZIP | FLAG_VERIFY,
        QuoteCommand::PushTradeData as u8,
        &pt.encode_to_vec(),
    );
    let mut inflate_buf = Vec::new();
    suite.measure_batched_us(
        "lb_protocol_decode_push_gzip_verify_us",
        64,
        48,
        250.0,
        || {
            let decoded = decode_frame_bytes_into(
                black_box(gzip_verify_frame.clone()),
                &mut inflate_buf,
                MAX_BODY_BYTES,
            )
            .unwrap();
            black_box(decoded);
        },
    );

    let multi_req = MultiSecurityRequest {
        symbol: (0..500usize).map(|i| format!("SYM{i:03}.US")).collect(),
    };
    suite.measure_batched_us(
        "lb_protocol_encode_proto_request_us",
        128,
        64,
        150.0,
        || {
            let frame = encode_proto_request(
                QuoteCommand::QuerySecurityQuote as u8,
                42,
                30_000,
                black_box(&multi_req),
            )
            .unwrap();
            black_box(frame);
        },
    );

    let calendar = MarketCalendar::from_yyyymmdd(&["20260703".to_owned()]);
    let intra_base = ny_ts(2026, 7, 2, 10, 0);
    let intra_ticks: Vec<(i64, Decimal, Decimal)> = (0..1_000usize)
        .map(|i| {
            (
                intra_base + (i as i64 % 55),
                Decimal::new(15_000 + (i as i64 % 100), 2),
                Decimal::from(10 + (i as i64 % 50)),
            )
        })
        .collect();
    suite.measure_batched_us("lb_candle_synth_apply_trade_1000_us", 64, 48, 300.0, || {
        let mut synth = CandleSynthesizer::new(TimeFrame::Minute1, calendar.clone());
        let mut count = 0usize;
        for &(ts, px, vol) in black_box(&intra_ticks) {
            count += synth.apply_trade(ts, px, vol, "").len();
        }
        black_box(count);
    });

    let dst_spring_start = ny_ts(2026, 3, 8, 1, 0);
    let dst_fall_start = ny_ts(2026, 11, 1, 0, 0);
    let half_day_start = ny_ts(2026, 7, 3, 12, 0);
    let mut dst_rollover_ts = Vec::with_capacity(100);
    for i in 0..40i64 {
        dst_rollover_ts.push(dst_spring_start + i * 300);
    }
    for i in 0..40i64 {
        dst_rollover_ts.push(dst_fall_start + i * 300);
    }
    for i in 0..20i64 {
        dst_rollover_ts.push(half_day_start + i * 300);
    }
    let px = Decimal::new(18_525, 2);
    let vol = Decimal::from(25);
    suite.measure_batched_us(
        "lb_candle_synth_dst_rollover_100_us",
        32,
        32,
        1_000.0,
        || {
            let mut synth = CandleSynthesizer::new(TimeFrame::Minute5, calendar.clone());
            let mut emitted = 0usize;
            for &ts in black_box(&dst_rollover_ts) {
                emitted += synth.apply_trade(ts, px, vol, "").len();
            }
            black_box(emitted);
        },
    );

    let (native_map, quotes_500, calcs_500) = build_batch_snapshots_fixture();
    suite.measure_batched_us(
        "lb_batch_equity_snapshots_parse_500_us",
        32,
        32,
        3_000.0,
        || {
            let snaps = merge_equity_snapshots(
                black_box(&native_map),
                black_box(&quotes_500),
                black_box(&calcs_500),
            );
            black_box(snaps);
        },
    );

    let (nasdaq_text, other_text) = build_symdir_payloads();
    suite.measure_batched_us("lb_catalog_parse_symdir_10k_us", 8, 24, 10_000.0, || {
        let a = parse_nasdaq_listed(black_box(&nasdaq_text));
        let b = parse_other_listed(black_box(&other_text));
        black_box((a.len(), b.len()));
    });

    let creds = LongbridgeCredentials {
        app_key: Zeroizing::new("us_bench_app_key_123456".to_owned()),
        app_secret: Zeroizing::new("us_bench_secret_key_abcdef0123456789".to_owned()),
        access_token: Zeroizing::new("us_bench_access_token_xyz987654321".to_owned()),
    };
    let sign_body = br#"{"symbol":"AAPL.US","count":100}"#;
    suite.measure_batched_us("lb_auth_sign_request_us", 256, 64, 50.0, || {
        let headers = sign_request(
            black_box(&Method::POST),
            black_box("/v1/socket/token"),
            black_box("region=us&codec=1"),
            black_box(sign_body),
            black_box(&creds),
            black_box(1_750_000_123),
        )
        .unwrap();
        black_box(headers);
    });

    suite.finish();
}

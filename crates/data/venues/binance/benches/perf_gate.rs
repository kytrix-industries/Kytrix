use std::{
    fmt::Write as _,
    hint::black_box,
    time::{Duration, Instant},
};

use data_core::time::UnixMillis;
use market_model::{
    instrument::ListingKey,
    venue::{BINANCE_SPOT, BINANCE_USD_M_PERP, VenueId, VenueRoute},
};
use venue_binance::{
    endpoints::{BinanceScope, CatalogIndex},
    rest::{
        parse_all_tickers_body, parse_exchange_info_catalog, parse_rest_depth, parse_rest_klines,
    },
    ws::{
        DepthSyncEngine, binance_ws_matches_filter, parse_ws_depth, parse_ws_force_order,
        parse_ws_kline, parse_ws_ticker, parse_ws_trade,
    },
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

fn make_levels_json(count: usize, base_price: u64, ascending: bool) -> String {
    let mut out = String::with_capacity(count * 26);
    out.push('[');
    for i in 0..count {
        if i > 0 {
            out.push(',');
        }
        let p = if ascending {
            base_price + (i as u64)
        } else {
            base_price - (i as u64)
        };
        let _ = write!(out, "[\"{p}.50\",\"{}.2500\"]", (i % 9) + 1);
    }
    out.push(']');
    out
}

fn make_depth_ws_spot(levels_per_side: usize) -> String {
    let bids = make_levels_json(levels_per_side, 60_000, false);
    let asks = make_levels_json(levels_per_side, 60_001, true);
    format!(
        r#"{{"e":"depthUpdate","E":1700000000100,"s":"BTCUSDT","U":1001,"u":1005,"b":{bids},"a":{asks}}}"#
    )
}

fn make_depth_ws_perp(levels_per_side: usize) -> String {
    let bids = make_levels_json(levels_per_side, 60_000, false);
    let asks = make_levels_json(levels_per_side, 60_001, true);
    format!(
        r#"{{"stream":"btcusdt@depth@100ms","data":{{"e":"depthUpdate","E":1700000000100,"s":"BTCUSDT","U":1001,"u":1005,"pu":1000,"b":{bids},"a":{asks}}}}}"#
    )
}

fn make_rest_depth_json(levels_per_side: usize) -> Vec<u8> {
    let bids = make_levels_json(levels_per_side, 60_000, false);
    let asks = make_levels_json(levels_per_side, 60_001, true);
    format!(r#"{{"lastUpdateId":50000,"E":1700000000100,"bids":{bids},"asks":{asks}}}"#)
        .into_bytes()
}

fn make_exchange_info_json(count: usize, is_perp: bool) -> Vec<u8> {
    let mut out = String::with_capacity(count * 220);
    out.push_str("{\"symbols\":[");
    for i in 0..count {
        if i > 0 {
            out.push(',');
        }
        if is_perp {
            let _ = write!(
                out,
                r#"{{"symbol":"SYM{i:03}USDT","status":"TRADING","baseAsset":"SYM{i:03}","quoteAsset":"USDT","marginAsset":"USDT","contractType":"PERPETUAL","filters":[{{"filterType":"PRICE_FILTER","tickSize":"0.01"}},{{"filterType":"LOT_SIZE","stepSize":"0.001"}}]}}"#
            );
        } else {
            let _ = write!(
                out,
                r#"{{"symbol":"SYM{i:03}USDT","status":"TRADING","baseAsset":"SYM{i:03}","quoteAsset":"USDT","filters":[{{"filterType":"PRICE_FILTER","tickSize":"0.01"}},{{"filterType":"LOT_SIZE","stepSize":"0.001"}}]}}"#
            );
        }
    }
    out.push_str("]}");
    out.into_bytes()
}

fn make_klines_json(count: usize) -> Vec<u8> {
    let mut out = String::with_capacity(count * 120);
    out.push('[');
    for i in 0..count {
        if i > 0 {
            out.push(',');
        }
        let open_ts = 1_700_000_000_000i64 + (i as i64) * 60_000;
        let close_ts = open_ts + 59_999;
        let _ = write!(
            out,
            r#"[{open_ts},"50000.25","50120.50","49980.10","50050.75","123.456",{close_ts},"6172800.12",42,"60.1","3005000.0","0"]"#
        );
    }
    out.push(']');
    out.into_bytes()
}

fn make_all_tickers_json(count: usize) -> Vec<u8> {
    let mut out = String::with_capacity(count * 160);
    out.push('[');
    for i in 0..count {
        if i > 0 {
            out.push(',');
        }
        let _ = write!(
            out,
            r#"{{"symbol":"SYM{i:03}USDT","openPrice":"100.50","highPrice":"105.25","lowPrice":"98.10","lastPrice":"102.75","volume":"12345.67","quoteVolume":"1268517.59","closeTime":1700000009000}}"#
        );
    }
    out.push(']');
    out.into_bytes()
}

fn main() {
    PerfSuite::spin_warmup_cpu();
    let mut suite = PerfSuite::new();

    let spot_route = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    let perp_route = VenueRoute::new_static(VenueId::Binance, BINANCE_USD_M_PERP);
    let spot_btc = ListingKey::new(spot_route.clone(), "BTC/USDT");
    let perp_btc = ListingKey::new(perp_route, "BTC/USDT:USDT");

    let spot_depth_100 = make_depth_ws_spot(50);
    suite.measure_batched_us("binance_ws_depth_delta_100_spot_us", 64, 48, 80.0, || {
        let mut eng = DepthSyncEngine::new(BinanceScope::Spot, 1000);
        let upd = parse_ws_depth(
            BinanceScope::Spot,
            black_box(&spot_depth_100),
            "BTCUSDT",
            &spot_btc,
        )
        .unwrap();
        black_box(eng.apply(upd));
    });

    let perp_depth_100 = make_depth_ws_perp(50);
    suite.measure_batched_us("binance_ws_depth_delta_100_perp_us", 64, 48, 80.0, || {
        let mut eng = DepthSyncEngine::new(BinanceScope::UsdMPerp, 1000);
        let upd = parse_ws_depth(
            BinanceScope::UsdMPerp,
            black_box(&perp_depth_100),
            "BTCUSDT",
            &perp_btc,
        )
        .unwrap();
        black_box(eng.apply(upd));
    });

    suite.measure_batched_us("binance_ws_depth_unmatched_skip_us", 128, 64, 2.0, || {
        let spot_miss = binance_ws_matches_filter(
            BinanceScope::Spot,
            black_box(&spot_depth_100),
            "ethusdt@depth@100ms",
            "depthUpdate",
            Some("ETHUSDT"),
            1,
        );
        let perp_miss = binance_ws_matches_filter(
            BinanceScope::UsdMPerp,
            black_box(&perp_depth_100),
            "ethusdt@depth@100ms",
            "depthUpdate",
            Some("ETHUSDT"),
            1,
        );
        black_box((spot_miss, perp_miss));
    });

    let agg_trade_spot = r#"{"e":"aggTrade","E":1700000000100,"s":"BTCUSDT","a":123456789,"p":"60123.45","q":"0.2500","T":1700000000099,"m":true}"#;
    suite.measure_batched_us("binance_ws_agg_trade_decode_us", 128, 64, 5.0, || {
        let trade =
            parse_ws_trade(BinanceScope::Spot, black_box(agg_trade_spot), "BTCUSDT").unwrap();
        black_box(trade);
    });

    let kline_spot = r#"{"e":"kline","E":1700000000100,"s":"BTCUSDT","k":{"t":1700000000000,"T":1700000059999,"s":"BTCUSDT","i":"1m","o":"60000.50","c":"60120.25","h":"60200.00","l":"59950.10","v":"15.432","q":"927512.34","x":false}}"#;
    suite.measure_batched_us("binance_ws_kline_decode_us", 128, 64, 8.0, || {
        let candle =
            parse_ws_kline(BinanceScope::Spot, black_box(kline_spot), "BTCUSDT", "1m").unwrap();
        black_box(candle);
    });

    let ticker_spot = r#"{"e":"24hrTicker","E":1700000000100,"s":"BTCUSDT","o":"59000.00","h":"61500.00","l":"58500.00","c":"60123.45","v":"25432.10","q":"1528450123.45"}"#;
    suite.measure_batched_us("binance_ws_ticker_decode_us", 128, 64, 8.0, || {
        let ticker = parse_ws_ticker(
            BinanceScope::Spot,
            black_box(ticker_spot),
            "BTCUSDT",
            &spot_btc,
        )
        .unwrap();
        black_box(ticker);
    });

    let mut force_catalog = CatalogIndex::with_capacities(0, 8);
    force_catalog.insert(perp_btc.clone(), "BTCUSDT", true);
    let force_order_msg = r#"{"stream":"!forceOrder@arr","data":{"e":"forceOrder","E":1700000000100,"o":{"s":"BTCUSDT","S":"SELL","o":"LIMIT","f":"IOC","q":"1.500","p":"59800.00","ap":"59845.50","X":"FILLED","l":"1.500","z":"1.500","T":1700000000095}}}"#;
    suite.measure_batched_us("binance_ws_force_order_decode_us", 128, 64, 8.0, || {
        let fo = parse_ws_force_order(black_box(force_order_msg), &force_catalog).unwrap();
        black_box(fo);
    });

    let rest_depth_1000 = make_rest_depth_json(500);
    let fallback_ts = UnixMillis::new(1_700_000_000_000).unwrap();
    suite.measure_batched_us("binance_rest_depth_snapshot_1000_us", 32, 32, 800.0, || {
        let snap = parse_rest_depth(
            spot_btc.clone(),
            500,
            black_box(&rest_depth_1000),
            fallback_ts,
        )
        .unwrap();
        black_box(snap);
    });

    let spot_ex = make_exchange_info_json(250, false);
    let perp_ex = make_exchange_info_json(250, true);
    suite.measure_batched_us("binance_rest_exchange_info_500_us", 16, 24, 3_000.0, || {
        let (cat, idx) =
            parse_exchange_info_catalog(black_box(&spot_ex), black_box(&perp_ex)).unwrap();
        black_box((
            cat.listings.len(),
            idx.resolve_native(&spot_route, "SYM000USDT"),
        ));
    });

    let klines_1000 = make_klines_json(1000);
    suite.measure_batched_us("binance_rest_klines_1000_us", 16, 24, 1_500.0, || {
        let candles = parse_rest_klines(black_box(&klines_1000), 1_800_000_000_000).unwrap();
        black_box(candles);
    });

    let (_, ticker_index) = parse_exchange_info_catalog(&spot_ex, &perp_ex).unwrap();
    let all_tickers_250 = make_all_tickers_json(250);
    suite.measure_batched_us("binance_rest_all_tickers_250_us", 32, 32, 600.0, || {
        let tickers = parse_all_tickers_body(
            BinanceScope::Spot,
            black_box(&all_tickers_250),
            &ticker_index,
        )
        .unwrap();
        black_box(tickers);
    });

    suite.finish();
}

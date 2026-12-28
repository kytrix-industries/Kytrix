use std::{
    fmt::Write as _,
    hint::black_box,
    io::Write as _,
    time::{Duration, Instant},
};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use data_core::address::EvmAddress;
use flate2::{Compression, write::DeflateEncoder};
use market_model::venue::{HYPERLIQUID_CORE_PERP, HYPERLIQUID_CORE_SPOT, VenueId, VenueRoute};
use venue_hyperliquid::{
    config::HYPERLIQUID_OUTCOME_CORE,
    perf::{
        BenchFastCtxRunner, bench_build_catalog, bench_decode_all_dexs_clearinghouse,
        bench_decode_l2_book, bench_decode_trades, bench_decode_twap_states, bench_map_user_fills,
        bench_ws_demux_filter,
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

fn make_mixed_ws_frames_100() -> Vec<String> {
    let mut frames = Vec::with_capacity(100);
    for i in 0..100usize {
        let coin = if i % 5 == 0 { "BTC" } else { "ETH" };
        let frame = match i % 6 {
            0 => format!(
                r#"{{"channel":"l2Book","data":{{"coin":"{coin}","time":1700000000000,"levels":[[{{"px":"68000.5","sz":"1.2"}}],[{{"px":"68001.0","sz":"0.8"}}]]}}}}"#
            ),
            1 => format!(
                r#"{{"channel":"trades","data":[{{"coin":"{coin}","side":"B","px":"68000.5","sz":"0.1","time":1700000000100,"tid":{i}}}]}}"#
            ),
            2 => format!(
                r#"{{"channel":"activeAssetCtx","data":{{"coin":"{coin}","ctx":{{"prevDayPx":"65000.0","markPx":"68000.5"}}}}}}"#
            ),
            3 => format!(
                r#"{{"channel":"candle","data":{{"t":1700000000000,"T":1700000059999,"s":"{coin}","i":"1m","o":"68000","h":"68100","l":"67900","c":"68050","v":"12.5"}}}}"#
            ),
            4 => String::from(r#"{"channel":"pong"}"#),
            _ => String::from(
                r#"{"channel":"allMids","data":{"mids":{"BTC":"68000.5","ETH":"3200.25","SOL":"150.1"}}}"#,
            ),
        };
        frames.push(frame);
    }
    frames
}

fn make_l2_book_20_frame() -> String {
    let mut out = String::with_capacity(4096);
    out.push_str(r#"{"channel":"l2Book","data":{"coin":"BTC","time":1700000000123,"levels":[["#);
    for i in 0..20usize {
        if i > 0 {
            out.push(',');
        }
        let _ = write!(
            out,
            r#"{{"px":"{:.1}","sz":"{:.4}","n":{}}}"#,
            68000.0 - (i as f64) * 0.5,
            1.25 + (i as f64) * 0.15,
            i + 1
        );
    }
    out.push_str("],[");
    for i in 0..20usize {
        if i > 0 {
            out.push(',');
        }
        let _ = write!(
            out,
            r#"{{"px":"{:.1}","sz":"{:.4}","n":{}}}"#,
            68000.5 + (i as f64) * 0.5,
            0.95 + (i as f64) * 0.12,
            i + 1
        );
    }
    out.push_str("]]}}");
    out
}

fn make_trades_batch_50_frame() -> String {
    let mut out = String::with_capacity(8192);
    out.push_str(r#"{"channel":"trades","data":["#);
    for i in 0..50usize {
        if i > 0 {
            out.push(',');
        }
        let side = if i % 2 == 0 { "B" } else { "A" };
        let _ = write!(
            out,
            r#"{{"coin":"BTC","side":"{side}","px":"{:.1}","sz":"{:.4}","time":{},"tid":{}}}"#,
            68000.0 + ((i % 10) as f64) * 0.5,
            0.01 + (i as f64) * 0.005,
            1_700_000_000_000i64 + (i as i64) * 10,
            1_000_000 + i as u64
        );
    }
    out.push_str("]}");
    out
}

fn make_fast_asset_ctxs_500_frame() -> String {
    let mut inner = String::with_capacity(32_768);
    inner.push('{');
    for i in 0..500usize {
        if i > 0 {
            inner.push(',');
        }
        let _ = write!(
            inner,
            r#""COIN{i:03}":{{"markPx":"{:.4}","midPx":"{:.4}"}}"#,
            10.0 + (i as f64) * 1.37,
            10.01 + (i as f64) * 1.37
        );
    }
    inner.push('}');
    let mut enc = DeflateEncoder::new(Vec::new(), Compression::default());
    enc.write_all(inner.as_bytes()).unwrap();
    let compressed = enc.finish().unwrap();
    let b64 = STANDARD.encode(&compressed);
    format!(r#"{{"channel":"fastAssetCtxs","data":"{b64}"}}"#)
}

struct CatalogFixtures {
    perp_meta: String,
    spot_meta: String,
    dex_metas: Vec<(&'static str, String)>,
    outcome_meta: String,
    outcome_templates: String,
}

fn make_catalog_fixtures() -> CatalogFixtures {
    let mut perp_meta = String::with_capacity(16_384);
    perp_meta.push_str(r#"{"universe":["#);
    for i in 0..200usize {
        if i > 0 {
            perp_meta.push(',');
        }
        let delisted = if i == 199 { "true" } else { "false" };
        let _ = write!(
            perp_meta,
            r#"{{"name":"PERP{i:03}","szDecimals":{},"isDelisted":{delisted}}}"#,
            i % 5
        );
    }
    perp_meta.push_str("]}");

    let mut spot_meta = String::with_capacity(32_768);
    spot_meta.push_str(r#"{"tokens":[{"name":"USDC","szDecimals":8,"index":0}"#);
    for i in 1..=150usize {
        let _ = write!(
            spot_meta,
            r#",{{"name":"TOK{i:03}","szDecimals":{},"index":{i}}}"#,
            i % 4
        );
    }
    spot_meta.push_str(r#"],"universe":["#);
    for i in 1..=150usize {
        if i > 1 {
            spot_meta.push(',');
        }
        let _ = write!(
            spot_meta,
            r#"{{"tokens":[{i},0],"name":"@{i}","index":{i}}}"#
        );
    }
    spot_meta.push_str("]}");

    let dex_names = ["xyza", "beta", "gamm", "delt"];
    let mut dex_metas = Vec::with_capacity(dex_names.len());
    for dex in dex_names {
        let mut s = String::with_capacity(2048);
        s.push_str(r#"{"universe":["#);
        for i in 0..25usize {
            if i > 0 {
                s.push(',');
            }
            let _ = write!(
                s,
                r#"{{"name":"{dex}:EQ{i:02}","szDecimals":2,"isDelisted":false}}"#
            );
        }
        s.push_str("]}");
        dex_metas.push((dex, s));
    }

    let mut outcome_meta = String::with_capacity(32_768);
    outcome_meta.push_str(r#"{"outcomes":["#);
    for i in 0..100usize {
        if i > 0 {
            outcome_meta.push(',');
        }
        let tpl = (i % 10) + 1;
        let _ = write!(
            outcome_meta,
            r#"{{"outcome":{},"name":"template:tpl{tpl}","description":"competition:NBA|participantA:TeamA{i}|participantB:TeamB{i}|expiry:20261201-1200","sideSpecs":[{{"name":"Yes"}},{{"name":"No"}}],"quoteToken":"USDC"}}"#,
            30_000 + i
        );
    }
    outcome_meta.push_str(r#"],"questions":[]}"#);

    let mut outcome_templates = String::with_capacity(1024);
    outcome_templates.push('[');
    for i in 1..=10usize {
        if i > 1 {
            outcome_templates.push(',');
        }
        let _ = write!(
            outcome_templates,
            r#"{{"id":"tpl{i}","name":"{{participantA}} vs {{participantB}} #{i}"}}"#
        );
    }
    outcome_templates.push(']');

    CatalogFixtures {
        perp_meta,
        spot_meta,
        dex_metas,
        outcome_meta,
        outcome_templates,
    }
}

fn make_user_fills_2000_json() -> String {
    let mut out = String::with_capacity(512 * 1024);
    out.push('[');
    for i in 0..2_000usize {
        if i > 0 {
            out.push(',');
        }
        let coin_idx = i % 200;
        let side = if i % 2 == 0 { "B" } else { "A" };
        let dir = if i % 2 == 0 {
            "Open Long"
        } else {
            "Close Long"
        };
        let _ = write!(
            out,
            r#"{{"coin":"PERP{coin_idx:03}","px":"123.45","sz":"0.5","side":"{side}","time":{},"startPosition":"1.0","dir":"{dir}","closedPnl":"2.5","hash":"0x000000000000000000000000000000000000000000000000000000000000{i:04x}","oid":{},"crossed":true,"fee":"0.05","feeToken":"USDC","tid":{}}}"#,
            1_700_000_000_000i64 + (i as i64) * 100,
            10_000 + i as u64,
            500_000 + i as u64
        );
    }
    out.push(']');
    out
}

fn make_all_dexs_clearinghouse_50_frame() -> String {
    let mut out = String::with_capacity(32_768);
    out.push_str(
        r#"{"channel":"allDexsClearinghouseState","data":{"user":"0x1111111111111111111111111111111111111111","clearinghouseStates":["#,
    );
    let dexs = ["", "xyza", "beta", "gamm", "delt"];
    for (d_idx, dex) in dexs.iter().enumerate() {
        if d_idx > 0 {
            out.push(',');
        }
        let _ = write!(
            out,
            r#"["{dex}",{{"marginSummary":{{"accountValue":"50000.0","totalNtlPos":"120000.0","totalRawUsd":"40000.0","totalMarginUsed":"8000.0"}},"crossMarginSummary":{{"accountValue":"49000.0","totalNtlPos":"110000.0","totalRawUsd":"39000.0","totalMarginUsed":"7500.0"}},"crossMaintenanceMarginUsed":"1200.0","withdrawable":"42000.0","assetPositions":["#
        );
        for p in 0..10usize {
            if p > 0 {
                out.push(',');
            }
            let coin = if dex.is_empty() {
                format!("PERP{p:03}")
            } else {
                format!("EQ{p:02}")
            };
            let szi = if p % 2 == 0 { "2.5" } else { "-1.75" };
            let _ = write!(
                out,
                r#"{{"position":{{"coin":"{coin}","szi":"{szi}","entryPx":"100.0","positionValue":"255.0","unrealizedPnl":"5.0","returnOnEquity":"0.05","liquidationPx":"50.0","marginUsed":"25.0","maxLeverage":20,"leverage":{{"type":"cross","value":10}},"cumFunding":{{"allTime":"-1.25","sinceOpen":"-0.45","sinceChange":"-0.1"}}}}}}"#
            );
        }
        out.push_str("]}]");
    }
    out.push_str("]}}");
    out
}

fn make_twap_states_50_frame() -> String {
    let mut out = String::with_capacity(16_384);
    out.push_str(
        r#"{"channel":"twapStates","data":{"dex":"","user":"0x1111111111111111111111111111111111111111","states":["#,
    );
    for i in 0..50usize {
        if i > 0 {
            out.push(',');
        }
        let side = if i % 2 == 0 { "B" } else { "A" };
        let reduce_only = if i % 3 == 0 { "true" } else { "false" };
        let randomize = if i % 2 == 0 { "true" } else { "false" };
        let _ = write!(
            out,
            r#"[{},{{"coin":"PERP{:03}","user":"0x1111111111111111111111111111111111111111","side":"{side}","sz":"10.0","executedSz":"2.5","executedNtl":"2500.5","minutes":60,"reduceOnly":{reduce_only},"randomize":{randomize},"timestamp":{}}}]"#,
            90_000 + i as u64,
            i % 200,
            1_700_000_000_000i64 + (i as i64) * 1_000
        );
    }
    out.push_str("]}}");
    out
}

fn main() {
    PerfSuite::spin_warmup_cpu();
    let mut suite = PerfSuite::new();

    let mixed_frames = make_mixed_ws_frames_100();
    let mixed_refs: Vec<&str> = mixed_frames.iter().map(String::as_str).collect();
    suite.measure_batched_us("hl_ws_demux_extract_channel_us", 128, 64, 25.0, || {
        let matched = bench_ws_demux_filter(black_box(&mixed_refs), black_box("BTC"));
        black_box(matched);
    });

    let l2_frame = make_l2_book_20_frame();
    suite.measure_batched_us("hl_wire_decode_l2_book_20_us", 128, 64, 30.0, || {
        let book = bench_decode_l2_book(black_box(l2_frame.as_str()), 20).unwrap();
        black_box(book);
    });

    let trades_frame = make_trades_batch_50_frame();
    suite.measure_batched_us("hl_wire_decode_trades_batch_50_us", 64, 64, 60.0, || {
        let trades = bench_decode_trades(black_box(trades_frame.as_str()));
        black_box(trades);
    });

    let fast_ctx_frame = make_fast_asset_ctxs_500_frame();
    let mut fast_runner = BenchFastCtxRunner::new();
    let _ = fast_runner.apply_ws_frame(fast_ctx_frame.as_str());
    suite.measure_batched_us(
        "hl_wire_decode_fast_asset_ctxs_500_us",
        32,
        64,
        750.0,
        || {
            let n = fast_runner.apply_ws_frame(black_box(fast_ctx_frame.as_str()));
            black_box(n);
        },
    );

    let fixtures = make_catalog_fixtures();
    let dex_refs: Vec<(&str, &str)> = fixtures
        .dex_metas
        .iter()
        .map(|(k, v)| (*k, v.as_str()))
        .collect();
    let (_, catalog) = bench_build_catalog(
        &fixtures.perp_meta,
        &fixtures.spot_meta,
        &dex_refs,
        &fixtures.outcome_meta,
        &fixtures.outcome_templates,
    )
    .unwrap();

    let address = EvmAddress::parse("0x1111111111111111111111111111111111111111").unwrap();
    let routes = vec![
        VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP),
        VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_SPOT),
        VenueRoute::new_static(VenueId::Hyperliquid, "perp-dex/xyza"),
        VenueRoute::new_static(VenueId::Hyperliquid, "perp-dex/beta"),
        VenueRoute::new_static(VenueId::Hyperliquid, "perp-dex/gamm"),
        VenueRoute::new_static(VenueId::Hyperliquid, "perp-dex/delt"),
        VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_OUTCOME_CORE),
    ];

    let fills_json = make_user_fills_2000_json();
    suite.measure_batched_us("hl_wallet_map_user_fills_2000_us", 16, 32, 6_000.0, || {
        let fills = bench_map_user_fills(
            black_box(&catalog),
            address,
            black_box(&routes),
            black_box(fills_json.as_str()),
        )
        .unwrap();
        black_box(fills);
    });

    let all_dexs_frame = make_all_dexs_clearinghouse_50_frame();
    suite.measure_batched_us("hl_wallet_all_dexs_clearinghouse_us", 32, 64, 250.0, || {
        let st = bench_decode_all_dexs_clearinghouse(
            black_box(&catalog),
            black_box(&routes),
            black_box(all_dexs_frame.as_str()),
        )
        .unwrap();
        black_box(st);
    });

    suite.measure_batched_us("hl_catalog_build_full_us", 16, 32, 2_200.0, || {
        let built = bench_build_catalog(
            black_box(&fixtures.perp_meta),
            black_box(&fixtures.spot_meta),
            black_box(&dex_refs),
            black_box(&fixtures.outcome_meta),
            black_box(&fixtures.outcome_templates),
        )
        .unwrap();
        black_box(built.0);
    });

    let _ = fast_runner.apply_ws_frame_gated(&catalog, fast_ctx_frame.as_str());
    suite.measure_batched_us(
        "hl_wire_decode_fast_asset_ctxs_500_noop_us",
        32,
        64,
        750.0,
        || {
            let emitted = fast_runner
                .apply_ws_frame_gated(black_box(&catalog), black_box(fast_ctx_frame.as_str()));
            assert_eq!(emitted, 0);
            black_box(emitted);
        },
    );

    let twap_states_frame = make_twap_states_50_frame();
    suite.measure_batched_us("hl_wire_decode_twap_states_50_us", 64, 64, 150.0, || {
        let states = bench_decode_twap_states(
            black_box(&catalog),
            black_box(&routes),
            address,
            black_box(twap_states_frame.as_str()),
        )
        .unwrap();
        assert_eq!(states.len(), 50);
        black_box(states);
    });

    suite.finish();
}

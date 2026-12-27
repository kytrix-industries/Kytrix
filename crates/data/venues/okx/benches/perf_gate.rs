use std::{fmt::Write as _, hint::black_box, time::Instant};

use market_model::{
    instrument::ListingKey,
    venue::{OKX_SPOT, OKX_SWAP, VenueId, VenueRoute},
};
use smol_str::SmolStr;
use venue_okx::{
    adapter::{build_perp_snapshots_from_bodies, decode_candles_for_scope},
    dto::{
        OkxInstrumentDto, OkxLiquidationDto, OkxSpotCandleWire, OkxTickerDto, OkxTradeWire,
        OkxWsBookWire,
    },
    endpoints::{CatalogIndex, OkxScope},
    http::decode_okx_response,
    parse::{ensure_ascending_by_key, parse_instrument, parse_liquidation, parse_ticker},
    ws::{
        BookStep, OkxBookTracker, OkxWsDecode, OkxWsFilter, decode_okx_ws_push,
        okx_ws_matches_filter,
    },
};

struct BenchSpec {
    name: &'static str,
    max_us_redline: f64,
    warmup_iters: usize,
    samples: usize,
    iters_per_sample: usize,
}

struct BenchResult {
    name: &'static str,
    median_us: f64,
    max_us_redline: f64,
}

fn measure<F: FnMut()>(spec: BenchSpec, mut f: F) -> BenchResult {
    for _ in 0..spec.warmup_iters {
        f();
    }
    let mut samples = Vec::with_capacity(spec.samples);
    for _ in 0..spec.samples {
        let t0 = Instant::now();
        for _ in 0..spec.iters_per_sample {
            f();
        }
        let elapsed_us = t0.elapsed().as_secs_f64() * 1_000_000.0;
        samples.push(elapsed_us / spec.iters_per_sample as f64);
    }
    samples.sort_by(|a, b| a.total_cmp(b));
    let median_us = samples[samples.len() / 2];
    BenchResult {
        name: spec.name,
        median_us,
        max_us_redline: spec.max_us_redline,
    }
}

fn build_books_payload(action: &str, levels: usize, seq_id: u64, prev_seq_id: i64) -> String {
    let mut out = String::with_capacity(levels * 64 + 160);
    let _ = write!(
        out,
        "{{\"arg\":{{\"channel\":\"books\",\"instId\":\"BTC-USDT\"}},\"action\":\"{action}\",\"data\":[{{\"seqId\":{seq_id},\"prevSeqId\":{prev_seq_id},\"ts\":\"1700000000100\",\"bids\":["
    );
    for i in 0..levels {
        if i > 0 {
            out.push(',');
        }
        let _ = write!(
            out,
            "[\"{}.5\",\"{}.25\",\"0\",\"{}\"]",
            60_000usize.saturating_sub(i),
            (i % 17) + 1,
            (i % 9) + 1
        );
    }
    out.push_str("],\"asks\":[");
    for i in 0..levels {
        if i > 0 {
            out.push(',');
        }
        let _ = write!(
            out,
            "[\"{}.5\",\"{}.75\",\"0\",\"{}\"]",
            60_001 + i,
            (i % 13) + 1,
            (i % 7) + 1
        );
    }
    out.push_str("]}]}");
    out
}

fn build_trade_batch_payload(count: usize) -> String {
    let mut out = String::with_capacity(count * 120 + 96);
    out.push_str(r#"{"arg":{"channel":"trades","instId":"BTC-USDT"},"data":["#);
    for i in 0..count {
        if i > 0 {
            out.push(',');
        }
        let side = if i % 2 == 0 { "buy" } else { "sell" };
        let _ = write!(
            out,
            "{{\"instId\":\"BTC-USDT\",\"tradeId\":\"{}\",\"px\":\"60{}.5\",\"sz\":\"0.{:03}\",\"side\":\"{side}\",\"ts\":\"{}\"}}",
            100_000 + i,
            100 + (i % 99),
            (i % 500) + 1,
            1_700_000_000_000u64 + i as u64
        );
    }
    out.push_str("]}");
    out
}

fn build_instruments_envelope(count: usize, swap: bool) -> String {
    let mut out = String::with_capacity(count * 180 + 48);
    out.push_str(r#"{"code":"0","msg":"","data":["#);
    for i in 0..count {
        if i > 0 {
            out.push(',');
        }
        if swap {
            let _ = write!(
                out,
                "{{\"instId\":\"SYM{i}-USDT-SWAP\",\"settleCcy\":\"USDT\",\"tickSz\":\"0.01\",\"lotSz\":\"0.1\",\"ctVal\":\"1\",\"ctMult\":\"1\",\"ctType\":\"linear\",\"uly\":\"SYM{i}-USDT\",\"instFamily\":\"SYM{i}-USDT\",\"state\":\"live\"}}"
            );
        } else {
            let _ = write!(
                out,
                "{{\"instId\":\"SYM{i}-USDT\",\"baseCcy\":\"SYM{i}\",\"quoteCcy\":\"USDT\",\"tickSz\":\"0.01\",\"lotSz\":\"0.001\",\"state\":\"live\"}}"
            );
        }
    }
    out.push_str("]}");
    out
}

fn build_rest_candles_envelope(count: usize) -> String {
    let mut out = String::with_capacity(count * 96 + 48);
    out.push_str(r#"{"code":"0","msg":"","data":["#);
    for i in (0..count).rev() {
        if i + 1 < count {
            out.push(',');
        }
        let ts = 1_700_000_000_000u64 + (i as u64) * 60_000;
        let _ = write!(
            out,
            "[\"{ts}\",\"60000.5\",\"60120.0\",\"59950.25\",\"60080.75\",\"12.5\",\"751000.5\",\"751000.5\",\"1\"]"
        );
    }
    out.push_str("]}");
    out
}

fn build_perp_snapshot_bodies(count: usize) -> (String, String, String, String) {
    let mut tickers = String::with_capacity(count * 160 + 48);
    let mut oi = String::with_capacity(count * 110 + 48);
    let mut funding = String::with_capacity(count * 140 + 48);
    let mut mark = String::with_capacity(count * 90 + 48);
    tickers.push_str(r#"{"code":"0","msg":"","data":["#);
    oi.push_str(r#"{"code":"0","msg":"","data":["#);
    funding.push_str(r#"{"code":"0","msg":"","data":["#);
    mark.push_str(r#"{"code":"0","msg":"","data":["#);
    for i in 0..count {
        if i > 0 {
            tickers.push(',');
            oi.push(',');
            funding.push(',');
            mark.push(',');
        }
        let _ = write!(
            tickers,
            "{{\"instId\":\"SYM{i}-USDT-SWAP\",\"ts\":\"1700000000000\",\"open24h\":\"100.0\",\"high24h\":\"105.5\",\"low24h\":\"98.2\",\"last\":\"103.4\",\"vol24h\":\"25000\",\"volCcy24h\":\"2500\"}}"
        );
        let _ = write!(
            oi,
            "{{\"instType\":\"SWAP\",\"instId\":\"SYM{i}-USDT-SWAP\",\"oiCcy\":\"1234.5\",\"oiUsd\":\"127647.3\"}}"
        );
        let _ = write!(
            funding,
            "{{\"instId\":\"SYM{i}-USDT-SWAP\",\"fundingRate\":\"0.0001\",\"fundingTime\":\"1700000000000\",\"nextFundingTime\":\"1700028800000\"}}"
        );
        let _ = write!(
            mark,
            "{{\"instId\":\"SYM{i}-USDT-SWAP\",\"markPx\":\"103.45\"}}"
        );
    }
    tickers.push_str("]}");
    oi.push_str("]}");
    funding.push_str("]}");
    mark.push_str("]}");
    (tickers, oi, funding, mark)
}

fn main() {
    let spot_route = VenueRoute::new_static(VenueId::Okx, OKX_SPOT);
    let swap_route = VenueRoute::new_static(VenueId::Okx, OKX_SWAP);
    let spot_btc = ListingKey::new(spot_route, "BTC/USDT");
    let swap_btc = ListingKey::new(swap_route.clone(), "BTC/USDT:USDT");

    let books_400 = build_books_payload("snapshot", 400, 10_000, -1);
    let books_delta_50 = build_books_payload("update", 50, 10_001, 10_000);
    let trades_10 = build_trade_batch_payload(10);
    let ticker_ws = r#"{"arg":{"channel":"tickers","instId":"BTC-USDT-SWAP"},"data":[{"instId":"BTC-USDT-SWAP","ts":"1700000000100","open24h":"59000","high24h":"61500","low24h":"58500","last":"60123.45","vol24h":"250000","volCcy24h":"2500"}]}"#;
    let candle_ws = r#"{"arg":{"channel":"candle1m","instId":"BTC-USDT"},"data":[["1700000000000","60000.5","60200.0","59950.1","60120.25","15.4","927512.3","927512.3","0"]]}"#;
    let liq_ws = r#"{"arg":{"channel":"liquidation-orders","instType":"SWAP"},"data":[{"instId":"SYM0-USDT-SWAP","details":[{"posSide":"long","side":"sell","bkPx":"59800.5","sz":"12","ts":"1700000000100"}]}]}"#;

    let instruments_500 = build_instruments_envelope(500, true);
    let rest_candles_300 = build_rest_candles_envelope(300);
    let (snap_tickers, snap_oi, snap_funding, snap_mark) = build_perp_snapshot_bodies(300);

    let swap_rows: Vec<OkxInstrumentDto<'_>> =
        decode_okx_response(instruments_500.as_bytes()).unwrap();
    let swap_listings: Vec<_> = swap_rows
        .iter()
        .filter_map(|r| parse_instrument(OkxScope::Swap, &swap_route, r))
        .collect();
    let catalog = CatalogIndex::from_listings(&swap_listings);

    let books_filter = OkxWsFilter::Instrument {
        channel: SmolStr::new_static("books"),
        inst_id: SmolStr::new_static("BTC-USDT"),
    };
    let eth_books_filter = OkxWsFilter::Instrument {
        channel: SmolStr::new_static("books"),
        inst_id: SmolStr::new_static("ETH-USDT"),
    };
    let trades_filter = OkxWsFilter::Instrument {
        channel: SmolStr::new_static("trades"),
        inst_id: SmolStr::new_static("BTC-USDT"),
    };
    let ticker_filter = OkxWsFilter::Instrument {
        channel: SmolStr::new_static("tickers"),
        inst_id: SmolStr::new_static("BTC-USDT-SWAP"),
    };
    let candle_filter = OkxWsFilter::Instrument {
        channel: SmolStr::new_static("candle1m"),
        inst_id: SmolStr::new_static("BTC-USDT"),
    };
    let liq_filter = OkxWsFilter::InstType {
        channel: SmolStr::new_static("liquidation-orders"),
        inst_type: "SWAP",
    };

    let mut results = Vec::with_capacity(10);

    results.push(measure(
        BenchSpec {
            name: "okx_ws_books_snapshot_400_us",
            max_us_redline: 350.0,
            warmup_iters: 20,
            samples: 15,
            iters_per_sample: 20,
        },
        || {
            let mut tracker = OkxBookTracker::new(false);
            if let OkxWsDecode::Payload { action, data } =
                decode_okx_ws_push::<OkxWsBookWire>(black_box(&books_400), 1, &books_filter)
            {
                for wire in data {
                    black_box(tracker.apply(&spot_btc, action, wire));
                }
            }
        },
    ));

    results.push(measure(
        BenchSpec {
            name: "okx_ws_books_delta_50_us",
            max_us_redline: 60.0,
            warmup_iters: 50,
            samples: 21,
            iters_per_sample: 100,
        },
        || {
            let mut tracker = OkxBookTracker::new(false);
            if let OkxWsDecode::Payload { action, data } = decode_okx_ws_push::<OkxWsBookWire>(
                r#"{"arg":{"channel":"books","instId":"BTC-USDT"},"action":"snapshot","data":[{"seqId":10000,"prevSeqId":-1,"ts":"1700000000000","bids":[],"asks":[]}]}"#,
                1,
                &books_filter,
            ) {
                for wire in data {
                    let _ = tracker.apply(&spot_btc, action, wire);
                }
            }
            if let OkxWsDecode::Payload { action, data } =
                decode_okx_ws_push::<OkxWsBookWire>(black_box(&books_delta_50), 1, &books_filter)
            {
                for wire in data {
                    let step = tracker.apply(&spot_btc, action, wire);
                    debug_assert!(matches!(step, BookStep::Emit(_)));
                    black_box(step);
                }
            }
        },
    ));

    results.push(measure(
        BenchSpec {
            name: "okx_ws_books_unmatched_skip_us",
            max_us_redline: 2.0,
            warmup_iters: 1000,
            samples: 21,
            iters_per_sample: 5000,
        },
        || {
            let matched = okx_ws_matches_filter(black_box(&books_400), 1, &eth_books_filter);
            debug_assert!(!matched);
            black_box(matched);
        },
    ));

    results.push(measure(
        BenchSpec {
            name: "okx_ws_trade_batch_10_decode_us",
            max_us_redline: 20.0,
            warmup_iters: 200,
            samples: 21,
            iters_per_sample: 500,
        },
        || {
            if let OkxWsDecode::Payload { data, .. } =
                decode_okx_ws_push::<OkxTradeWire>(black_box(&trades_10), 1, &trades_filter)
            {
                for wire in data {
                    black_box(wire.into_market_trade());
                }
            }
        },
    ));

    results.push(measure(
        BenchSpec {
            name: "okx_ws_ticker_decode_us",
            max_us_redline: 10.0,
            warmup_iters: 200,
            samples: 21,
            iters_per_sample: 1000,
        },
        || {
            if let OkxWsDecode::Payload { data, .. } =
                decode_okx_ws_push::<OkxTickerDto<'_>>(black_box(ticker_ws), 1, &ticker_filter)
            {
                for row in &data {
                    black_box(parse_ticker(OkxScope::Swap, swap_btc.clone(), None, row).unwrap());
                }
            }
        },
    ));

    results.push(measure(
        BenchSpec {
            name: "okx_ws_candle_decode_us",
            max_us_redline: 10.0,
            warmup_iters: 200,
            samples: 21,
            iters_per_sample: 1000,
        },
        || {
            if let OkxWsDecode::Payload { data, .. } =
                decode_okx_ws_push::<OkxSpotCandleWire>(black_box(candle_ws), 1, &candle_filter)
            {
                for wire in data {
                    black_box(wire.0);
                }
            }
        },
    ));

    results.push(measure(
        BenchSpec {
            name: "okx_ws_liquidation_decode_us",
            max_us_redline: 10.0,
            warmup_iters: 200,
            samples: 21,
            iters_per_sample: 1000,
        },
        || {
            if let OkxWsDecode::Payload { data, .. } =
                decode_okx_ws_push::<OkxLiquidationDto<'_>>(black_box(liq_ws), 1, &liq_filter)
            {
                for item in &data {
                    if let Some(listing) =
                        catalog.resolve_listing_ref(OkxScope::Swap, item.inst_id.as_ref())
                    {
                        black_box(parse_liquidation(listing, item));
                    }
                }
            }
        },
    ));

    results.push(measure(
        BenchSpec {
            name: "okx_rest_instruments_500_us",
            max_us_redline: 2500.0,
            warmup_iters: 10,
            samples: 15,
            iters_per_sample: 10,
        },
        || {
            let rows: Vec<OkxInstrumentDto<'_>> =
                decode_okx_response(black_box(instruments_500.as_bytes())).unwrap();
            let mut listings = Vec::with_capacity(rows.len());
            for row in &rows {
                if let Some(item) = parse_instrument(OkxScope::Swap, &swap_route, row) {
                    listings.push(item);
                }
            }
            black_box(CatalogIndex::from_listings(&listings));
        },
    ));

    results.push(measure(
        BenchSpec {
            name: "okx_rest_candles_300_us",
            max_us_redline: 800.0,
            warmup_iters: 20,
            samples: 15,
            iters_per_sample: 20,
        },
        || {
            let mut candles =
                decode_candles_for_scope(OkxScope::Spot, black_box(rest_candles_300.as_bytes()))
                    .unwrap();
            ensure_ascending_by_key(&mut candles, |c| c.open_time);
            black_box(candles);
        },
    ));

    results.push(measure(
        BenchSpec {
            name: "okx_rest_perp_snapshots_300_us",
            max_us_redline: 2000.0,
            warmup_iters: 10,
            samples: 15,
            iters_per_sample: 10,
        },
        || {
            let snaps = build_perp_snapshots_from_bodies(
                &catalog,
                &swap_route,
                black_box(snap_tickers.as_bytes()),
                black_box(snap_oi.as_bytes()),
                black_box(snap_funding.as_bytes()),
                black_box(snap_mark.as_bytes()),
            )
            .unwrap();
            black_box(snaps);
        },
    ));

    let mut failed = false;
    for r in &results {
        let ok = r.median_us <= r.max_us_redline;
        if !ok {
            failed = true;
        }
        println!(
            "[{}] {} median={:.3}us redline={:.3}us",
            if ok { "PASS" } else { "FAIL" },
            r.name,
            r.median_us,
            r.max_us_redline
        );
    }

    if std::env::var("KYTRIX_PERF_GATE_XTASK").is_ok() {
        let mut json = String::from(r#"{"os":""#);
        json.push_str(std::env::consts::OS);
        json.push_str(r#"","arch":""#);
        json.push_str(std::env::consts::ARCH);
        json.push_str(r#"","backend":"none","profile":"perf-gate","metrics":["#);
        for (idx, r) in results.iter().enumerate() {
            if idx > 0 {
                json.push(',');
            }
            let _ = write!(
                json,
                "{{\"name\":\"{}\",\"median_us\":{:.3},\"max_us_redline\":{:.3}}}",
                r.name, r.median_us, r.max_us_redline
            );
        }
        json.push_str("]}");
        println!("\nPERF_GATE_JSON:{json}");
    }

    if failed {
        std::process::exit(1);
    }
}

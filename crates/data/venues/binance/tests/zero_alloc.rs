use std::{
    alloc::{GlobalAlloc, Layout, System},
    hint::black_box,
    sync::atomic::{AtomicUsize, Ordering},
};

use market_model::{
    instrument::ListingKey,
    venue::{BINANCE_SPOT, BINANCE_USD_M_PERP, VenueId, VenueRoute},
};
use venue_binance::{
    endpoints::{BinanceScope, CatalogIndex},
    ws::{
        DepthSyncEngine, binance_ws_matches_filter, parse_ws_depth, parse_ws_force_order,
        parse_ws_kline, parse_ws_ticker, parse_ws_trade,
    },
};

struct CountingAlloc;

static ALLOCS: AtomicUsize = AtomicUsize::new(0);
static DEALLOCS: AtomicUsize = AtomicUsize::new(0);

unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCS.fetch_add(1, Ordering::Relaxed);
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        DEALLOCS.fetch_add(1, Ordering::Relaxed);
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static GLOBAL: CountingAlloc = CountingAlloc;

fn reset_counts() {
    ALLOCS.store(0, Ordering::SeqCst);
    DEALLOCS.store(0, Ordering::SeqCst);
}

fn assert_zero_allocs(label: &str) {
    let a = ALLOCS.load(Ordering::SeqCst);
    let d = DEALLOCS.load(Ordering::SeqCst);
    assert_eq!(
        (a, d),
        (0, 0),
        "{label} performed unexpected heap traffic: allocs={a}, deallocs={d}"
    );
}

#[test]
fn binance_ws_hot_paths_allocation_budget() {
    let spot_route = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    let perp_route = VenueRoute::new_static(VenueId::Binance, BINANCE_USD_M_PERP);
    let spot_btc = ListingKey::new(spot_route, "BTC/USDT");
    let perp_btc = ListingKey::new(perp_route, "BTC/USDT:USDT");

    let mut catalog = CatalogIndex::with_capacities(4, 4);
    catalog.insert(spot_btc.clone(), "BTCUSDT", true);
    catalog.insert(perp_btc, "BTCUSDT", true);

    let trade_msg = r#"{"e":"aggTrade","E":1700000000100,"s":"BTCUSDT","a":99,"p":"60123.45","q":"0.25","T":1700000000099,"m":true}"#;
    let kline_msg = r#"{"e":"kline","E":1700000000100,"s":"BTCUSDT","k":{"t":1700000000000,"s":"BTCUSDT","i":"1m","o":"60000.5","h":"60200.0","l":"59950.1","c":"60120.25","v":"15.4","q":"927512.3","x":false}}"#;
    let ticker_msg = r#"{"e":"24hrTicker","E":1700000000100,"s":"BTCUSDT","o":"59000","h":"61500","l":"58500","c":"60123.45","v":"25432.1","q":"1528450123.45"}"#;
    let force_msg = r#"{"stream":"!forceOrder@arr","data":{"e":"forceOrder","E":1700000000100,"o":{"s":"BTCUSDT","S":"SELL","p":"59800","ap":"59845.5","q":"1.5","l":"1.5","z":"1.5","T":1700000000095}}}"#;
    let depth_spot_msg = r#"{"e":"depthUpdate","E":1700000000100,"s":"BTCUSDT","U":1001,"u":1005,"b":[["60000.5","1.5"],["59999.5","2.5"],["59998.5","3.5"]],"a":[["60001.5","1.0"],["60002.5","2.0"]]}"#;
    let depth_perp_msg = r#"{"stream":"btcusdt@depth@100ms","data":{"e":"depthUpdate","E":1700000000100,"s":"BTCUSDT","U":1001,"u":1005,"pu":1000,"b":[["60000.5","1.5"],["59999.5","2.5"]],"a":[["60001.5","1.0"],["60002.5","2.0"]]}}"#;

    let _ = black_box(parse_ws_trade(BinanceScope::Spot, trade_msg, "BTCUSDT"));
    let _ = black_box(parse_ws_kline(
        BinanceScope::Spot,
        kline_msg,
        "BTCUSDT",
        "1m",
    ));
    let _ = black_box(parse_ws_ticker(
        BinanceScope::Spot,
        ticker_msg,
        "BTCUSDT",
        &spot_btc,
    ));
    let _ = black_box(parse_ws_force_order(force_msg, &catalog));

    reset_counts();
    for _ in 0..256 {
        let trade = parse_ws_trade(BinanceScope::Spot, black_box(trade_msg), "BTCUSDT").unwrap();
        black_box(trade);
    }
    assert_zero_allocs("binance parse_ws_trade");

    reset_counts();
    for _ in 0..256 {
        let candle =
            parse_ws_kline(BinanceScope::Spot, black_box(kline_msg), "BTCUSDT", "1m").unwrap();
        black_box(candle);
    }
    assert_zero_allocs("binance parse_ws_kline");

    reset_counts();
    for _ in 0..256 {
        let ticker = parse_ws_ticker(
            BinanceScope::Spot,
            black_box(ticker_msg),
            "BTCUSDT",
            &spot_btc,
        )
        .unwrap();
        black_box(ticker);
    }
    assert_zero_allocs("binance parse_ws_ticker");

    reset_counts();
    for _ in 0..256 {
        let fo = parse_ws_force_order(black_box(force_msg), &catalog).unwrap();
        black_box(fo);
    }
    assert_zero_allocs("binance parse_ws_force_order");

    reset_counts();
    for _ in 0..256 {
        assert!(!binance_ws_matches_filter(
            BinanceScope::Spot,
            black_box(depth_spot_msg),
            "ethusdt@depth@100ms",
            "depthUpdate",
            Some("ETHUSDT"),
            1,
        ));
        assert!(!binance_ws_matches_filter(
            BinanceScope::UsdMPerp,
            black_box(depth_perp_msg),
            "ethusdt@depth@100ms",
            "depthUpdate",
            Some("ETHUSDT"),
            1,
        ));
        assert!(
            catalog
                .resolve_native_ref(BinanceScope::Spot, "BTCUSDT")
                .is_some()
        );
        assert!(
            catalog
                .resolve_native_ref(BinanceScope::UsdMPerp, "btcusdt")
                .is_some()
        );
        assert!(
            catalog
                .resolve_active_native_ref(BinanceScope::UsdMPerp, "BTCUSDT")
                .is_some()
        );
        assert!(
            catalog
                .lookup_native_symbol(BinanceScope::Spot, "BTC/USDT")
                .is_some()
        );
    }
    assert_zero_allocs("binance filter reject + CatalogIndex zero-alloc lookup");

    let mut eng = DepthSyncEngine::new(BinanceScope::Spot, 1000);
    reset_counts();
    let upd = parse_ws_depth(
        BinanceScope::Spot,
        black_box(depth_spot_msg),
        "BTCUSDT",
        &spot_btc,
    )
    .unwrap();
    let allocs = ALLOCS.load(Ordering::SeqCst);
    assert!(
        allocs <= 4,
        "parse_ws_depth should only allocate bids/asks Vec growth, got allocs={allocs}"
    );
    black_box(eng.apply(upd));
}

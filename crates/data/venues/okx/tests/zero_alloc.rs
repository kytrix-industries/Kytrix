use std::{
    alloc::{GlobalAlloc, Layout, System},
    hint::black_box,
    sync::atomic::{AtomicUsize, Ordering},
};

use market_model::{
    instrument::ListingKey,
    venue::{OKX_SPOT, OKX_SWAP, VenueId, VenueRoute},
};
use smol_str::SmolStr;
use venue_okx::{
    dto::{OkxInstrumentDto, OkxSpotCandleWire, OkxTickerDto, OkxTradeWire, OkxWsBookWire},
    endpoints::{CatalogIndex, OkxScope},
    http::decode_okx_response,
    parse::{parse_candle_slice, parse_instrument, parse_ticker},
    ws::{OkxBookTracker, OkxWsDecode, OkxWsFilter, decode_okx_ws_push, okx_ws_matches_filter},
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
fn okx_ws_hot_paths_allocation_budget() {
    let spot_route = VenueRoute::new_static(VenueId::Okx, OKX_SPOT);
    let swap_route = VenueRoute::new_static(VenueId::Okx, OKX_SWAP);
    let spot_btc = ListingKey::new(spot_route.clone(), "BTC/USDT");
    let swap_btc = ListingKey::new(swap_route.clone(), "BTC/USDT:USDT");

    let spot_inst_json = br#"{"code":"0","msg":"","data":[{"instId":"BTC-USDT","baseCcy":"BTC","quoteCcy":"USDT","tickSz":"0.1","lotSz":"0.0001","state":"live"}]}"#;
    let swap_inst_json = br#"{"code":"0","msg":"","data":[{"instId":"BTC-USDT-SWAP","settleCcy":"USDT","tickSz":"0.1","lotSz":"0.01","ctVal":"0.01","ctMult":"1","ctType":"linear","uly":"BTC-USDT","instFamily":"BTC-USDT","state":"live"}]}"#;
    let spot_rows: Vec<OkxInstrumentDto<'_>> = decode_okx_response(spot_inst_json).unwrap();
    let swap_rows: Vec<OkxInstrumentDto<'_>> = decode_okx_response(swap_inst_json).unwrap();
    let listings = vec![
        parse_instrument(OkxScope::Spot, &spot_route, &spot_rows[0]).unwrap(),
        parse_instrument(OkxScope::Swap, &swap_route, &swap_rows[0]).unwrap(),
    ];
    let catalog = CatalogIndex::from_listings(&listings);

    let candle_row = [
        "1700000000000",
        "60000.5",
        "60200.0",
        "59950.1",
        "60120.25",
        "15.4",
        "927512.3",
        "927512.3",
        "1",
    ];
    let trade_json =
        r#"{"tradeId":"991","ts":"1700000000100","px":"60123.45","sz":"0.25","side":"buy"}"#;
    let candle_json = r#"["1700000000000","60000.5","60200.0","59950.1","60120.25","15.4","927512.3","927512.3","1"]"#;
    let ticker_json = r#"{"instId":"BTC-USDT-SWAP","ts":"1700000000100","open24h":"59000","high24h":"61500","low24h":"58500","last":"60123.45","vol24h":"250000","volCcy24h":"2500"}"#;
    let books_msg = r#"{"arg":{"channel":"books","instId":"BTC-USDT"},"action":"snapshot","data":[{"seqId":1000,"prevSeqId":-1,"ts":"1700000000100","bids":[["60000.5","1.5","0","3"],["59999.5","2.5","0","2"]],"asks":[["60001.5","1.0","0","1"],["60002.5","2.0","0","4"]]}]}"#;

    let btc_books_filter = OkxWsFilter::Instrument {
        channel: SmolStr::new_static("books"),
        inst_id: SmolStr::new_static("BTC-USDT"),
    };
    let eth_books_filter = OkxWsFilter::Instrument {
        channel: SmolStr::new_static("books"),
        inst_id: SmolStr::new_static("ETH-USDT"),
    };

    reset_counts();
    for _ in 0..256 {
        let c1 = parse_candle_slice(OkxScope::Spot, black_box(&candle_row)).unwrap();
        let c2 = serde_json::from_str::<OkxSpotCandleWire>(black_box(candle_json))
            .unwrap()
            .0;
        let t = serde_json::from_str::<OkxTradeWire>(black_box(trade_json))
            .unwrap()
            .into_market_trade();
        let td = serde_json::from_str::<OkxTickerDto<'_>>(black_box(ticker_json)).unwrap();
        let tk = parse_ticker(OkxScope::Swap, swap_btc.clone(), None, &td).unwrap();
        black_box((c1, c2, t, tk));
    }
    assert_zero_allocs("okx parse_candle + parse_trade + parse_ticker");

    reset_counts();
    for _ in 0..256 {
        assert!(!okx_ws_matches_filter(
            black_box(books_msg),
            1,
            &eth_books_filter
        ));
        assert!(!okx_ws_matches_filter(
            black_box("pong"),
            1,
            &btc_books_filter
        ));
        assert!(
            catalog
                .resolve_listing_ref(OkxScope::Spot, "BTC-USDT")
                .is_some()
        );
        assert!(
            catalog
                .resolve_listing_ref(OkxScope::Swap, "BTC-USDT-SWAP")
                .is_some()
        );
        assert!(
            catalog
                .resolve_native_ref(OkxScope::Spot, "BTC/USDT")
                .is_some()
        );
    }
    assert_zero_allocs("okx filter reject + CatalogIndex zero-alloc lookup");

    let mut tracker = OkxBookTracker::new(false);
    reset_counts();
    if let OkxWsDecode::Payload { action, data } =
        decode_okx_ws_push::<OkxWsBookWire>(black_box(books_msg), 1, &btc_books_filter)
    {
        for wire in data {
            black_box(tracker.apply(&spot_btc, action, wire));
        }
    }
    let allocs = ALLOCS.load(Ordering::SeqCst);
    assert!(
        allocs <= 5,
        "single-pass okx books decode should only allocate data/bids/asks Vecs, got allocs={allocs}"
    );
}

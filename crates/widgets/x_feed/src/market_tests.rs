use std::{sync::Arc, time::Duration};

use data_core::{decimal::Decimal, time::UnixMillis};
use market_model::{
    error::VenueLoadState,
    instrument::{Instrument, ListingInfo, ListingKey, ListingStatus, QuantityKind},
    market::{Candle, EquitySnapshot, EquityTradeStatus, Ticker},
    memory::InMemoryMarketHub,
    ports::{CatalogReader, MarketDataSource},
    venue::{
        BINANCE_SPOT, CapabilityId, CapabilitySet, HYPERLIQUID_CORE_SPOT, LONGBRIDGE_US,
        ScopeDescriptor, VenueId, VenueRoute,
    },
};
use smol_str::SmolStr;
use ui::runtime::types::Dispatcher;
use widget::services::VenueStateTracker;

use crate::{
    config::XFeedMarketConfig,
    market::{
        CANDLE_BAR_DURATION_MS, CANDLE_CACHE_TTL_MS, HL_CANDLE_MAX_PER_MIN, MAX_INFLIGHT_CANDLES,
        MAX_LIVE_TICKER_SUBS, MarketFeedController, SparklineSeries, format_change_pct,
        format_spot_price,
    },
};

fn ts(ms: i64) -> UnixMillis {
    UnixMillis::new(ms).expect("ts")
}

fn spot_listing(venue: VenueId, scope: &'static str, base: &str, quote: &str) -> ListingInfo {
    let route = VenueRoute::new_static(venue, scope);
    let instrument = Instrument::Spot {
        base: SmolStr::new(base),
        quote: SmolStr::new(quote),
        disambiguator: None,
    };
    let key = instrument.listing_key(route);
    ListingInfo {
        key,
        instrument,
        status: ListingStatus::Trading,
        description: None,
        native_symbol: SmolStr::new(format!("{base}{quote}")),
        price_tick: Decimal::new(1, 2),
        qty_step: Decimal::new(1, 4),
        contract_size: None,
        quantity_kind: QuantityKind::BaseUnits,
        capabilities: CapabilitySet::EMPTY
            .with(CapabilityId::Tickers)
            .with(CapabilityId::AllTickers)
            .with(CapabilityId::Candlesticks),
    }
}

fn make_candles(base_ts: i64, start_price: i64, count: usize) -> Vec<Candle> {
    (0..count)
        .map(|i| {
            let p = Decimal::new(start_price + i as i64 * 10, 0);
            Candle {
                open_time: ts(base_ts + i as i64 * CANDLE_BAR_DURATION_MS),
                open: p,
                high: p + Decimal::new(5, 0),
                low: p - Decimal::new(5, 0),
                close: p + Decimal::new(2, 0),
                volume: Decimal::new(100, 0),
                quote_volume: Decimal::new(100_000, 0),
                is_closed: true,
            }
        })
        .collect()
}

#[test]
fn market_controller_primes_crypto_equities_caps_subs_and_patches_live_tail() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("rt");
    let hub = Arc::new(InMemoryMarketHub::new());
    let binance_route = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    let lb_route = VenueRoute::new_static(VenueId::Longbridge, LONGBRIDGE_US);

    let mut listings = Vec::new();
    let mut keys = Vec::new();
    for i in 0..16 {
        let sym = format!("TOK{i}");
        let info = spot_listing(VenueId::Binance, BINANCE_SPOT, &sym, "USDT");
        keys.push(info.key.clone());
        listings.push(info);
    }
    let nvda = spot_listing(VenueId::Longbridge, LONGBRIDGE_US, "NVDA", "USD");
    let nvda_key = nvda.key.clone();
    listings.push(nvda);

    hub.set_catalog(
        vec![
            ScopeDescriptor {
                route: binance_route.clone(),
                capabilities: CapabilitySet::EMPTY
                    .with(CapabilityId::Tickers)
                    .with(CapabilityId::AllTickers)
                    .with(CapabilityId::Candlesticks),
                has_catalog: true,
            },
            ScopeDescriptor {
                route: lb_route.clone(),
                capabilities: CapabilitySet::EMPTY
                    .with(CapabilityId::Tickers)
                    .with(CapabilityId::BatchEquitySnapshots)
                    .with(CapabilityId::Candlesticks),
                has_catalog: true,
            },
        ],
        listings,
    );

    let now_ms = 1_766_137_267_000;
    {
        let mut st = hub.state.write();
        st.all_tickers.insert(
            binance_route,
            Ok(vec![Ticker {
                listing: keys[0].clone(),
                timestamp: ts(now_ms),
                monotonic_id: Some(1),
                open: Decimal::new(100, 0),
                high: None,
                low: None,
                last: Decimal::new(105, 0),
                volume: Decimal::new(500, 0),
                quote_volume: None,
                mark_price: None,
                index_price: None,
            }]),
        );
        st.equity_snapshots.insert(
            lb_route,
            Ok(vec![EquitySnapshot {
                listing: nvda_key.clone(),
                timestamp: ts(now_ms),
                last: Decimal::new(140, 0),
                prev_close: Some(Decimal::new(135, 0)),
                open: Some(Decimal::new(136, 0)),
                high: None,
                low: None,
                volume: Decimal::new(10_000, 0),
                turnover: None,
                change_pct: None,
                market_cap: None,
                volume_ratio: None,
                turnover_rate: None,
                trade_status: EquityTradeStatus::Normal,
                pre_market: None,
                post_market: None,
                overnight: None,
            }]),
        );
        st.candles.insert(
            keys[0].clone(),
            Ok(make_candles(now_ms - 48 * CANDLE_BAR_DURATION_MS, 100, 48)),
        );
    }

    let tracker = VenueStateTracker::new();
    tracker.set_venue_state(VenueId::Binance, VenueLoadState::Loaded);
    tracker.set_venue_state(VenueId::Longbridge, VenueLoadState::Loaded);

    let cfg = XFeedMarketConfig::default();
    let market_src: Arc<dyn MarketDataSource> = Arc::clone(&hub) as Arc<dyn MarketDataSource>;
    let mut ctrl = MarketFeedController::new(rt.handle().clone(), Dispatcher::new());

    assert!(ctrl.sync_catalog(Some(hub.as_ref() as &dyn CatalogReader), &tracker, &cfg));
    assert!(!ctrl.sync_catalog(Some(hub.as_ref() as &dyn CatalogReader), &tracker, &cfg));

    let mut visible = keys.clone();
    visible.push(nvda_key.clone());
    ctrl.sync_visible_listings(&visible, Some(&market_src), now_ms);
    assert_eq!(ctrl.active_ticker_sub_count(), MAX_LIVE_TICKER_SUBS);
    assert!(ctrl.inflight_candle_count() <= MAX_INFLIGHT_CANDLES);

    rt.block_on(async {
        for _ in 0..20 {
            tokio::time::sleep(Duration::from_millis(10)).await;
            ctrl.poll(Some(&market_src), now_ms);
            if ctrl.quote_for(&keys[0]).is_some()
                && ctrl.quote_for(&nvda_key).is_some()
                && ctrl.sparkline_for(&keys[0]).is_some()
            {
                break;
            }
        }
    });

    let q0 = ctrl.quote_for(&keys[0]).expect("crypto quote primed");
    assert!((q0.last - 105.0).abs() < 1e-6);
    assert!((q0.change_pct - 5.0).abs() < 1e-6);

    let q_nvda = ctrl.quote_for(&nvda_key).expect("equity quote primed");
    assert!((q_nvda.last - 140.0).abs() < 1e-6);

    let spark0 = ctrl.sparkline_for(&keys[0]).expect("sparkline loaded");
    assert_eq!(spark0.points.len(), 48);
    assert!((spark0.points.last().expect("last").price - 105.0).abs() < 1e-6);

    {
        let st = hub.state.read();
        for prod in &st.ticker_producers {
            let _ = prod.try_push(Ticker {
                listing: keys[0].clone(),
                timestamp: ts(now_ms + 5_000),
                monotonic_id: Some(2),
                open: Decimal::new(100, 0),
                high: None,
                low: None,
                last: Decimal::new(112, 0),
                volume: Decimal::new(600, 0),
                quote_volume: None,
                mark_price: None,
                index_price: None,
            });
        }
    }
    rt.block_on(async {
        for _ in 0..10 {
            tokio::time::sleep(Duration::from_millis(10)).await;
            ctrl.poll(Some(&market_src), now_ms + 5_000);
            if ctrl
                .quote_for(&keys[0])
                .is_some_and(|q| (q.last - 112.0).abs() < 1e-6)
            {
                break;
            }
        }
    });

    assert!(
        (ctrl
            .sparkline_for(&keys[0])
            .expect("patched")
            .points
            .last()
            .expect("tail")
            .price
            - 112.0)
            .abs()
            < 1e-6
    );
    assert!(hub.state.read().candle_producers.is_empty());

    tracker.set_venue_state(VenueId::Binance, VenueLoadState::Unloaded);
    assert!(ctrl.sync_catalog(Some(hub.as_ref() as &dyn CatalogReader), &tracker, &cfg));
    assert!(ctrl.quote_for(&keys[0]).is_none());
    assert!(ctrl.sparkline_for(&keys[0]).is_none());
    assert!(ctrl.quote_for(&nvda_key).is_some());
}

#[test]
fn hyperliquid_candle_rate_bucket_and_formatters_behave_safely() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("rt");
    let hub = Arc::new(InMemoryMarketHub::new());
    let hl_route = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_SPOT);

    let mut listings = Vec::new();
    let mut keys: Vec<ListingKey> = Vec::new();
    for i in 0..16 {
        let sym = format!("HL{i}");
        let info = spot_listing(VenueId::Hyperliquid, HYPERLIQUID_CORE_SPOT, &sym, "USDC");
        keys.push(info.key.clone());
        listings.push(info);
    }
    hub.set_catalog(
        vec![ScopeDescriptor {
            route: hl_route,
            capabilities: CapabilitySet::EMPTY
                .with(CapabilityId::Tickers)
                .with(CapabilityId::AllTickers)
                .with(CapabilityId::Candlesticks),
            has_catalog: true,
        }],
        listings,
    );

    let tracker = VenueStateTracker::new();
    tracker.set_venue_state(VenueId::Hyperliquid, VenueLoadState::Loaded);
    let market_src: Arc<dyn MarketDataSource> = Arc::clone(&hub) as Arc<dyn MarketDataSource>;
    let mut ctrl = MarketFeedController::new(rt.handle().clone(), Dispatcher::new());
    ctrl.sync_catalog(
        Some(hub.as_ref() as &dyn CatalogReader),
        &tracker,
        &XFeedMarketConfig::default(),
    );

    let now_ms = 1_766_200_000_000;
    ctrl.sync_visible_listings(&keys, Some(&market_src), now_ms);
    rt.block_on(async {
        for _ in 0..30 {
            tokio::time::sleep(Duration::from_millis(10)).await;
            ctrl.poll(Some(&market_src), now_ms);
        }
    });
    assert!(ctrl.hl_recent_candle_requests(now_ms) <= HL_CANDLE_MAX_PER_MIN);
    assert!(ctrl.pending_candle_count() >= 4);

    let series =
        SparklineSeries::from_candles(&make_candles(now_ms, 100, 4), now_ms, 1).expect("series");
    assert!(!series.is_expired(now_ms + CANDLE_CACHE_TTL_MS - 1));
    assert!(series.is_expired(now_ms + CANDLE_CACHE_TTL_MS));

    assert_eq!(format_spot_price(95_420.5, Some(2)).as_str(), "95,420.50");
    assert_eq!(format_spot_price(142.346, Some(2)).as_str(), "142.35");
    assert_eq!(format_spot_price(0.00001234, None).as_str(), "0.00001234");
    assert_eq!(format_spot_price(f64::NAN, None).as_str(), "--");
    assert_eq!(format_spot_price(0.0, None).as_str(), "--");

    assert_eq!(format_change_pct(2.456).as_str(), "+2.46%");
    assert_eq!(format_change_pct(-0.824).as_str(), "-0.82%");
    assert_eq!(format_change_pct(0.001).as_str(), "0.00%");
    assert_eq!(format_change_pct(f64::INFINITY).as_str(), "--");
}

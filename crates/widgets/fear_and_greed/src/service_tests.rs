use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use data_core::time::UnixMillis;
use kytrix_model::{
    domains::{
        CalendarDate, CryptoFearAndGreedSeries, FearAndGreedHistoryPoint,
        FearAndGreedSnapshot as ModelFearAndGreedSnapshot,
    },
    memory::InMemoryKytrixHub,
    session::{PlanCode, PlanFeatures, SessionEntitlements},
};
use market_model::{
    error::{MarketError, VenueLoadState},
    instrument::{Instrument, ListingInfo, ListingKey, ListingStatus, QuantityKind},
    market::Candle,
    memory::InMemoryMarketHub,
    ports::{CatalogReader, VenueDirectory},
    venue::{
        BINANCE_SPOT, CapabilityId, CapabilitySet, LONGBRIDGE_US, OKX_SPOT, VenueId, VenueMask,
        VenueRoute,
    },
};
use rust_decimal::Decimal;
use smol_str::SmolStr;
use ui::runtime::types::Dispatcher;

use crate::{
    analytics::{AlignedPriceSeries, MS_PER_DAY},
    config::{FearAndGreedConfig, SentimentMarket},
    model::FearAndGreedError,
    service::*,
};

fn test_runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime")
}

fn entitled(enabled: bool) -> SessionEntitlements {
    SessionEntitlements {
        revision: 1,
        plan: PlanCode::Pro,
        features: PlanFeatures {
            economic_calendar: true,
            news: true,
            crypto_etf: true,
            fear_and_greed: enabled,
            market_indices: 10,
            ethereum_wallet: 10,
            solana_wallet: 10,
            x_feed: 10,
        },
        next_change_at: None,
    }
}

fn spot_listing(route: VenueRoute, base: &str, quote: &str, symbol: &str) -> ListingInfo {
    ListingInfo {
        key: ListingKey::new(route, symbol),
        instrument: Instrument::Spot {
            base: SmolStr::new(base),
            quote: SmolStr::new(quote),
            disambiguator: None,
        },
        status: ListingStatus::Trading,
        description: Some(SmolStr::new(format!("{base}/{quote}"))),
        native_symbol: SmolStr::new(symbol),
        price_tick: Decimal::new(1, 2),
        qty_step: Decimal::new(1, 4),
        contract_size: None,
        quantity_kind: QuantityKind::BaseUnits,
        capabilities: CapabilitySet::bit(CapabilityId::Candlesticks),
    }
}

#[test]
fn aligned_price_cache_lru_and_generation_invalidation() {
    let mut cache = AlignedPriceCache::default();
    assert!(cache.is_empty());

    let route = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    for idx in 0..=PRICE_CACHE_CAPACITY {
        let sym = format!("SYM{idx}-USDT");
        let listing = ListingKey::new(route.clone(), sym.as_str());
        let aligned = Arc::new(AlignedPriceSeries::align_candles(
            SentimentMarket::Crypto,
            listing,
            SmolStr::new(sym),
            &[20_500],
            &[],
        ));
        cache.insert(SentimentMarket::Crypto, 1, 100, 20_500, aligned);
        if idx == 1 {
            let first = ListingKey::new(route.clone(), "SYM0-USDT");
            let hit = cache.get(SentimentMarket::Crypto, &first, 1, 100, 20_500);
            assert!(hit.is_some());
        }
    }

    assert_eq!(cache.len(), PRICE_CACHE_CAPACITY);
    let promoted = ListingKey::new(route.clone(), "SYM0-USDT");
    assert!(
        cache
            .get(SentimentMarket::Crypto, &promoted, 1, 100, 20_500)
            .is_some()
    );
    let evicted = ListingKey::new(route, "SYM1-USDT");
    assert!(
        cache
            .get(SentimentMarket::Crypto, &evicted, 1, 100, 20_500)
            .is_none()
    );

    cache.retain_catalog_generation(2);
    assert!(cache.is_empty());
}

#[test]
fn overlay_listing_resolution_covers_all_states_and_cross_market() {
    let hub = Arc::new(InMemoryMarketHub::new());
    let binance_spot = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    let okx_spot = VenueRoute::new_static(VenueId::Okx, OKX_SPOT);
    let lb_us = VenueRoute::new_static(VenueId::Longbridge, LONGBRIDGE_US);

    let btc_usdc = spot_listing(binance_spot.clone(), "BTC", "USDC", "BTC/USDC");
    let btc_usdt = spot_listing(binance_spot.clone(), "BTC", "USDT", "BTC/USDT");
    let eth_usdt = spot_listing(binance_spot.clone(), "ETH", "USDT", "ETH/USDT");
    let okx_btc = spot_listing(okx_spot, "BTC", "USDT", "BTC/USDT");
    let spy = spot_listing(lb_us.clone(), "SPY", "USD", "SPY/USD");
    let spy_alt = spot_listing(lb_us.clone(), "SPY", "USD", "SPY/USD#ALT");
    let mut no_candles = spot_listing(binance_spot, "SOL", "USDT", "SOL/USDT");
    no_candles.capabilities = CapabilitySet::EMPTY;
    let mut expired = spot_listing(lb_us, "QQQ", "USD", "QQQ/USD");
    expired.status = ListingStatus::Expired;

    let catalog_gen = hub.set_catalog(
        Vec::new(),
        vec![
            eth_usdt.clone(),
            btc_usdc,
            btc_usdt.clone(),
            okx_btc.clone(),
            spy.clone(),
            no_candles.clone(),
            expired.clone(),
        ],
    );
    let reader: Arc<dyn CatalogReader> = hub.clone();
    assert_eq!(catalog_generation_of(Some(&reader)), catalog_gen);
    assert_eq!(catalog_generation_of(None), 0);

    let lookup = |v: VenueId| (hub.venue_state(v), hub.needs_credentials(v));

    hub.state
        .write()
        .credentials_needed
        .insert(VenueId::Longbridge, true);
    assert_eq!(
        resolve_overlay_listing(SentimentMarket::Crypto, None, None, lookup),
        OverlayResolution::NeedsConnect(VenueId::Binance)
    );
    assert_eq!(
        resolve_overlay_listing(SentimentMarket::UsStocks, None, None, lookup),
        OverlayResolution::NeedsCredentials(VenueId::Longbridge)
    );

    hub.state
        .write()
        .credentials_needed
        .insert(VenueId::Longbridge, false);
    assert_eq!(
        resolve_overlay_listing(SentimentMarket::UsStocks, None, None, lookup),
        OverlayResolution::NeedsConnect(VenueId::Longbridge)
    );

    hub.set_venue_state(VenueId::Okx, VenueLoadState::Loading);
    assert_eq!(
        resolve_overlay_listing(SentimentMarket::Crypto, None, None, lookup),
        OverlayResolution::Connecting(VenueId::Okx)
    );

    hub.set_venue_state(VenueId::Longbridge, VenueLoadState::Loading);
    assert_eq!(
        resolve_overlay_listing(SentimentMarket::UsStocks, None, None, lookup),
        OverlayResolution::Connecting(VenueId::Longbridge)
    );

    hub.set_venue_state(VenueId::Binance, VenueLoadState::Loaded);
    hub.set_venue_state(VenueId::Longbridge, VenueLoadState::Loaded);
    let catalog = hub.snapshot();

    assert_eq!(
        resolve_overlay_listing(SentimentMarket::Crypto, None, Some(&catalog), lookup),
        OverlayResolution::Ready(btc_usdt.key.clone())
    );
    assert_eq!(
        resolve_overlay_listing(SentimentMarket::UsStocks, None, Some(&catalog), lookup),
        OverlayResolution::Ready(spy.key.clone())
    );

    assert_eq!(
        resolve_overlay_listing(
            SentimentMarket::Crypto,
            Some(&spy.key),
            Some(&catalog),
            lookup
        ),
        OverlayResolution::Ready(spy.key.clone())
    );
    assert_eq!(
        resolve_overlay_listing(
            SentimentMarket::UsStocks,
            Some(&eth_usdt.key),
            Some(&catalog),
            lookup
        ),
        OverlayResolution::Ready(eth_usdt.key.clone())
    );

    assert_eq!(
        resolve_overlay_listing(
            SentimentMarket::Crypto,
            Some(&no_candles.key),
            Some(&catalog),
            lookup
        ),
        OverlayResolution::Unavailable
    );
    assert_eq!(
        resolve_overlay_listing(
            SentimentMarket::UsStocks,
            Some(&expired.key),
            Some(&catalog),
            lookup
        ),
        OverlayResolution::Unavailable
    );

    hub.set_venue_state(VenueId::Okx, VenueLoadState::Unloaded);
    assert_eq!(
        resolve_overlay_listing(
            SentimentMarket::Crypto,
            Some(&okx_btc.key),
            Some(&catalog),
            lookup
        ),
        OverlayResolution::NeedsConnect(VenueId::Okx)
    );
    hub.set_venue_state(VenueId::Okx, VenueLoadState::Loading);
    assert_eq!(
        resolve_overlay_listing(
            SentimentMarket::Crypto,
            Some(&okx_btc.key),
            Some(&catalog),
            lookup
        ),
        OverlayResolution::Connecting(VenueId::Okx)
    );

    hub.set_venue_state(
        VenueId::Longbridge,
        VenueLoadState::Failed(MarketError::Timeout),
    );
    hub.state
        .write()
        .credentials_needed
        .insert(VenueId::Longbridge, true);
    assert_eq!(
        resolve_overlay_listing(
            SentimentMarket::UsStocks,
            Some(&spy.key),
            Some(&catalog),
            lookup
        ),
        OverlayResolution::NeedsCredentials(VenueId::Longbridge)
    );

    hub.set_venue_state(VenueId::Longbridge, VenueLoadState::Loaded);
    hub.set_catalog(Vec::new(), vec![spy_alt.clone()]);
    let alt_catalog = hub.snapshot();
    assert_eq!(
        resolve_overlay_listing(SentimentMarket::UsStocks, None, Some(&alt_catalog), lookup),
        OverlayResolution::Ready(spy_alt.key)
    );
    assert_eq!(
        resolve_overlay_listing(SentimentMarket::UsStocks, None, None, lookup),
        OverlayResolution::Unavailable
    );

    hub.set_venue_state(VenueId::Okx, VenueLoadState::Loaded);
    hub.set_venue_state(VenueId::Hyperliquid, VenueLoadState::Loaded);
    assert_eq!(
        resolve_overlay_listing(SentimentMarket::Crypto, None, Some(&alt_catalog), lookup),
        OverlayResolution::Unavailable
    );

    assert!(!format_listing_key(&btc_usdt.key).is_empty());

    let mut cfg = FearAndGreedConfig::default();
    assert_eq!(referenced_overlay_venues(&cfg), VenueMask::EMPTY);

    cfg.show_price_overlay = true;
    assert_eq!(
        referenced_overlay_venues(&cfg),
        VenueMask::single(VenueId::Binance)
    );

    cfg.active_market = SentimentMarket::UsStocks;
    assert_eq!(
        referenced_overlay_venues(&cfg),
        VenueMask::single(VenueId::Longbridge)
    );

    cfg.set_overlay_symbol(SentimentMarket::UsStocks, Some(okx_btc.key));
    assert_eq!(
        referenced_overlay_venues(&cfg),
        VenueMask::single(VenueId::Okx)
    );
}

#[test]
fn stream_service_and_price_overlay_service_deliver_events() {
    let rt = test_runtime();
    let handle = rt.handle().clone();
    rt.block_on(async move {
        let kytrix = Arc::new(InMemoryKytrixHub::new());
        kytrix.set_entitlements(Some(entitled(false)));
        let ts = UnixMillis::new(1_780_000_000_000).expect("ts");
        kytrix.state.write().fear_and_greed = Ok(Some(ModelFearAndGreedSnapshot {
            crypto: Some(CryptoFearAndGreedSeries {
                current_score_bps: 6500,
                history: vec![FearAndGreedHistoryPoint {
                    date: CalendarDate {
                        year: 2026,
                        month: 5,
                        day: 1,
                    },
                    score_bps: 6500,
                }],
                updated_at_ms: ts,
            }),
            us_stocks: None,
            updated_at_ms: ts,
        }));

        let mut stream_svc =
            FearAndGreedStreamService::new(kytrix.clone(), handle.clone(), Dispatcher::new());
        stream_svc.start();

        let deadline = Instant::now() + Duration::from_secs(2);
        let mut saw_denied = false;
        while Instant::now() < deadline && !saw_denied {
            for ev in stream_svc.drain_events() {
                if matches!(
                    ev,
                    FearAndGreedStreamEvent::Failed(FearAndGreedError::EntitlementRequired)
                ) {
                    saw_denied = true;
                }
            }
            if !saw_denied {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }
        assert!(saw_denied);

        kytrix.set_entitlements(Some(entitled(true)));
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut saw_loaded = false;
        while Instant::now() < deadline && !saw_loaded {
            for ev in stream_svc.drain_events() {
                if matches!(ev, FearAndGreedStreamEvent::Loaded(_)) {
                    saw_loaded = true;
                }
            }
            if !saw_loaded {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }
        assert!(saw_loaded);
        stream_svc.shutdown();

        let market = Arc::new(InMemoryMarketHub::new());
        let listing = ListingKey::new(
            VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT),
            "BTCUSDT",
        );
        market.state.write().candles.insert(
            listing.clone(),
            Ok(vec![Candle {
                open_time: UnixMillis::new(20_500 * MS_PER_DAY).expect("ts"),
                open: Decimal::new(90_000, 0),
                high: Decimal::new(91_000, 0),
                low: Decimal::new(89_000, 0),
                close: Decimal::new(90_500, 0),
                volume: Decimal::ONE,
                quote_volume: Decimal::ZERO,
                is_closed: true,
            }]),
        );

        let mut price_svc = PriceOverlayService::new(market.clone(), handle, Dispatcher::new());
        let req_gen =
            price_svc.fetch_candles(SentimentMarket::Crypto, listing.clone(), 1, &[20_500]);
        assert_eq!(price_svc.active_generation(), req_gen);

        let deadline = Instant::now() + Duration::from_secs(2);
        let mut saw_candles = false;
        while Instant::now() < deadline && !saw_candles {
            for ev in price_svc.drain_events() {
                if let PriceOverlayEvent::Loaded {
                    request_gen,
                    candles,
                    ..
                } = ev
                {
                    assert_eq!(request_gen, req_gen);
                    assert_eq!(candles.len(), 1);
                    saw_candles = true;
                }
            }
            if !saw_candles {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }
        assert!(saw_candles);

        market.state.write().candles.insert(
            listing.clone(),
            Err(MarketError::VenueNotLoaded(VenueId::Binance)),
        );
        let err_gen = price_svc.fetch_candles(SentimentMarket::Crypto, listing, 1, &[20_500]);
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut saw_fail = false;
        while Instant::now() < deadline && !saw_fail {
            for ev in price_svc.drain_events() {
                if let PriceOverlayEvent::Failed {
                    request_gen, error, ..
                } = ev
                {
                    assert_eq!(request_gen, err_gen);
                    assert_eq!(error, MarketError::VenueNotLoaded(VenueId::Binance));
                    saw_fail = true;
                }
            }
            if !saw_fail {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }
        assert!(saw_fail);
        price_svc.shutdown();
    });
}

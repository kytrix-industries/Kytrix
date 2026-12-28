use data_core::{decimal::Decimal, time::UnixMillis};
use i18n::locale::Locale;
use market_model::{
    market::{OrderBookLevel, TradeSide},
    prediction::{
        PredictionCandle, PredictionEventDetail, PredictionEventRef, PredictionLeg,
        PredictionLegRef, PredictionMarket, PredictionMarketRef, PredictionMarketStatus,
        PredictionOracleStatus, PredictionOrderBook, PredictionOrderBookUpdate,
        PredictionPricePoint, PredictionRange, PredictionSeries, PredictionTrade,
    },
    venue::{POLYMARKET_PREDICT, VenueId, VenueRoute},
};
use smol_str::SmolStr;

use crate::store::{
    DEFAULT_TOP_SERIES, GroupedBookSnapshot, MAX_VISIBLE_SERIES, PredictionBookEngine, SeriesStore,
    TRADE_TAPE_CAPACITY, TradeTapeRing, TranslationCache,
};

fn ev_ref() -> PredictionEventRef {
    PredictionEventRef {
        route: VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT),
        event_id: SmolStr::new_static("ev-1"),
    }
}

fn leg_ref(market_id: &str, leg_id: &str) -> PredictionLegRef {
    PredictionLegRef {
        market: PredictionMarketRef {
            event: ev_ref(),
            market_id: SmolStr::new(market_id),
        },
        leg_id: SmolStr::new(leg_id),
    }
}

fn make_market(id: &str, label: &str, legs: Vec<(&str, &str, i64)>) -> PredictionMarket {
    let mref = PredictionMarketRef {
        event: ev_ref(),
        market_id: SmolStr::new(id),
    };
    let built_legs: Vec<PredictionLeg> = legs
        .into_iter()
        .map(|(lid, llabel, bps)| PredictionLeg {
            leg: PredictionLegRef {
                market: mref.clone(),
                leg_id: SmolStr::new(lid),
            },
            label: SmolStr::new(llabel),
            probability: Some(Decimal::new(bps, 4)),
        })
        .collect();
    let default_leg = built_legs.first().map(|l| l.leg.clone());
    PredictionMarket {
        market: mref,
        label: SmolStr::new(label),
        group_key: SmolStr::new_static(""),
        group_label: SmolStr::new_static(""),
        status: PredictionMarketStatus::Open,
        oracle_status: PredictionOracleStatus::Active,
        resolved_outcome: None,
        headline: false,
        volume: None,
        volume_24h: None,
        liquidity: None,
        open_interest: None,
        change_24h: None,
        best_bid: None,
        best_ask: None,
        tick_size: Some(Decimal::new(1, 2)),
        close_time: None,
        end_time: None,
        description: None,
        condition_id: None,
        legs: built_legs,
        default_leg,
    }
}

#[test]
fn series_store_color_slots_are_deterministic_and_support_3plus_legs() {
    let markets = vec![
        make_market(
            "m1",
            "Alpha",
            vec![("yes", "Yes", 4500), ("no", "No", 5500)],
        ),
        make_market("m2", "Beta", vec![("yes", "Yes", 3200), ("no", "No", 6800)]),
        make_market(
            "m3",
            "Gamma",
            vec![("yes", "Yes", 1800), ("no", "No", 8200)],
        ),
        make_market(
            "m4",
            "Delta",
            vec![("yes", "Yes", 1200), ("no", "No", 8800)],
        ),
        make_market(
            "m5",
            "Epsilon",
            vec![("yes", "Yes", 500), ("no", "No", 9500)],
        ),
        make_market("m6", "Zeta", vec![("yes", "Yes", 300), ("no", "No", 9700)]),
        make_market("m7", "Eta", vec![("yes", "Yes", 100), ("no", "No", 9900)]),
    ];
    let detail = PredictionEventDetail {
        event: ev_ref(),
        title: SmolStr::new_static("Multi"),
        description: None,
        resolution_source: None,
        external_url: None,
        oracle_status: PredictionOracleStatus::Active,
        tags: Vec::new(),
        mutually_exclusive: Some(true),
        volume: None,
        volume_24h: None,
        liquidity: None,
        open_interest: None,
        close_time: None,
        end_time: None,
        markets,
    };

    let mut store = SeriesStore::new();
    let vis = store.sync_event_detail(&detail, &[]).to_vec();
    assert_eq!(vis.len(), DEFAULT_TOP_SERIES);
    let slot_m1 = store.color_slot(&leg_ref("m1", "yes")).expect("slot m1");
    let slot_m2 = store.color_slot(&leg_ref("m2", "yes")).expect("slot m2");
    assert!(usize::from(slot_m1) < MAX_VISIBLE_SERIES);

    let pinned: Vec<SmolStr> = ["m1", "m2", "m5", "m6", "m7", "m3", "m4"]
        .into_iter()
        .map(SmolStr::new_static)
        .collect();
    let vis2 = store.sync_event_detail(&detail, &pinned).to_vec();
    assert_eq!(vis2.len(), MAX_VISIBLE_SERIES);
    assert_eq!(store.color_slot(&leg_ref("m1", "yes")), Some(slot_m1));
    assert_eq!(store.color_slot(&leg_ref("m2", "yes")), Some(slot_m2));

    let detail_legs = store.sync_detail_market(&detail, Some("m1")).to_vec();
    assert_eq!(detail_legs.len(), 2);
    assert_eq!(store.detail_visible_legs().len(), 2);
    assert_eq!(store.detail_color_slot(&leg_ref("m1", "yes")), Some(0));
    assert_eq!(store.detail_color_slot(&leg_ref("m1", "no")), Some(1));
    assert_eq!(
        store.display_series_label(&leg_ref("m1", "yes"), true),
        "Yes"
    );
    assert_eq!(
        store.display_series_label(&leg_ref("m1", "yes"), false),
        "Alpha"
    );

    let union = store.union_active_legs();
    assert_eq!(union.len(), MAX_VISIBLE_SERIES + 1);
    assert!(union.contains(&leg_ref("m1", "yes")));
    assert!(union.contains(&leg_ref("m1", "no")));

    let leg1 = leg_ref("m1", "yes");
    let leg1_no = leg_ref("m1", "no");
    store.ingest_snapshot(
        PredictionRange::Day1,
        std::slice::from_ref(&leg1),
        &[PredictionSeries {
            leg: leg1.clone(),
            points: vec![PredictionPricePoint {
                timestamp: UnixMillis::new(10_000).expect("ts"),
                probability: Decimal::new(45, 2),
            }],
            candles: vec![PredictionCandle {
                timestamp: UnixMillis::new(10_000).expect("ts"),
                open: Decimal::new(44, 2),
                high: Decimal::new(46, 2),
                low: Decimal::new(43, 2),
                close: Decimal::new(45, 2),
                volume: Decimal::new(100, 0),
                open_interest: None,
            }],
        }],
    );
    assert_eq!(
        store.missing_legs(store.detail_visible_legs(), PredictionRange::Day1),
        vec![leg1_no]
    );
    store.ingest_live(
        PredictionRange::Day1,
        &[PredictionSeries {
            leg: leg1.clone(),
            points: vec![PredictionPricePoint {
                timestamp: UnixMillis::new(20_000).expect("ts"),
                probability: Decimal::new(47, 2),
            }],
            candles: Vec::new(),
        }],
    );
    assert_eq!(store.get(&leg1, PredictionRange::Day1).unwrap().len(), 2);
    assert_eq!(
        store.detail_time_bounds(PredictionRange::Day1),
        Some((10_000, 20_000))
    );
    assert!(store.get(&leg1, PredictionRange::Week1).is_none());

    store.clear_detail_legs();
    assert!(store.detail_visible_legs().is_empty());
    assert_eq!(store.detail_color_slot(&leg1), None);

    let three_way = PredictionEventDetail {
        markets: vec![make_market(
            "match-1",
            "Final",
            vec![
                ("home", "Arsenal", 5200),
                ("draw", "Draw", 2400),
                ("away", "Chelsea", 2400),
            ],
        )],
        ..detail
    };
    let mut store3 = SeriesStore::new();
    let vis3 = store3.sync_event_detail(&three_way, &[]).to_vec();
    assert_eq!(vis3.len(), 3);
    let det3 = store3
        .sync_detail_market(&three_way, Some("match-1"))
        .to_vec();
    assert_eq!(det3.len(), 3);
    assert_eq!(
        store3.detail_color_slot(&leg_ref("match-1", "home")),
        Some(0)
    );
    assert_eq!(
        store3.detail_color_slot(&leg_ref("match-1", "draw")),
        Some(1)
    );
    assert_eq!(
        store3.detail_color_slot(&leg_ref("match-1", "away")),
        Some(2)
    );
    assert_eq!(
        store3.leg_label(&leg_ref("match-1", "home")),
        Some("Arsenal")
    );
    assert_eq!(store3.leg_label(&leg_ref("match-1", "draw")), Some("Draw"));
    assert_eq!(
        store3.leg_label(&leg_ref("match-1", "away")),
        Some("Chelsea")
    );
}

#[test]
fn book_engine_enforces_monotonic_ts_grouping_and_cutoff_skip() {
    let mut engine = PredictionBookEngine::new();
    let leg = leg_ref("m1", "yes");

    assert!(engine.apply_snapshot(&PredictionOrderBook {
        leg: leg.clone(),
        tick_size: Decimal::new(1, 2),
        bids: vec![
            OrderBookLevel {
                price: Decimal::new(49, 2),
                quantity: Decimal::new(4_000, 0),
            },
            OrderBookLevel {
                price: Decimal::new(48, 2),
                quantity: Decimal::new(6_000, 0),
            },
            OrderBookLevel {
                price: Decimal::new(47, 2),
                quantity: Decimal::new(2_000, 0),
            },
        ],
        asks: vec![
            OrderBookLevel {
                price: Decimal::new(51, 2),
                quantity: Decimal::new(4_000, 0),
            },
            OrderBookLevel {
                price: Decimal::new(52, 2),
                quantity: Decimal::new(6_000, 0),
            },
            OrderBookLevel {
                price: Decimal::new(53, 2),
                quantity: Decimal::new(2_000, 0),
            },
        ],
        last_trade_price: Some(Decimal::new(50, 2)),
        timestamp: UnixMillis::new(2_000).expect("ts"),
    }));

    assert!(!engine.apply_snapshot(&PredictionOrderBook {
        leg,
        tick_size: Decimal::new(1, 2),
        bids: Vec::new(),
        asks: Vec::new(),
        last_trade_price: None,
        timestamp: UnixMillis::new(1_000).expect("stale ts"),
    }));
    assert!(!engine.is_empty());

    let mut snap = GroupedBookSnapshot::default();
    engine.group_into(1, 2, Some(0.50), &mut snap);
    assert_eq!(snap.asks.len(), 2);
    assert_eq!(snap.bids.len(), 2);
    assert!((snap.mid.unwrap() - 0.50).abs() < 1e-9);
    assert!((snap.spread.unwrap() - 0.02).abs() < 1e-9);
    assert!(snap.slippage.chips[0].buy_fillable);

    let (ask_cut, bid_cut) = snap.window_cutoffs(2);
    let far_update = PredictionOrderBookUpdate::Levels {
        bids: vec![OrderBookLevel {
            price: Decimal::new(10, 2),
            quantity: Decimal::new(100, 0),
        }],
        asks: vec![OrderBookLevel {
            price: Decimal::new(90, 2),
            quantity: Decimal::new(100, 0),
        }],
        timestamp: UnixMillis::new(3_000).expect("ts"),
    };
    assert!(!engine.update_affects_window(&far_update, ask_cut, bid_cut));

    let near_update = PredictionOrderBookUpdate::Levels {
        bids: vec![OrderBookLevel {
            price: Decimal::new(49, 2),
            quantity: Decimal::new(5_000, 0),
        }],
        asks: Vec::new(),
        timestamp: UnixMillis::new(3_000).expect("ts"),
    };
    assert!(engine.update_affects_window(&near_update, ask_cut, bid_cut));

    engine.group_into(5, 10, Some(0.50), &mut snap);
    assert_eq!(snap.step, Decimal::new(5, 2));
    assert_eq!(snap.asks[0].price, Decimal::new(55, 2));
    assert_eq!(snap.bids[0].price, Decimal::new(45, 2));
}

#[test]
fn trade_tape_ring_bounds_at_500_dedups_tracks_o1_sums_and_filters() {
    let mut ring = TradeTapeRing::new();
    let leg = leg_ref("m1", "yes");

    let mut batch = Vec::new();
    for i in 0..(TRADE_TAPE_CAPACITY + 20) {
        let side = if i % 2 == 0 {
            TradeSide::Buy
        } else {
            TradeSide::Sell
        };
        let notional = if i == TRADE_TAPE_CAPACITY + 19 {
            15_000
        } else {
            100
        };
        batch.push(PredictionTrade {
            trade_id: SmolStr::new(format!("t-{i}")),
            leg: leg.clone(),
            price: Decimal::new(50, 2),
            size: Decimal::new(notional * 2, 0),
            notional: Decimal::new(notional, 0),
            side,
            timestamp: UnixMillis::new(1_000 + i as i64).expect("ts"),
        });
    }

    let out = ring.ingest_batch(&batch, 10_000.0, true);
    assert_eq!(out.added_count, TRADE_TAPE_CAPACITY + 20);
    assert!(out.whale_triggered);
    assert_eq!(ring.len(), TRADE_TAPE_CAPACITY);

    let dup = ring.ingest_batch(&batch[batch.len() - 5..], 10_000.0, true);
    assert_eq!(dup.added_count, 0);
    assert!(!dup.whale_triggered);

    let manual_buy: f64 = ring
        .rows()
        .iter()
        .filter(|r| r.side == TradeSide::Buy)
        .map(|r| r.notional)
        .sum();
    let manual_sell: f64 = ring
        .rows()
        .iter()
        .filter(|r| r.side == TradeSide::Sell)
        .map(|r| r.notional)
        .sum();
    assert!((ring.buy_notional_sum() - manual_buy).abs() < 1e-6);
    assert!((ring.sell_notional_sum() - manual_sell).abs() < 1e-6);

    ring.set_min_notional(1_000.0);
    assert_eq!(ring.filtered_indices().len(), 1);
    assert_eq!(ring.filtered_row(0).unwrap().notional, 15_000.0);
}

#[test]
fn series_store_empty_snapshot_marks_fetched_no_refetch_loop() {
    let mut store = SeriesStore::new();
    let leg_a = leg_ref("m-empty", "yes");
    let leg_b = leg_ref("m-empty", "no");
    let req = [leg_a.clone(), leg_b.clone()];

    assert_eq!(store.missing_legs(&req, PredictionRange::Day1), req);
    assert!(store.ingest_snapshot(PredictionRange::Day1, &req, &[]));
    assert!(store.missing_legs(&req, PredictionRange::Day1).is_empty());
    assert!(
        store
            .get(&leg_a, PredictionRange::Day1)
            .expect("empty buffer a")
            .is_empty()
    );
    assert!(
        store
            .get(&leg_b, PredictionRange::Day1)
            .expect("empty buffer b")
            .is_empty()
    );
    assert_eq!(store.visible_time_bounds(PredictionRange::Day1), None);
    assert_eq!(store.missing_legs(&req, PredictionRange::Week1), req);

    assert!(store.ingest_live(
        PredictionRange::Day1,
        &[PredictionSeries {
            leg: leg_a.clone(),
            points: vec![PredictionPricePoint {
                timestamp: UnixMillis::new(50_000).expect("ts"),
                probability: Decimal::new(61, 2),
            }],
            candles: Vec::new(),
        }],
    ));
    assert_eq!(store.get(&leg_a, PredictionRange::Day1).unwrap().len(), 1);
    assert_eq!(
        store
            .get(&leg_a, PredictionRange::Day1)
            .unwrap()
            .bounds_ms(),
        Some((50_000, 50_000))
    );

    assert!(store.ingest_snapshot(PredictionRange::Day1, &req, &[]));
    assert!(store.get(&leg_a, PredictionRange::Day1).unwrap().is_empty());
    assert!(store.missing_legs(&req, PredictionRange::Day1).is_empty());
}

#[test]
fn translation_cache_isolates_by_locale() {
    let mut cache = TranslationCache::new();
    cache.insert_batch(
        Locale::ZhCn,
        vec![(SmolStr::new_static("title"), SmolStr::new_static("标题"))],
    );
    assert_eq!(cache.get(Locale::ZhCn, "title"), Some("标题"));
    assert_eq!(cache.get(Locale::En, "title"), None);
    cache.clear();
    assert!(cache.is_empty());
}

#[test]
fn book_ws_metadata_while_empty_does_not_drop_initial_rest_snapshot() {
    let mut engine = PredictionBookEngine::new();
    let leg = leg_ref("m-meta", "yes");

    assert!(engine.apply_update(&PredictionOrderBookUpdate::TickSize {
        tick_size: Decimal::new(1, 3),
        timestamp: UnixMillis::new(1_050).expect("ts"),
    }));
    assert!(engine.apply_update(&PredictionOrderBookUpdate::LastTrade {
        price: Decimal::new(55, 2),
        timestamp: UnixMillis::new(1_060).expect("ts"),
    }));
    assert!(engine.is_empty());
    assert_eq!(engine.last_timestamp_ms(), Some(1_060));
    assert_eq!(engine.last_levels_timestamp_ms(), None);

    assert!(engine.apply_snapshot(&PredictionOrderBook {
        leg: leg.clone(),
        tick_size: Decimal::new(1, 2),
        bids: vec![OrderBookLevel {
            price: Decimal::new(49, 2),
            quantity: Decimal::new(400, 0),
        }],
        asks: vec![OrderBookLevel {
            price: Decimal::new(51, 2),
            quantity: Decimal::new(500, 0),
        }],
        last_trade_price: Some(Decimal::new(50, 2)),
        timestamp: UnixMillis::new(1_000).expect("ts"),
    }));
    assert!(!engine.is_empty());
    assert_eq!(engine.best_bid(), Some(Decimal::new(49, 2)));
    assert_eq!(engine.best_ask(), Some(Decimal::new(51, 2)));
    assert_eq!(engine.tick_size(), Decimal::new(1, 3));
    assert_eq!(engine.last_trade_price(), Some(Decimal::new(55, 2)));
    assert_eq!(engine.last_levels_timestamp_ms(), Some(1_000));
    assert_eq!(engine.last_timestamp_ms(), Some(1_060));

    assert!(!engine.apply_update(&PredictionOrderBookUpdate::LastTrade {
        price: Decimal::new(40, 2),
        timestamp: UnixMillis::new(1_040).expect("stale meta ts"),
    }));
    assert_eq!(engine.last_trade_price(), Some(Decimal::new(55, 2)));

    assert!(engine.apply_update(&PredictionOrderBookUpdate::Levels {
        bids: vec![OrderBookLevel {
            price: Decimal::new(50, 2),
            quantity: Decimal::new(600, 0),
        }],
        asks: Vec::new(),
        timestamp: UnixMillis::new(1_020).expect("levels ts"),
    }));
    assert_eq!(engine.best_bid(), Some(Decimal::new(50, 2)));
    assert_eq!(engine.last_levels_timestamp_ms(), Some(1_020));
    assert_eq!(engine.last_timestamp_ms(), Some(1_060));

    assert!(!engine.apply_snapshot(&PredictionOrderBook {
        leg: leg.clone(),
        tick_size: Decimal::new(1, 2),
        bids: Vec::new(),
        asks: Vec::new(),
        last_trade_price: None,
        timestamp: UnixMillis::new(1_010).expect("stale snap ts"),
    }));
    assert_eq!(engine.best_bid(), Some(Decimal::new(50, 2)));

    engine.clear();
    assert_eq!(engine.last_timestamp_ms(), None);
    assert_eq!(engine.last_levels_timestamp_ms(), None);

    assert!(engine.apply_update(&PredictionOrderBookUpdate::Replace {
        bids: vec![OrderBookLevel {
            price: Decimal::new(58, 2),
            quantity: Decimal::new(5_000, 0),
        }],
        asks: vec![OrderBookLevel {
            price: Decimal::new(60, 2),
            quantity: Decimal::new(5_000, 0),
        }],
        timestamp: UnixMillis::new(5_000).expect("ws replace ts"),
    }));
    assert_eq!(engine.last_levels_timestamp_ms(), Some(5_000));
    assert!(!engine.apply_snapshot(&PredictionOrderBook {
        leg: leg.clone(),
        tick_size: Decimal::new(1, 2),
        bids: vec![OrderBookLevel {
            price: Decimal::new(30, 2),
            quantity: Decimal::new(100, 0),
        }],
        asks: vec![OrderBookLevel {
            price: Decimal::new(70, 2),
            quantity: Decimal::new(100, 0),
        }],
        last_trade_price: Some(Decimal::new(50, 2)),
        timestamp: UnixMillis::new(2_000).expect("stale rest ts"),
    }));
    assert_eq!(engine.best_bid(), Some(Decimal::new(58, 2)));

    engine.clear();
    assert!(engine.apply_update(&PredictionOrderBookUpdate::LastTrade {
        price: Decimal::new(62, 2),
        timestamp: UnixMillis::new(1_050).expect("ts"),
    }));
    assert!(engine.apply_snapshot(&PredictionOrderBook {
        leg: leg.clone(),
        tick_size: Decimal::new(1, 3),
        bids: vec![OrderBookLevel {
            price: Decimal::new(60, 2),
            quantity: Decimal::new(100, 0),
        }],
        asks: Vec::new(),
        last_trade_price: Some(Decimal::new(59, 2)),
        timestamp: UnixMillis::new(1_000).expect("ts"),
    }));
    assert_eq!(engine.tick_size(), Decimal::new(1, 3));
    assert_eq!(engine.last_trade_price(), Some(Decimal::new(62, 2)));

    engine.clear();
    assert!(engine.apply_update(&PredictionOrderBookUpdate::TickSize {
        tick_size: Decimal::new(1, 3),
        timestamp: UnixMillis::new(1_050).expect("ts"),
    }));
    assert!(engine.apply_snapshot(&PredictionOrderBook {
        leg,
        tick_size: Decimal::new(1, 2),
        bids: vec![OrderBookLevel {
            price: Decimal::new(60, 2),
            quantity: Decimal::new(100, 0),
        }],
        asks: Vec::new(),
        last_trade_price: Some(Decimal::new(61, 2)),
        timestamp: UnixMillis::new(1_000).expect("ts"),
    }));
    assert_eq!(engine.tick_size(), Decimal::new(1, 3));
    assert_eq!(engine.last_trade_price(), Some(Decimal::new(61, 2)));
}

#[test]
fn series_live_zero_point_does_not_poison_missing_legs() {
    let mut store = SeriesStore::new();
    let leg_a = leg_ref("m-live", "yes");
    let leg_b = leg_ref("m-live", "no");
    let req = [leg_a.clone(), leg_b.clone()];
    let initial_version = store.version();

    assert!(!store.ingest_live(
        PredictionRange::Day1,
        &[PredictionSeries {
            leg: leg_a.clone(),
            points: Vec::new(),
            candles: Vec::new(),
        }],
    ));
    assert_eq!(store.version(), initial_version);
    assert!(store.get(&leg_a, PredictionRange::Day1).is_none());
    assert_eq!(store.missing_legs(&req, PredictionRange::Day1), req);

    assert!(store.ingest_live(
        PredictionRange::Day1,
        &[PredictionSeries {
            leg: leg_a.clone(),
            points: Vec::new(),
            candles: vec![PredictionCandle {
                timestamp: UnixMillis::new(10_000).expect("ts"),
                open: Decimal::new(40, 2),
                high: Decimal::new(45, 2),
                low: Decimal::new(38, 2),
                close: Decimal::new(44, 2),
                volume: Decimal::new(250, 0),
                open_interest: None,
            }],
        }],
    ));
    assert!(store.get(&leg_a, PredictionRange::Day1).is_some());
    assert_eq!(
        store.missing_legs(&req, PredictionRange::Day1),
        vec![leg_b.clone()]
    );

    assert!(store.ingest_live(
        PredictionRange::Day1,
        &[PredictionSeries {
            leg: leg_b,
            points: vec![PredictionPricePoint {
                timestamp: UnixMillis::new(20_000).expect("ts"),
                probability: Decimal::new(56, 2),
            }],
            candles: Vec::new(),
        }],
    ));
    assert!(store.missing_legs(&req, PredictionRange::Day1).is_empty());
}

#[test]
fn book_cold_empty_levels_delta_does_not_drop_initial_rest_snapshot() {
    let mut engine = PredictionBookEngine::new();
    let leg = leg_ref("m-cold-levels", "yes");

    assert!(engine.apply_update(&PredictionOrderBookUpdate::Levels {
        bids: Vec::new(),
        asks: Vec::new(),
        timestamp: UnixMillis::new(1_100).expect("empty levels ts"),
    }));
    assert!(engine.is_empty());
    assert_eq!(engine.last_levels_timestamp_ms(), None);

    assert!(engine.apply_update(&PredictionOrderBookUpdate::Levels {
        bids: vec![OrderBookLevel {
            price: Decimal::new(49, 2),
            quantity: Decimal::ZERO,
        }],
        asks: vec![OrderBookLevel {
            price: Decimal::new(51, 2),
            quantity: Decimal::ZERO,
        }],
        timestamp: UnixMillis::new(1_150).expect("zero cancel levels ts"),
    }));
    assert!(engine.is_empty());
    assert_eq!(engine.last_levels_timestamp_ms(), None);

    assert!(engine.apply_snapshot(&PredictionOrderBook {
        leg: leg.clone(),
        tick_size: Decimal::new(1, 2),
        bids: vec![OrderBookLevel {
            price: Decimal::new(49, 2),
            quantity: Decimal::new(400, 0),
        }],
        asks: vec![OrderBookLevel {
            price: Decimal::new(51, 2),
            quantity: Decimal::new(500, 0),
        }],
        last_trade_price: Some(Decimal::new(50, 2)),
        timestamp: UnixMillis::new(1_000).expect("initial rest ts"),
    }));
    assert!(!engine.is_empty());
    assert_eq!(engine.best_bid(), Some(Decimal::new(49, 2)));
    assert_eq!(engine.best_ask(), Some(Decimal::new(51, 2)));
    assert_eq!(engine.last_levels_timestamp_ms(), Some(1_000));

    assert!(engine.apply_update(&PredictionOrderBookUpdate::Levels {
        bids: vec![OrderBookLevel {
            price: Decimal::new(49, 2),
            quantity: Decimal::ZERO,
        }],
        asks: vec![OrderBookLevel {
            price: Decimal::new(51, 2),
            quantity: Decimal::ZERO,
        }],
        timestamp: UnixMillis::new(1_200).expect("drain cancel ts"),
    }));
    assert!(engine.is_empty());
    assert_eq!(engine.last_levels_timestamp_ms(), Some(1_200));

    assert!(!engine.apply_snapshot(&PredictionOrderBook {
        leg: leg.clone(),
        tick_size: Decimal::new(1, 2),
        bids: vec![OrderBookLevel {
            price: Decimal::new(45, 2),
            quantity: Decimal::new(100, 0),
        }],
        asks: Vec::new(),
        last_trade_price: None,
        timestamp: UnixMillis::new(1_180).expect("stale rest ts"),
    }));
    assert!(engine.is_empty());

    engine.clear();
    assert!(engine.apply_update(&PredictionOrderBookUpdate::Replace {
        bids: Vec::new(),
        asks: Vec::new(),
        timestamp: UnixMillis::new(2_100).expect("empty replace ts"),
    }));
    assert!(engine.is_empty());
    assert_eq!(engine.last_levels_timestamp_ms(), Some(2_100));
    assert!(!engine.apply_snapshot(&PredictionOrderBook {
        leg: leg.clone(),
        tick_size: Decimal::new(1, 2),
        bids: vec![OrderBookLevel {
            price: Decimal::new(48, 2),
            quantity: Decimal::new(200, 0),
        }],
        asks: Vec::new(),
        last_trade_price: None,
        timestamp: UnixMillis::new(2_000).expect("older rest after replace ts"),
    }));

    engine.clear();
    assert!(engine.apply_update(&PredictionOrderBookUpdate::Levels {
        bids: vec![OrderBookLevel {
            price: Decimal::new(52, 2),
            quantity: Decimal::new(300, 0),
        }],
        asks: Vec::new(),
        timestamp: UnixMillis::new(3_100).expect("positive levels ts"),
    }));
    assert!(!engine.is_empty());
    assert_eq!(engine.last_levels_timestamp_ms(), Some(3_100));
    assert!(!engine.apply_snapshot(&PredictionOrderBook {
        leg,
        tick_size: Decimal::new(1, 2),
        bids: vec![OrderBookLevel {
            price: Decimal::new(40, 2),
            quantity: Decimal::new(100, 0),
        }],
        asks: Vec::new(),
        last_trade_price: None,
        timestamp: UnixMillis::new(3_000).expect("stale rest after live levels ts"),
    }));
    assert_eq!(engine.best_bid(), Some(Decimal::new(52, 2)));
}

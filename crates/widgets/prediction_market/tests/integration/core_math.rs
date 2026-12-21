use market_model::{
    market::{OrderBookLevel, TradeSide},
    prediction::{
        PredictionEventRef, PredictionLegRef, PredictionMarketRef, PredictionMarketStatus,
        PredictionTrade,
    },
    venue::{POLYMARKET_PREDICT, VenueId, VenueRoute},
};
use proptest::prelude::*;
use smol_str::SmolStr;
use widget_prediction_market::{
    config::{
        BOOK_GROUPING_OPTIONS, CurveStyle, DepthYAxisUnit, MAX_CHART_CURVES, OddsDisplayUnit,
        PredictionMarketTabConfig, ProbabilityScaleMode, SUB_PANEL_RATIO_MAX, SUB_PANEL_RATIO_MIN,
        snap_book_grouping,
    },
    math::{
        BookLevelF64, DecimateTarget, LOGIT_MAX_PROB, LOGIT_MIN_PROB, OverroundClass, YRange,
        adaptive_probability_ticks, compute_depth_cumulative, compute_overround,
        compute_vwap_slippage, decimate_column_4pt, format_odds, logit, sigmoid,
    },
    store::{MAX_TRADE_RING, OutcomesIndex, TradeTapeStore},
};

use crate::common::{dec, make_multi_outcome_event};

proptest! {
    #[test]
    fn logit_sigmoid_roundtrip_and_clamping(p in 0.0f64..=1.0) {
        let clamped = p.clamp(LOGIT_MIN_PROB, LOGIT_MAX_PROB);
        let round = sigmoid(logit(p));
        prop_assert!((round - clamped).abs() < 1e-9);
    }

    #[test]
    fn logit_monotonic_on_open_interval(a in 0.002f64..0.49, b in 0.50f64..0.998) {
        prop_assert!(logit(a) < logit(b));
    }

    #[test]
    fn odds_formatters_never_panic_and_non_empty(p in 0.0f64..=1.0) {
        for unit in OddsDisplayUnit::ALL {
            let s = format_odds(p, unit);
            prop_assert!(!s.is_empty());
        }
    }

    #[test]
    fn column_decimation_preserves_extrema_and_bounds(
        raw_probs in proptest::collection::vec(0.01f64..0.99, 200..2500),
        plot_width in 80.0f32..600.0
    ) {
        let n = raw_probs.len();
        let ts: Vec<i64> = (0..n).map(|i| 1_700_000_000_000 + (i as i64) * 1_000).collect();
        let x_min = ts[0];
        let x_max = ts[n - 1];
        let y_range = YRange::sanitized(0.0, 1.0);
        let mut pts = Vec::new();
        decimate_column_4pt(
            &ts,
            &raw_probs,
            DecimateTarget {
                x_min,
                x_max,
                plot_left: 0.0,
                plot_width,
                mode: ProbabilityScaleMode::Full01,
                y_range,
                plot_top: 0.0,
                plot_bottom: 400.0,
                style: CurveStyle::Linear,
            },
            &mut pts,
        );
        let max_allowed = ((plot_width.ceil() as usize) + 2) * 4;
        prop_assert!(pts.len() <= max_allowed, "len={} > max={}", pts.len(), max_allowed);

        let raw_min_y = raw_probs.iter().copied().fold(f64::INFINITY, f64::min);
        let raw_max_y = raw_probs.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        let expected_top_y = (400.0 * (1.0 - raw_max_y)) as f32;
        let expected_bot_y = (400.0 * (1.0 - raw_min_y)) as f32;
        let dec_top_y = pts.iter().map(|p| p.y.0).fold(f32::INFINITY, f32::min);
        let dec_bot_y = pts.iter().map(|p| p.y.0).fold(f32::NEG_INFINITY, f32::max);
        prop_assert!((dec_top_y - expected_top_y).abs() < 1e-2);
        prop_assert!((dec_bot_y - expected_bot_y).abs() < 1e-2);
    }

    #[test]
    fn config_normalize_clamps_invalid_inputs(
        ratio in -5.0f32..5.0,
        grouping in 0u16..500,
        min_notional in -100.0f64..1000.0,
        pin_count in 0usize..24
    ) {
        let mut cfg = PredictionMarketTabConfig {
            sub_panel_ratio: ratio,
            book_grouping: grouping,
            trade_min_notional: min_notional,
            pinned_market_ids: (0..pin_count).map(|i| SmolStr::from(format!("m-{i}"))).collect(),
            ..Default::default()
        };
        cfg.normalize();
        prop_assert!(cfg.sub_panel_ratio >= SUB_PANEL_RATIO_MIN && cfg.sub_panel_ratio <= SUB_PANEL_RATIO_MAX);
        prop_assert!(BOOK_GROUPING_OPTIONS.contains(&cfg.book_grouping));
        prop_assert!(cfg.trade_min_notional >= 0.0);
        prop_assert!(cfg.pinned_market_ids.len() <= MAX_CHART_CURVES);
    }
}

#[test]
fn adaptive_logit_ticks_keep_midpoint_and_spacing() {
    let mut ticks = Vec::new();
    adaptive_probability_ticks(
        ProbabilityScaleMode::Logit,
        YRange::sanitized(0.01, 0.99),
        320.0,
        28.0,
        &mut ticks,
    );
    assert!(ticks.contains(&0.50));
    assert!(ticks.windows(2).all(|w| w[0] < w[1]));
}

#[test]
fn overround_classification_covers_all_regimes() {
    let thin = compute_overround(true, &[0.49, 0.49], None, None).unwrap();
    assert_eq!(thin.class, OverroundClass::Thin);

    let normal = compute_overround(true, &[0.505, 0.505], None, None).unwrap();
    assert_eq!(normal.class, OverroundClass::Normal);

    let wide = compute_overround(true, &[0.60, 0.55], None, None).unwrap();
    assert_eq!(wide.class, OverroundClass::Wide);

    let binary = compute_overround(false, &[], Some(0.52), Some(0.49)).unwrap();
    assert!((binary.sum_prob - 1.01).abs() < 1e-9);
}

#[test]
fn vwap_slippage_and_depth_cumulative_contracts() {
    let levels = vec![
        BookLevelF64 {
            price: 0.50,
            size: 100.0,
        },
        BookLevelF64 {
            price: 0.55,
            size: 200.0,
        },
    ];
    let res = compute_vwap_slippage(&levels, 200.0).unwrap();
    assert!(res.fully_filled);
    assert!((res.vwap - 0.525).abs() < 1e-9);
    assert!((res.slippage_pct - 5.0).abs() < 1e-6);

    let mut depth = Vec::new();
    compute_depth_cumulative(&levels, DepthYAxisUnit::NotionalUsdc, &mut depth);
    assert_eq!(depth.len(), 2);
    assert!(depth[1].cum_y > depth[0].cum_y);
    assert!((depth[1].cum_y - (50.0 + 110.0)).abs() < 1e-9);
}

#[test]
fn trade_tape_ring_caps_at_500_with_dedup() {
    let leg = PredictionLegRef {
        market: PredictionMarketRef {
            event: PredictionEventRef {
                route: VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT),
                event_id: SmolStr::new_static("ev"),
            },
            market_id: SmolStr::new_static("m"),
        },
        leg_id: SmolStr::new_static("y"),
    };
    let mut store = TradeTapeStore::default();
    let mut batch = Vec::with_capacity(600);
    for i in 0..600 {
        batch.push(PredictionTrade {
            trade_id: SmolStr::from(format!("tr-{i}")),
            leg: leg.clone(),
            price: dec(0.5),
            size: dec(10.0),
            notional: dec(5.0),
            side: if i % 2 == 0 {
                TradeSide::Buy
            } else {
                TradeSide::Sell
            },
            timestamp: data_core::time::UnixMillis::new(1_700_000_000_000 + i as i64).unwrap(),
        });
    }
    let rep1 = store.ingest_trades(&batch, 1_000.0);
    assert_eq!(rep1.inserted, 600);
    assert_eq!(store.rows.len(), MAX_TRADE_RING);

    let dup = store.ingest_trades(&batch[550..600], 1_000.0);
    assert_eq!(dup.inserted, 0);
    assert_eq!(store.rows.len(), MAX_TRADE_RING);
    assert!((store.buy_notional_total + store.sell_notional_total - 2500.0).abs() < 1e-6);
}

#[test]
fn config_serde_roundtrip_and_snap_grouping() {
    let cfg = PredictionMarketTabConfig {
        book_grouping: 7,
        sub_panel_ratio: 0.99,
        ..Default::default()
    }
    .normalized();
    assert_eq!(snap_book_grouping(7), 10);
    assert_eq!(cfg.book_grouping, 10);
    let json = serde_json::to_string(&cfg).expect("serialize");
    let decoded: PredictionMarketTabConfig = serde_json::from_str(&json).expect("deserialize");
    assert_eq!(cfg, decoded);

    let _unused_level = OrderBookLevel {
        price: dec(0.5),
        quantity: dec(1.0),
    };
}

#[test]
fn binary_overround_works_when_mutually_exclusive_true_and_closed_excluded() {
    let bin_ev = make_multi_outcome_event("ev-bin-ov", 1);
    let mut bin_idx = OutcomesIndex::default();
    bin_idx.rebuild_from_event(&bin_ev);
    let ov = bin_idx
        .overround(true)
        .expect("single open binary market returns overround even when mutually_exclusive=true");
    assert!(ov.sum_prob > 0.9 && ov.sum_prob < 1.1);

    let mut closed_multi = make_multi_outcome_event("ev-closed-ov", 3);
    for m in &mut closed_multi.markets {
        m.open = false;
        m.status = PredictionMarketStatus::Resolved;
    }
    let mut closed_idx = OutcomesIndex::default();
    closed_idx.rebuild_from_event(&closed_multi);
    assert!(closed_idx.overround(true).is_none());
}

use data_core::time::UnixMillis;
use kytrix_model::domains::{MAX_INDEX_INTRADAY_POINTS, MarketIndexAssetClass};
use proptest::prelude::*;
use ui::math::{LogicalRect, px};
use widget_market_indices::{
    config::MarketIndicesConfig,
    engine::{MarketIndicesEngine, UniverseId},
    format::{format_price, format_signed_bps, normalized_move},
    model::{IntradayBuffer, MarketIndexQuote, prepare_catalog, resolve_session_state},
    scene::{SceneScratch, TREEMAP_MIN_WEIGHT, compute_heatmap_layout_into},
};

use crate::fixtures::{default_now_ms, make_catalog, make_selection_from_catalog, ts};

proptest! {
    #[test]
    fn normalized_move_always_bounded_and_finite(
        last in -1000.0_f64..100000.0_f64,
        prev in -1000.0_f64..100000.0_f64,
        pct in -500.0_f64..500.0_f64,
        ac_idx in 0usize..7usize,
    ) {
        let classes = [
            MarketIndexAssetClass::EquityIndex,
            MarketIndexAssetClass::Forex,
            MarketIndexAssetClass::BondYield,
            MarketIndexAssetClass::Commodity,
            MarketIndexAssetClass::Volatility,
            MarketIndexAssetClass::Crypto,
            MarketIndexAssetClass::Other,
        ];
        let ac = classes[ac_idx];
        let q = MarketIndexQuote {
            last_price: last,
            open_price: prev,
            high_price: last.max(prev),
            low_price: last.min(prev),
            prev_close_price: prev,
            change_pct: pct,
            is_trading: true,
            timestamp: default_now_ms(),
        };
        let nm = normalized_move(q, ac);
        prop_assert!(nm.is_finite());
        prop_assert!((-1.0..=1.0).contains(&nm));
    }

    #[test]
    fn price_and_bps_formatting_never_emit_negative_zero(
        val in -1e-9_f64..1e-9_f64,
        decimals in 0u8..6u8,
    ) {
        let eq = format_price(val, MarketIndexAssetClass::EquityIndex, decimals);
        let by = format_price(val, MarketIndexAssetClass::BondYield, decimals);
        let bps = format_signed_bps(val);
        prop_assert!(!eq.starts_with('-'), "got {eq}");
        prop_assert!(!by.starts_with('-'), "got {by}");
        prop_assert!(!bps.starts_with('-'), "got {bps}");
    }

    #[test]
    fn intraday_buffer_respects_capacity_and_extrema(
        prices in proptest::collection::vec(10.0_f64..10_000.0_f64, 1..400),
    ) {
        let mut buf = IntradayBuffer::new(MarketIndexAssetClass::EquityIndex);
        let base_ms = default_now_ms().as_i64();
        for (i, &price) in prices.iter().enumerate() {
            let q = MarketIndexQuote {
                last_price: price,
                open_price: price,
                high_price: price,
                low_price: price,
                prev_close_price: price,
                change_pct: 0.0,
                is_trading: true,
                timestamp: ts(base_ms + (i as i64) * 180_000),
            };
            buf.ingest_quote(&q, MarketIndexAssetClass::EquityIndex);
        }
        prop_assert!(buf.len() <= MAX_INDEX_INTRADAY_POINTS);
        if let Some((lo, hi)) = buf.min_max() {
            prop_assert!(lo <= hi);
            for pt in buf.points() {
                prop_assert!(pt.price >= lo - 1e-9 && pt.price <= hi + 1e-9);
            }
        }
    }

    #[test]
    fn weighted_treemap_tiles_cover_bounds_and_enforce_min_weight_floor(
        count in 1usize..32usize,
        w in 200.0_f32..1200.0_f32,
        h in 160.0_f32..800.0_f32,
    ) {
        let cat = prepare_catalog(make_catalog(count)).expect("catalog");
        let sel = make_selection_from_catalog(&make_catalog(count), count);
        let mut cfg = MarketIndicesConfig::default();
        cfg.set_selection(sel);
        let now_ms = default_now_ms();
        let mut engine = MarketIndicesEngine::new();
        engine.sync_universe(&cfg, Some(&cat), Some(256), None, now_ms, None, None);
        if count >= 2 {
            let flat = MarketIndexQuote {
                last_price: 4_000.0,
                open_price: 4_000.0,
                high_price: 4_000.0,
                low_price: 4_000.0,
                prev_close_price: 4_000.0,
                change_pct: 0.0,
                is_trading: true,
                timestamp: now_ms,
            };
            let mover = MarketIndexQuote {
                last_price: 4_480.0,
                open_price: 4_000.0,
                high_price: 4_480.0,
                low_price: 4_000.0,
                prev_close_price: 4_000.0,
                change_pct: 12.0,
                is_trading: true,
                timestamp: now_ms,
            };
            engine.ingest_quotes(
                &[
                    (engine.topic(UniverseId(0)).clone(), flat),
                    (engine.topic(UniverseId(1)).clone(), mover),
                ],
                None,
                now_ms,
            );
        }
        let ids: Vec<UniverseId> = (0..count).map(|i| UniverseId(i as u16)).collect();
        let mut scratch = SceneScratch::new();
        let bounds = LogicalRect::new(px(0.0), px(0.0), px(w), px(h));
        compute_heatmap_layout_into(&engine, &ids, bounds, true, &mut scratch);
        prop_assert_eq!(scratch.heatmap_tiles.len(), count);
        let mut sum_area = 0.0_f32;
        for tile in &scratch.heatmap_tiles {
            prop_assert!(tile.rect.size.width.0 > 0.0);
            prop_assert!(tile.rect.size.height.0 > 0.0);
            prop_assert!(tile.rect.origin.x.0 >= bounds.origin.x.0 - 0.1);
            prop_assert!(tile.rect.origin.y.0 >= bounds.origin.y.0 - 0.1);
            prop_assert!(
                tile.rect.origin.x.0 + tile.rect.size.width.0 <= bounds.size.width.0 + 0.5
            );
            prop_assert!(
                tile.rect.origin.y.0 + tile.rect.size.height.0 <= bounds.size.height.0 + 0.5
            );
            sum_area += tile.rect.size.width.0 * tile.rect.size.height.0;
        }
        let expected_area = w * h;
        prop_assert!(sum_area <= expected_area + 1.0 && sum_area >= expected_area * 0.70);
        if count >= 2 {
            let t0 = scratch
                .heatmap_tiles
                .iter()
                .find(|t| t.id == UniverseId(0))
                .expect("tile 0")
                .rect;
            let t1 = scratch
                .heatmap_tiles
                .iter()
                .find(|t| t.id == UniverseId(1))
                .expect("tile 1")
                .rect;
            let a0 = (t0.size.width.0 * t0.size.height.0) as f64;
            let a1 = (t1.size.width.0 * t1.size.height.0) as f64;
            prop_assert!(a0 > 0.0 && a1 > 0.0);
            prop_assert!(a0 / a1 >= TREEMAP_MIN_WEIGHT * 0.50);
        }
    }
}

#[test]
fn session_state_gracefully_falls_back_when_calendar_is_none() {
    let now_ms = UnixMillis::new(1_735_689_600_000).expect("ts");
    let open = resolve_session_state(None, Some("XNYS"), Some(true), now_ms);
    assert!(!open.has_calendar);
    assert!(open.is_open_like);
    assert!(open.seconds_until_next.is_none());

    let closed = resolve_session_state(None, Some("XNYS"), Some(false), now_ms);
    assert!(!closed.has_calendar);
    assert!(!closed.is_open_like);
}

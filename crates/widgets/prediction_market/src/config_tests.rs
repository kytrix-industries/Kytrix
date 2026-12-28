use market_model::{
    prediction::{PredictionEventRef, PredictionEventsSort, PredictionRange},
    venue::{POLYMARKET_PREDICT, VenueId, VenueMask, VenueRoute},
};
use smol_str::SmolStr;
use widget::persistence::{VersionedWidgetConfig, WidgetConfig, WidgetConfigSchemaVersion};

use crate::config::{
    BOOK_GROUPING_MULTIPLIERS, BookMode, ChartMode, ChartScale, CurveStyle,
    DEFAULT_SUBPANEL_SPLIT_RATIO, DEFAULT_WHALE_THRESHOLD_USD, DetailTab, MAX_PINNED_MARKETS,
    MAX_SUBPANEL_SPLIT_RATIO, MIN_SUBPANEL_SPLIT_RATIO, NarrowTab, OddsUnit, OutcomeSortField,
    PinToggleResult, PredictionMarketTabConfig, PrimarySubpanelTab, ScannerFilterConfig,
    SubPanelDock, WidgetMode, prediction_venues_mask,
};

#[test]
fn config_v1_roundtrips_via_versioned_widget_config() {
    assert_eq!(
        PredictionMarketTabConfig::SCHEMA_VERSION,
        WidgetConfigSchemaVersion::V1
    );
    let mut cfg = PredictionMarketTabConfig {
        mode: WidgetMode::Monitor,
        event: Some(PredictionEventRef {
            route: VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT),
            event_id: SmolStr::new_static("ev-2026"),
        }),
        range: PredictionRange::Week1,
        chart_scale: ChartScale::Logit,
        odds_unit: OddsUnit::American,
        curve_style: CurveStyle::Step,
        chart_mode: ChartMode::Distribution,
        show_candles: true,
        show_volume: false,
        show_area: false,
        show_midline_50: false,
        show_bid_ask_guides: true,
        show_future_dimming: true,
        vig_normalized: true,
        ruler_active: true,
        subpanel_open: false,
        subpanel_dock: SubPanelDock::Bottom,
        primary_tab: PrimarySubpanelTab::Rules,
        detail_tab: DetailTab::Trades,
        split_ratio: 0.72,
        book_mode: BookMode::BidsOnly,
        book_grouping_mult: 10,
        trade_min_notional: 500.0,
        whale_threshold: 25_000.0,
        whale_sound_enabled: true,
        outcomes_sort: OutcomeSortField::ImpliedApy,
        outcomes_sort_asc: true,
        active_group: Some(SmolStr::new_static("macro")),
        detail_market_id: Some(SmolStr::new_static("m-1")),
        detail_leg_id: Some(SmolStr::new_static("yes")),
        detail_dismissed_by_user: true,
        pinned_market_ids: vec![SmolStr::new_static("m-1"), SmolStr::new_static("m-2")],
        ai_translate_enabled: true,
        scanner: ScannerFilterConfig {
            venue_filter: Some(VenueId::Kalshi),
            venue_mask_bits: VenueMask::single(VenueId::Kalshi).bits(),
            category: Some(SmolStr::new_static("economics")),
            search: SmolStr::new_static("fed"),
            sort: PredictionEventsSort::ImpliedApy,
            ai_translate_enabled: true,
        },
    };
    cfg = cfg.sanitized();
    assert!(!cfg.detail_dismissed_by_user);

    let encoded = VersionedWidgetConfig::encode(&cfg).expect("encode");
    let decoded: PredictionMarketTabConfig = encoded.decode().expect("decode");
    assert_eq!(decoded, cfg);

    let dismissed_cfg = PredictionMarketTabConfig {
        detail_market_id: None,
        detail_leg_id: None,
        detail_dismissed_by_user: true,
        ..PredictionMarketTabConfig::default()
    }
    .sanitized();
    assert!(dismissed_cfg.detail_dismissed_by_user);
    let enc_d = VersionedWidgetConfig::encode(&dismissed_cfg).expect("encode dismissed");
    let dec_d: PredictionMarketTabConfig = enc_d.decode().expect("decode dismissed");
    assert_eq!(dec_d, dismissed_cfg);
    assert!(dec_d.detail_dismissed_by_user);

    assert_eq!(
        NarrowTab::from_primary(PrimarySubpanelTab::Outcomes),
        NarrowTab::Outcomes
    );
    assert_eq!(
        NarrowTab::from_primary(PrimarySubpanelTab::Rules),
        NarrowTab::Rules
    );
    assert_eq!(NarrowTab::Trend.to_primary(), None);
    assert_eq!(NarrowTab::from_index(1), NarrowTab::Outcomes);
    assert_eq!(NarrowTab::from_index(2), NarrowTab::Rules);
    assert_eq!(PrimarySubpanelTab::from_index(1), PrimarySubpanelTab::Rules);
    assert_eq!(DetailTab::from_index(1), DetailTab::Book);
    assert_eq!(DetailTab::from_index(2), DetailTab::Depth);
    assert_eq!(DetailTab::from_index(3), DetailTab::Trades);
}

#[test]
fn config_sanitization_enforces_bounds_grouping_and_pin_cap() {
    let raw = PredictionMarketTabConfig {
        split_ratio: f32::NAN,
        book_grouping_mult: 7,
        trade_min_notional: -50.0,
        whale_threshold: -1.0,
        detail_market_id: Some(SmolStr::new_static("   ")),
        detail_leg_id: Some(SmolStr::new_static("yes")),
        detail_dismissed_by_user: true,
        pinned_market_ids: vec![
            SmolStr::new_static("m1"),
            SmolStr::new_static("m1"),
            SmolStr::new_static(""),
            SmolStr::new_static("m2"),
            SmolStr::new_static("m3"),
            SmolStr::new_static("m4"),
            SmolStr::new_static("m5"),
            SmolStr::new_static("m6"),
            SmolStr::new_static("m7"),
        ],
        scanner: ScannerFilterConfig {
            venue_filter: Some(VenueId::Binance),
            venue_mask_bits: 0,
            category: Some(SmolStr::new_static("   ")),
            ..ScannerFilterConfig::default()
        },
        ..PredictionMarketTabConfig::default()
    };

    let clean = raw.sanitized();
    assert_eq!(clean.split_ratio, DEFAULT_SUBPANEL_SPLIT_RATIO);
    assert_eq!(clean.book_grouping_mult, 5);
    assert_eq!(clean.trade_min_notional, 0.0);
    assert_eq!(clean.whale_threshold, DEFAULT_WHALE_THRESHOLD_USD);
    assert_eq!(clean.detail_market_id, None);
    assert_eq!(clean.detail_leg_id, None);
    assert!(clean.detail_dismissed_by_user);
    assert_eq!(clean.pinned_market_ids.len(), MAX_PINNED_MARKETS);
    assert_eq!(clean.pinned_market_ids[0], "m1");
    assert_eq!(clean.pinned_market_ids[5], "m6");
    assert_eq!(clean.scanner.venue_filter, None);
    assert_eq!(clean.scanner.category, None);
    assert_eq!(
        clean.scanner.effective_venue_mask(),
        prediction_venues_mask()
    );

    assert_eq!(
        PredictionMarketTabConfig::clamp_split_ratio(0.05),
        MIN_SUBPANEL_SPLIT_RATIO
    );
    assert_eq!(
        PredictionMarketTabConfig::clamp_split_ratio(0.99),
        MAX_SUBPANEL_SPLIT_RATIO
    );
    for &m in &BOOK_GROUPING_MULTIPLIERS {
        assert_eq!(PredictionMarketTabConfig::normalize_grouping_mult(m), m);
    }
}

#[test]
fn pin_toggle_and_collapsed_stream_keep_alive_work() {
    let mut cfg = PredictionMarketTabConfig::default();
    for i in 0..MAX_PINNED_MARKETS {
        assert_eq!(
            cfg.toggle_pin_market(SmolStr::new(format!("m-{i}"))),
            PinToggleResult::Pinned
        );
    }
    assert_eq!(
        cfg.toggle_pin_market(SmolStr::new_static("m-overflow")),
        PinToggleResult::CapReached
    );
    assert_eq!(
        cfg.toggle_pin_market(SmolStr::new_static("m-2")),
        PinToggleResult::Unpinned
    );
    assert_eq!(
        cfg.toggle_pin_market(SmolStr::new_static("m-overflow")),
        PinToggleResult::Pinned
    );

    cfg.subpanel_open = true;
    cfg.primary_tab = PrimarySubpanelTab::Outcomes;
    cfg.detail_market_id = None;
    cfg.detail_tab = DetailTab::Book;
    cfg.show_bid_ask_guides = false;
    cfg.whale_sound_enabled = false;
    assert!(!cfg.is_book_stream_active());
    assert!(!cfg.is_trades_stream_active());

    cfg.detail_market_id = Some(SmolStr::new_static("m-0"));
    assert!(cfg.is_book_stream_active());
    assert!(!cfg.is_trades_stream_active());

    cfg.detail_tab = DetailTab::Depth;
    assert!(cfg.is_book_stream_active());
    assert!(!cfg.is_trades_stream_active());

    cfg.detail_tab = DetailTab::Trades;
    assert!(!cfg.is_book_stream_active());
    assert!(cfg.is_trades_stream_active());

    cfg.detail_tab = DetailTab::YesNoChart;
    assert!(!cfg.is_book_stream_active());
    assert!(!cfg.is_trades_stream_active());

    cfg.detail_tab = DetailTab::Book;
    cfg.primary_tab = PrimarySubpanelTab::Rules;
    assert!(!cfg.is_book_stream_active());
    assert!(!cfg.is_trades_stream_active());

    cfg.subpanel_open = false;
    cfg.primary_tab = PrimarySubpanelTab::Outcomes;
    assert!(!cfg.is_book_stream_active());
    assert!(!cfg.is_trades_stream_active());

    cfg.show_bid_ask_guides = true;
    cfg.whale_sound_enabled = true;
    assert!(cfg.is_book_stream_active());
    assert!(cfg.is_trades_stream_active());
}

#[test]
fn detail_dock_pref_and_splitter_extents_are_not_persisted() {
    let cfg = PredictionMarketTabConfig::default().sanitized();
    let encoded = VersionedWidgetConfig::encode(&cfg).expect("encode");
    let json = serde_json::to_string(&encoded).expect("serialize");
    assert!(!json.contains("detail_dock_pref"));
    assert!(!json.contains("detail_inline_prefs"));
    assert!(!json.contains("detail_right_width_px"));
    assert!(!json.contains("detail_bottom_height_px"));
    assert!(!json.contains("right_width_px"));
    assert!(!json.contains("bottom_height_px"));
}

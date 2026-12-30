use smol_str::SmolStr;
use widget::persistence::{VersionedWidgetConfig, WidgetConfig, WidgetConfigSchemaVersion};

use crate::{
    config::{
        ActivitySubTab, AlertConfig, AnalyticsRange, AnalyticsScopeMode, AnalyticsSeriesMode,
        DomainTab, DustFilter, HYPERLIQUID_WALLET_SCHEMA_VERSION, HistoryWindow,
        HyperliquidWalletConfig, MAX_ALERT_NOTIONAL_USD, MAX_LIQ_DISTANCE_THRESHOLD_PCT,
        MIN_ALERT_NOTIONAL_USD, MIN_LIQ_DISTANCE_THRESHOLD_PCT, OrdersSubTab, OverviewViewMode,
        PositionsSubTab, SortDirection, SortSpec, TableKind,
    },
    model::MasterSortColumn,
};

#[test]
fn schema_v4_roundtrip_and_rejects_v1_v2_v3() {
    assert_eq!(
        HyperliquidWalletConfig::SCHEMA_VERSION,
        HYPERLIQUID_WALLET_SCHEMA_VERSION
    );
    assert_eq!(HYPERLIQUID_WALLET_SCHEMA_VERSION.get(), 4);
    assert_eq!(DomainTab::ALL.len(), 4);
    assert_eq!(DomainTab::default(), DomainTab::Positions);

    let mut cfg = HyperliquidWalletConfig::default();
    assert!(!cfg.alerts.enabled);
    assert_eq!(cfg.overview_view_mode, OverviewViewMode::Table);
    assert_eq!(cfg.master_sort_column, None);
    assert_eq!(cfg.dust_filter, DustFilter::Usd1);

    cfg.overview_view_mode = OverviewViewMode::Cards;
    cfg.master_sort_column = Some(MasterSortColumn::Equity);
    cfg.master_sort_dir = SortDirection::Asc;
    cfg.master_tag_filter = Some(SmolStr::new("whale"));
    cfg.bundles_collapsed = true;
    cfg.positions_subtab = PositionsSubTab::BorrowLend;
    cfg.orders_subtab = OrdersSubTab::Twap;
    cfg.activity_subtab = ActivitySubTab::Fills;
    cfg.analytics_range = AnalyticsRange::AllTime;
    cfg.analytics_series = AnalyticsSeriesMode::CumulativePnl;
    cfg.analytics_scope = AnalyticsScopeMode::PerpOnly;
    cfg.analytics_show_drawdown = true;
    cfg.history_window = HistoryWindow::D90;
    cfg.dust_filter = DustFilter::Usd100;

    let raw_json = serde_json::to_string(&cfg).expect("serialize");
    assert!(!raw_json.contains("privacy"));
    assert!(!raw_json.contains("sidebar_collapsed"));
    assert!(!raw_json.contains("merge_sub_accounts"));
    assert!(!raw_json.contains("explorer"));
    assert!(!raw_json.contains("hypurrscan"));

    let encoded = VersionedWidgetConfig::encode(&cfg).expect("encode");
    assert_eq!(encoded.schema_version, WidgetConfigSchemaVersion::new(4));
    let decoded = encoded
        .decode::<HyperliquidWalletConfig>()
        .expect("decode v4");
    assert_eq!(decoded, cfg);

    for old_ver in [1u16, 2, 3] {
        let old = VersionedWidgetConfig {
            schema_version: WidgetConfigSchemaVersion::new(old_ver),
            payload: encoded.payload.clone(),
        };
        assert!(old.decode::<HyperliquidWalletConfig>().is_none());
    }
}

#[test]
fn sanitize_clamps_alerts_and_sort_columns_and_live_feed_sort_is_noop() {
    let mut cfg = HyperliquidWalletConfig {
        master_tag_filter: Some(SmolStr::new("   ")),
        alerts: AlertConfig {
            liq_distance_threshold_pct: 0,
            min_notional_usd: 1,
            ..AlertConfig::default()
        },
        ..HyperliquidWalletConfig::default()
    };
    cfg.sort_prefs.perps = Some(SortSpec {
        column: 99,
        direction: SortDirection::Asc,
    });
    cfg.sort_prefs.spot = Some(SortSpec {
        column: 2,
        direction: SortDirection::Desc,
    });
    cfg.sanitize();
    assert!(cfg.master_tag_filter.is_none());
    assert_eq!(
        cfg.alerts.liq_distance_threshold_pct,
        MIN_LIQ_DISTANCE_THRESHOLD_PCT
    );
    assert_eq!(cfg.alerts.min_notional_usd, MIN_ALERT_NOTIONAL_USD);
    assert!(cfg.sort_prefs.perps.is_none());
    assert_eq!(cfg.sort_prefs.spot.unwrap().column, 2);

    cfg.alerts.liq_distance_threshold_pct = 250;
    cfg.alerts.min_notional_usd = u64::MAX;
    cfg.sanitize();
    assert_eq!(
        cfg.alerts.liq_distance_threshold_pct,
        MAX_LIQ_DISTANCE_THRESHOLD_PCT
    );
    assert_eq!(cfg.alerts.min_notional_usd, MAX_ALERT_NOTIONAL_USD);

    assert!(cfg.sort_prefs.get(TableKind::LiveFeed).is_none());
    cfg.sort_prefs.set(
        TableKind::LiveFeed,
        Some(SortSpec {
            column: 3,
            direction: SortDirection::Asc,
        }),
    );
    assert!(cfg.sort_prefs.get(TableKind::LiveFeed).is_none());
    assert_eq!(
        cfg.sort_prefs.toggle_column(TableKind::LiveFeed, 3),
        SortSpec {
            column: 0,
            direction: SortDirection::Desc,
        }
    );
}

#[test]
fn history_window_master_sort_cycle_and_table_sort_toggle_invariants() {
    assert!(HistoryWindow::D90.covers(HistoryWindow::D30));
    assert!(HistoryWindow::D90.covers(HistoryWindow::D7));
    assert!(HistoryWindow::D90.covers(HistoryWindow::H24));
    assert!(!HistoryWindow::D7.covers(HistoryWindow::D30));

    let mut cfg = HyperliquidWalletConfig::default();
    cfg.cycle_master_sort(MasterSortColumn::Equity);
    assert_eq!(cfg.master_sort_column, Some(MasterSortColumn::Equity));
    assert_eq!(cfg.master_sort_dir, SortDirection::Desc);
    cfg.cycle_master_sort(MasterSortColumn::Equity);
    assert_eq!(cfg.master_sort_column, Some(MasterSortColumn::Equity));
    assert_eq!(cfg.master_sort_dir, SortDirection::Asc);
    cfg.cycle_master_sort(MasterSortColumn::Equity);
    assert_eq!(cfg.master_sort_column, None);

    let s1 = cfg.sort_prefs.toggle_column(TableKind::Perps, 1);
    assert_eq!(s1.direction, SortDirection::Desc);
    let s2 = cfg.sort_prefs.toggle_column(TableKind::Perps, 1);
    assert_eq!(s2.direction, SortDirection::Asc);
    let s3 = cfg.sort_prefs.toggle_column(TableKind::Perps, 3);
    assert_eq!(s3.column, 3);
    assert_eq!(s3.direction, SortDirection::Desc);
}

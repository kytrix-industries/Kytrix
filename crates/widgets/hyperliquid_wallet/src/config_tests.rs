use data_core::address::EvmAddress;
use smol_str::SmolStr;
use widget::persistence::{VersionedWidgetConfig, WidgetConfig, WidgetConfigSchemaVersion};

use crate::{
    address_book::{AddressBookDocument, BundleId, WalletBundle, WalletEntry, WalletStreamMode},
    config::{
        ActiveScope, ActivitySubTab, AlertConfig, AnalyticsRange, AnalyticsScopeMode,
        AnalyticsSeriesMode, DomainTab, DustFilter, HYPERLIQUID_WALLET_SCHEMA_VERSION,
        HistoryWindow, HyperliquidWalletConfig, MAX_ALERT_NOTIONAL_USD,
        MAX_LIQ_DISTANCE_THRESHOLD_PCT, MIN_ALERT_NOTIONAL_USD, MIN_LIQ_DISTANCE_THRESHOLD_PCT,
        OrdersSubTab, OverviewViewMode, PositionsSubTab, SortDirection, SortSpec, TableKind,
    },
};

fn sample_addr(n: u8) -> EvmAddress {
    let mut b = [0u8; 20];
    b[19] = n;
    EvmAddress::from_bytes(b)
}

#[test]
fn schema_v3_roundtrip_and_rejects_v1_v2() {
    assert_eq!(
        HyperliquidWalletConfig::SCHEMA_VERSION,
        HYPERLIQUID_WALLET_SCHEMA_VERSION
    );
    assert_eq!(HYPERLIQUID_WALLET_SCHEMA_VERSION.get(), 3);

    let mut cfg = HyperliquidWalletConfig::default();
    assert!(!cfg.alerts.enabled);
    assert_eq!(cfg.scope, ActiveScope::AllWallets);
    assert_eq!(cfg.active_tab, DomainTab::Overview);
    assert_eq!(cfg.overview_view_mode, OverviewViewMode::Table);
    assert_eq!(cfg.dust_filter, DustFilter::Usd1);

    cfg.scope = ActiveScope::Wallet {
        address: sample_addr(5),
        sub_account: Some(sample_addr(6)),
        merge_sub_accounts: true,
    };
    cfg.active_tab = DomainTab::Analytics;
    cfg.overview_view_mode = OverviewViewMode::Cards;
    cfg.positions_subtab = PositionsSubTab::BorrowLend;
    cfg.orders_subtab = OrdersSubTab::Twap;
    cfg.activity_subtab = ActivitySubTab::Fills;
    cfg.analytics_range = AnalyticsRange::AllTime;
    cfg.analytics_series = AnalyticsSeriesMode::CumulativePnl;
    cfg.analytics_scope = AnalyticsScopeMode::PerpOnly;
    cfg.analytics_show_drawdown = true;
    cfg.history_window = HistoryWindow::D90;
    cfg.privacy_mode = true;
    cfg.dust_filter = DustFilter::Usd100;

    let raw_json = serde_json::to_string(&cfg).expect("serialize");
    assert!(!raw_json.contains("explorer"));
    assert!(!raw_json.contains("hypurrscan"));

    let encoded = VersionedWidgetConfig::encode(&cfg).expect("encode");
    assert_eq!(encoded.schema_version, WidgetConfigSchemaVersion::new(3));
    let decoded = encoded
        .decode::<HyperliquidWalletConfig>()
        .expect("decode v3");
    assert_eq!(decoded, cfg);

    let v2 = VersionedWidgetConfig {
        schema_version: WidgetConfigSchemaVersion::new(2),
        payload: encoded.payload.clone(),
    };
    assert!(v2.decode::<HyperliquidWalletConfig>().is_none());

    let v1 = VersionedWidgetConfig {
        schema_version: WidgetConfigSchemaVersion::V1,
        payload: encoded.payload,
    };
    assert!(v1.decode::<HyperliquidWalletConfig>().is_none());
}

#[test]
fn sanitize_clamps_alerts_and_sort_columns() {
    let mut cfg = HyperliquidWalletConfig {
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
}

#[test]
fn reconcile_scope_resets_deleted_wallet_or_bundle() {
    let bid = BundleId::new_static("b1");
    let book = AddressBookDocument {
        schema_version: 1,
        wallets: vec![WalletEntry {
            address: sample_addr(1),
            alias: SmolStr::new("W1"),
            note: SmolStr::default(),
            tags: Vec::new(),
            color_slot: 0,
            pinned: false,
            stream_mode: WalletStreamMode::RealtimeWs,
            alerts_enabled: true,
            created_at_ms: 0,
        }],
        bundles: vec![WalletBundle {
            id: bid.clone(),
            name: SmolStr::new("B1"),
            color_slot: 0,
            pinned: false,
            members: vec![sample_addr(1)],
            include_sub_accounts: false,
        }],
    };

    let mut cfg = HyperliquidWalletConfig {
        scope: ActiveScope::Bundle { bundle_id: bid },
        ..HyperliquidWalletConfig::default()
    };
    assert!(!cfg.reconcile_scope(&book));

    cfg.scope = ActiveScope::Bundle {
        bundle_id: BundleId::new_static("deleted"),
    };
    assert!(cfg.reconcile_scope(&book));
    assert_eq!(cfg.scope, ActiveScope::AllWallets);

    cfg.scope = ActiveScope::Wallet {
        address: sample_addr(9),
        sub_account: None,
        merge_sub_accounts: false,
    };
    assert!(cfg.reconcile_scope(&book));
    assert_eq!(cfg.scope, ActiveScope::AllWallets);
}

#[test]
fn history_window_and_sort_toggle_invariants() {
    assert!(HistoryWindow::D90.covers(HistoryWindow::D30));
    assert!(HistoryWindow::D90.covers(HistoryWindow::D7));
    assert!(HistoryWindow::D90.covers(HistoryWindow::H24));
    assert!(!HistoryWindow::D7.covers(HistoryWindow::D30));

    let mut cfg = HyperliquidWalletConfig::default();
    let s1 = cfg.sort_prefs.toggle_column(TableKind::Overview, 1);
    assert_eq!(s1.direction, SortDirection::Desc);
    let s2 = cfg.sort_prefs.toggle_column(TableKind::Overview, 1);
    assert_eq!(s2.direction, SortDirection::Asc);
    let s3 = cfg.sort_prefs.toggle_column(TableKind::Overview, 3);
    assert_eq!(s3.column, 3);
    assert_eq!(s3.direction, SortDirection::Desc);
}

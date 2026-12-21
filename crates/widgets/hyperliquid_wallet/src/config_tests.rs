use data_core::address::EvmAddress;
use market_model::hyperliquid::HyperliquidPortfolioPeriod;
use proptest::prelude::*;
use smol_str::SmolStr;
use widget::persistence::{
    VersionedWidgetConfig, WidgetConfig, WidgetConfigSchemaVersion, decode_or_default,
};

use super::config::{
    AddressValidationError, DEFAULT_MIN_NOTIONAL_USD, ExplorerProvider, HistoryWindow,
    HyperliquidWalletConfig, MAX_ALIAS_LEN, MAX_NOTE_LEN, MAX_TAGS_PER_WALLET,
    MAX_WALLET_ADDRESSES, OverviewChartMode, PortfolioRange, PortfolioScope, SortDirection,
    TimelineMetric, TimelineWindow, WALLET_COLOR_COUNT, WalletEntry, WalletSortKey,
    clamp_color_index, normalize_wallet_address, parse_tags_csv,
};

fn addr_from_byte(b: u8) -> EvmAddress {
    EvmAddress::from_bytes([b; 20])
}

#[test]
fn config_schema_is_v2_and_defaults_are_safe() {
    assert_eq!(
        HyperliquidWalletConfig::SCHEMA_VERSION,
        WidgetConfigSchemaVersion::new(2)
    );
    let cfg = HyperliquidWalletConfig::default();
    assert!(cfg.wallets.is_empty());
    assert_eq!(cfg.overview_chart_mode, OverviewChartMode::EquityCurve);
    assert_eq!(cfg.portfolio_range, PortfolioRange::Week);
    assert_eq!(cfg.portfolio_scope, PortfolioScope::Total);
    assert_eq!(cfg.wallet_sort_key, WalletSortKey::Manual);
    assert_eq!(cfg.wallet_sort_dir, SortDirection::Desc);
    assert_eq!(cfg.history_window, HistoryWindow::D30);
    assert_eq!(cfg.timeline_window, TimelineWindow::H24);
    assert_eq!(cfg.timeline_metric, TimelineMetric::Notional);
    assert_eq!(cfg.explorer, ExplorerProvider::Hyperliquid);
    assert!(!cfg.privacy_mode);
    assert!(!cfg.hide_spot_dust);
    assert!(!cfg.alerts.enabled);
    assert_eq!(cfg.alerts.min_notional_usd, DEFAULT_MIN_NOTIONAL_USD);
    assert!(cfg.alerts.large_fill);
    assert!(cfg.alerts.position_flip);
    assert!(cfg.alerts.liquidation);
    assert!(cfg.alerts.large_transfer);
}

#[test]
fn legacy_v1_config_safely_decodes_to_v2_default() {
    let encoded = serde_json::json!({
        "schema_version": 1,
        "payload": r#"{"addresses":["0x1111111111111111111111111111111111111111"]}"#
    });
    let versioned: VersionedWidgetConfig = serde_json::from_value(encoded).expect("versioned");
    assert!(versioned.decode::<HyperliquidWalletConfig>().is_none());
    let decoded = decode_or_default::<HyperliquidWalletConfig>(Some(versioned));
    assert_eq!(decoded, HyperliquidWalletConfig::default());
}

#[test]
fn validates_case_insensitive_dedup_and_10_wallet_cap() {
    let mut cfg = HyperliquidWalletConfig::default();
    assert_eq!(
        cfg.validate_add_address("   "),
        Err(AddressValidationError::Empty)
    );
    assert_eq!(
        cfg.validate_add_address("0x1234"),
        Err(AddressValidationError::Invalid)
    );

    let upper = "0xAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
    let parsed = cfg.validate_add_address(upper).expect("valid upper");
    cfg.wallets.push(WalletEntry::new(parsed));

    let lower = "0xaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    assert_eq!(
        cfg.validate_add_address(lower),
        Err(AddressValidationError::Duplicate)
    );

    for i in 1..MAX_WALLET_ADDRESSES {
        cfg.wallets.push(WalletEntry::new(addr_from_byte(i as u8)));
    }
    assert_eq!(
        cfg.validate_add_address("0xffffffffffffffffffffffffffffffffffffffff"),
        Err(AddressValidationError::LimitReached)
    );
}

#[test]
fn sanitizes_color_index_alias_note_tags_and_duplicates() {
    let a1 = addr_from_byte(1);
    let mut e1 = WalletEntry {
        address: a1,
        alias: SmolStr::new("  ".to_owned() + &"x".repeat(40)),
        note: SmolStr::new("n".repeat(160)),
        tags: (0..12)
            .map(|i| SmolStr::new(format!("Tag{}", i % 9)))
            .collect(),
        color_index: 250,
        alerts_enabled: false,
    };
    let mut e2 = WalletEntry::new(a1);
    e2.color_index = 9;

    let mut cfg = HyperliquidWalletConfig {
        wallets: vec![e1.clone(), e2],
        ..Default::default()
    };
    assert!(cfg.sanitize());
    assert_eq!(cfg.wallets.len(), 1);
    let w = &cfg.wallets[0];
    assert_eq!(w.alias.chars().count(), MAX_ALIAS_LEN);
    assert_eq!(w.note.chars().count(), MAX_NOTE_LEN);
    assert!(w.tags.len() <= MAX_TAGS_PER_WALLET);
    assert_eq!(w.color_index, WALLET_COLOR_COUNT - 1);
    assert!(e1.sanitize());
    assert_eq!(clamp_color_index(8), 8);
    assert_eq!(clamp_color_index(9), 8);

    let parsed_tags = parse_tags_csv(" whale, Fund , WHALE,  , alpha ");
    assert_eq!(
        parsed_tags,
        vec![
            SmolStr::new("whale"),
            SmolStr::new("Fund"),
            SmolStr::new("alpha")
        ]
    );
}

#[test]
fn portfolio_range_maps_to_expected_hyperliquid_periods() {
    assert_eq!(
        PortfolioRange::Day.to_hl_period(PortfolioScope::Total),
        HyperliquidPortfolioPeriod::Day
    );
    assert_eq!(
        PortfolioRange::Week.to_hl_period(PortfolioScope::Perp),
        HyperliquidPortfolioPeriod::PerpWeek
    );
    assert_eq!(
        PortfolioRange::All.to_hl_period(PortfolioScope::Perp),
        HyperliquidPortfolioPeriod::PerpAllTime
    );
}

#[test]
fn deserialize_clamps_more_than_10_wallets_and_dedups_case_insensitively() {
    let mut list = Vec::new();
    list.push(serde_json::json!({
        "address": "0xAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
        "color_index": 99
    }));
    list.push(serde_json::json!({
        "address": "0xaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        "color_index": 2
    }));
    for i in 1u8..=12 {
        list.push(serde_json::json!({
            "address": addr_from_byte(i).to_hex(),
            "color_index": i
        }));
    }
    let json = serde_json::json!({ "wallets": list });
    let cfg: HyperliquidWalletConfig = serde_json::from_value(json).expect("deser");
    assert_eq!(cfg.wallets.len(), MAX_WALLET_ADDRESSES);
    assert!(
        cfg.wallets
            .iter()
            .all(|w| w.color_index < WALLET_COLOR_COUNT)
    );
}

proptest! {
    #[test]
    fn prop_v2_config_json_roundtrip_preserves_invariants(
        bytes_list in prop::collection::vec(prop::array::uniform20(any::<u8>()), 0..14),
        color_indices in prop::collection::vec(any::<u8>(), 0..14),
        privacy_mode in any::<bool>(),
        hide_spot_dust in any::<bool>(),
        alerts_enabled in any::<bool>(),
        min_notional in 0u64..10_000_000u64,
    ) {
        let wallets: Vec<WalletEntry> = bytes_list
            .into_iter()
            .enumerate()
            .map(|(i, b)| {
                let mut e = WalletEntry::new(EvmAddress::from_bytes(b));
                e.color_index = color_indices.get(i).copied().unwrap_or(0);
                e.alias = SmolStr::new(format!("W{i}"));
                e.tags = vec![SmolStr::new("whale"), SmolStr::new("WHALE")];
                e
            })
            .collect();

        let mut cfg = HyperliquidWalletConfig {
            wallets,
            privacy_mode,
            hide_spot_dust,
            ..Default::default()
        };
        cfg.alerts.enabled = alerts_enabled;
        cfg.alerts.min_notional_usd = min_notional;
        let _ = cfg.sanitize();

        let json = serde_json::to_string(&cfg).expect("serialize");
        let decoded: HyperliquidWalletConfig = serde_json::from_str(&json).expect("deserialize");
        prop_assert_eq!(&cfg, &decoded);
        prop_assert!(decoded.wallets.len() <= MAX_WALLET_ADDRESSES);
        for w in &decoded.wallets {
            prop_assert!(w.color_index < WALLET_COLOR_COUNT);
            prop_assert!(w.tags.len() <= MAX_TAGS_PER_WALLET);
        }
    }

    #[test]
    fn prop_normalize_wallet_address_case_insensitive(
        bytes in prop::array::uniform20(any::<u8>()),
        uppercase in any::<bool>(),
        padded in any::<bool>(),
    ) {
        let hex = EvmAddress::from_bytes(bytes).to_hex();
        let body = if uppercase {
            hex.as_str().to_ascii_uppercase()
        } else {
            hex.as_str().to_owned()
        };
        let input = if padded { format!("  {body}  ") } else { body };
        let parsed = normalize_wallet_address(&input).expect("valid hex");
        prop_assert_eq!(parsed, EvmAddress::from_bytes(bytes));
    }
}

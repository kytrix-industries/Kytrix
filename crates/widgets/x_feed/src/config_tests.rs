use market_model::venue::{BINANCE_SPOT, HYPERLIQUID_CORE_SPOT, OKX_SPOT, VenueId};
use smol_str::SmolStr;
use ui::kit::icon::IconName;
use widget::persistence::{VersionedWidgetConfig, WidgetConfig, WidgetConfigSchemaVersion};

use crate::config::{
    AssetClassPreference, CryptoSpotVenue, XFeedConfig, XFeedFilterConfig, XFeedMarketConfig,
    normalize_crypto_spot_priority, normalize_keyword, normalize_keywords,
};

#[test]
fn config_schema_v3_round_trips_and_rejects_v2() {
    assert_eq!(
        XFeedConfig::SCHEMA_VERSION,
        WidgetConfigSchemaVersion::new(3)
    );
    let mut cfg = XFeedConfig {
        auto_translate: true,
        ..XFeedConfig::default()
    };
    cfg.market.us_equities_enabled = false;
    cfg.market.asset_class_preference = AssetClassPreference::EquitiesFirst;
    cfg.market
        .move_crypto_venue_up(CryptoSpotVenue::Hyperliquid);
    cfg.filter.add_highlight_keyword("  ETF  Inflow ");
    cfg.filter.add_mute_keyword("Airdrop");
    cfg.toggle_priority_user(42);
    cfg.toggle_muted_user(99);

    let encoded = VersionedWidgetConfig::encode(&cfg).expect("encode");
    assert_eq!(encoded.schema_version, WidgetConfigSchemaVersion::new(3));
    let decoded: XFeedConfig = encoded.decode().expect("decode");
    assert_eq!(decoded, cfg);

    let legacy_v2 = VersionedWidgetConfig {
        schema_version: WidgetConfigSchemaVersion::new(2),
        payload: encoded.payload,
    };
    assert!(legacy_v2.decode::<XFeedConfig>().is_none());
}

#[test]
fn crypto_spot_priority_normalizes_dedups_and_reorders() {
    assert_eq!(
        normalize_crypto_spot_priority(&[
            CryptoSpotVenue::Okx,
            CryptoSpotVenue::Okx,
            CryptoSpotVenue::Okx,
        ]),
        [
            CryptoSpotVenue::Okx,
            CryptoSpotVenue::Binance,
            CryptoSpotVenue::Hyperliquid,
        ]
    );

    let mut market = XFeedMarketConfig::default();
    assert!(!market.move_crypto_venue_up(CryptoSpotVenue::Binance));
    assert!(!market.move_crypto_venue_down(CryptoSpotVenue::Hyperliquid));

    assert!(market.move_crypto_venue_up(CryptoSpotVenue::Hyperliquid));
    assert_eq!(
        market.crypto_spot_priority,
        [
            CryptoSpotVenue::Binance,
            CryptoSpotVenue::Hyperliquid,
            CryptoSpotVenue::Okx,
        ]
    );
    assert!(market.move_crypto_venue_down(CryptoSpotVenue::Binance));
    assert_eq!(
        market.crypto_spot_priority,
        [
            CryptoSpotVenue::Hyperliquid,
            CryptoSpotVenue::Binance,
            CryptoSpotVenue::Okx,
        ]
    );
    assert_eq!(market.rank_of(CryptoSpotVenue::Hyperliquid), 0);
    assert_eq!(market.rank_of(CryptoSpotVenue::Binance), 1);
    assert_eq!(market.rank_of(CryptoSpotVenue::Okx), 2);

    assert_eq!(CryptoSpotVenue::Binance.venue_id(), VenueId::Binance);
    assert_eq!(CryptoSpotVenue::Okx.spot_scope(), OKX_SPOT);
    assert_eq!(CryptoSpotVenue::Binance.spot_scope(), BINANCE_SPOT);
    assert_eq!(
        CryptoSpotVenue::Hyperliquid.spot_scope(),
        HYPERLIQUID_CORE_SPOT
    );
    assert_eq!(
        CryptoSpotVenue::Hyperliquid.brand_icon(),
        IconName::BrandHyperliquid
    );
    assert_eq!(CryptoSpotVenue::from_venue_id(VenueId::Longbridge), None);
}

#[test]
fn keyword_and_user_preference_helpers_normalize_cleanly() {
    assert_eq!(
        normalize_keyword("  Federal   Reserve "),
        Some(SmolStr::new_static("federal reserve"))
    );
    assert_eq!(normalize_keyword("   "), None);

    let mut list = vec![
        SmolStr::new_static("  BTC "),
        SmolStr::new_static("btc"),
        SmolStr::new_static("   "),
        SmolStr::new_static("ETH"),
    ];
    normalize_keywords(&mut list);
    assert_eq!(
        list,
        vec![SmolStr::new_static("btc"), SmolStr::new_static("eth")]
    );

    let mut filter = XFeedFilterConfig::default();
    assert!(filter.is_default_filters());
    assert_eq!(filter.active_filter_count(), 0);
    assert!(filter.add_highlight_keyword("FOMC"));
    assert!(!filter.add_highlight_keyword("fomc"));
    assert!(filter.add_mute_keyword("spam"));
    filter.media_only = true;
    filter.show_reposts = false;
    assert_eq!(filter.active_filter_count(), 3);
    assert!(filter.remove_highlight_keyword("fomc"));
    assert!(filter.remove_mute_keyword("spam"));
    filter.reset_filters();
    assert!(filter.is_default_filters());

    let mut cfg = XFeedConfig::default();
    assert!(cfg.toggle_priority_user(7));
    assert!(cfg.is_priority_user(7));
    assert!(!cfg.toggle_priority_user(7));
    assert!(!cfg.is_priority_user(7));
    assert!(cfg.toggle_muted_user(8));
    assert!(cfg.is_muted_user(8));
    cfg.remove_user_prefs(8);
    assert!(!cfg.is_muted_user(8));
}

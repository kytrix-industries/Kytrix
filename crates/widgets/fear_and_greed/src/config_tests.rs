use i18n::{locale::Locale, translate::Translate};
use market_model::{
    instrument::ListingKey,
    venue::{BINANCE_SPOT, VenueId, VenueRoute},
};
use ui::reactive::ReactiveRuntime;
use widget::{persistence::WidgetConfig, services::LanguageState};

use crate::config::*;

fn test_lang() -> (ReactiveRuntime, LanguageState) {
    let mut rt = ReactiveRuntime::new();
    let lang = LanguageState::new(
        &mut rt,
        Translate::new(i18n_locales::catalog::embedded(), Locale::En),
    );
    (rt, lang)
}

#[test]
fn sentiment_market_helpers_and_thresholds_match_spec() {
    assert_eq!(
        SentimentMarket::ALL,
        [SentimentMarket::Crypto, SentimentMarket::UsStocks]
    );
    assert_eq!(SentimentMarket::Crypto.index(), 0);
    assert_eq!(SentimentMarket::UsStocks.index(), 1);
    assert_eq!(
        SentimentMarket::from_index(0),
        Some(SentimentMarket::Crypto)
    );
    assert_eq!(
        SentimentMarket::from_index(1),
        Some(SentimentMarket::UsStocks)
    );
    assert_eq!(SentimentMarket::from_index(2), None);
    assert_eq!(SentimentMarket::Crypto.id(), "crypto");
    assert_eq!(SentimentMarket::UsStocks.id(), "us_stocks");
    assert_eq!(SentimentMarket::Crypto.thresholds(), [20, 40, 60, 80]);
    assert_eq!(SentimentMarket::UsStocks.thresholds(), [25, 45, 56, 76]);
    assert_eq!(SentimentMarket::Crypto.other(), SentimentMarket::UsStocks);
    assert_eq!(SentimentMarket::UsStocks.other(), SentimentMarket::Crypto);

    let (_rt, lang) = test_lang();
    assert!(!SentimentMarket::Crypto.localized_label(&lang).is_empty());
    assert!(!SentimentMarket::UsStocks.localized_label(&lang).is_empty());
}

#[test]
fn us_stocks_view_and_range_preset_helpers() {
    assert_eq!(
        UsStocksViewMode::ALL,
        [UsStocksViewMode::Overview, UsStocksViewMode::Factors]
    );
    assert_eq!(UsStocksViewMode::Overview.index(), 0);
    assert_eq!(UsStocksViewMode::Factors.index(), 1);
    assert_eq!(
        UsStocksViewMode::from_index(0),
        Some(UsStocksViewMode::Overview)
    );
    assert_eq!(
        UsStocksViewMode::from_index(1),
        Some(UsStocksViewMode::Factors)
    );
    assert_eq!(UsStocksViewMode::from_index(2), None);
    assert_eq!(UsStocksViewMode::Overview.id(), "overview");
    assert_eq!(UsStocksViewMode::Factors.id(), "factors");

    assert_eq!(SentimentRangePreset::Y1.days(), Some(365));
    assert_eq!(SentimentRangePreset::D30.days(), Some(30));
    assert_eq!(SentimentRangePreset::D90.days(), Some(90));
    assert_eq!(SentimentRangePreset::All.days(), None);
    assert_eq!(
        SentimentRangePreset::D30.next_wider(),
        Some(SentimentRangePreset::D90)
    );
    assert_eq!(
        SentimentRangePreset::D90.next_wider(),
        Some(SentimentRangePreset::Y1)
    );
    assert_eq!(
        SentimentRangePreset::Y1.next_wider(),
        Some(SentimentRangePreset::All)
    );
    assert_eq!(SentimentRangePreset::All.next_wider(), None);
    assert_eq!(SentimentRangePreset::D30.short_label(), "30D");
    assert_eq!(SentimentRangePreset::D90.short_label(), "90D");
    assert_eq!(SentimentRangePreset::Y1.short_label(), "1Y");
    assert_eq!(SentimentRangePreset::All.short_label(), "ALL");

    let (_rt, lang) = test_lang();
    for v in UsStocksViewMode::ALL {
        assert!(!v.localized_label(&lang).is_empty());
    }
    for r in SentimentRangePreset::ALL {
        assert_eq!(SentimentRangePreset::from_index(r.index()), Some(r));
        assert!(!r.id().is_empty());
        assert!(!r.localized_label(&lang).is_empty());
    }
    assert_eq!(SentimentRangePreset::from_index(99), None);
}

#[test]
fn config_defaults_schema_v2_and_overlay_symbol_roundtrip() {
    assert_eq!(FearAndGreedConfig::SCHEMA_VERSION.get(), 2);

    let mut cfg = FearAndGreedConfig::default();
    assert_eq!(cfg.active_market, SentimentMarket::Crypto);
    assert_eq!(cfg.us_view, UsStocksViewMode::Overview);
    assert_eq!(cfg.range_preset, SentimentRangePreset::Y1);
    assert!(cfg.show_zone_bands);
    assert!(!cfg.show_ma7);
    assert!(cfg.show_ma30);
    assert!(!cfg.show_cross_market);
    assert!(!cfg.show_price_overlay);
    assert!(!cfg.price_log_scale);
    assert!(!cfg.is_factors_view());

    cfg.us_view = UsStocksViewMode::Factors;
    assert!(!cfg.is_factors_view());
    cfg.active_market = SentimentMarket::UsStocks;
    assert!(cfg.is_factors_view());

    let btc = ListingKey::new(
        VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT),
        "BTCUSDT",
    );
    assert!(cfg.set_overlay_symbol(SentimentMarket::Crypto, Some(btc.clone())));
    assert!(!cfg.set_overlay_symbol(SentimentMarket::Crypto, Some(btc.clone())));
    assert_eq!(cfg.overlay_symbol(SentimentMarket::Crypto), Some(&btc));
    assert_eq!(cfg.overlay_symbol(SentimentMarket::UsStocks), None);

    let json = serde_json::to_string(&cfg).expect("serialize");
    let roundtrip: FearAndGreedConfig = serde_json::from_str(&json).expect("deserialize");
    assert_eq!(roundtrip, cfg);

    let empty_deser: FearAndGreedConfig = serde_json::from_str("{}").expect("defaults");
    assert_eq!(empty_deser, FearAndGreedConfig::default());
}

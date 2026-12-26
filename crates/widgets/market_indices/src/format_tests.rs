use i18n::{locale::Locale, translate::Translate};
use i18n_locales::catalog::embedded;
use kytrix_model::{
    calendar::{DayOverrideKind, MarketSessionKind},
    domains::MarketIndexAssetClass,
};
use time::UtcOffset;
use ui::reactive::ReactiveRuntime;
use widget::services::LanguageState;

use crate::format::{
    format_asset_class, format_change_pct, format_compare_value, format_countdown_duration,
    format_countdown_localized, format_override_kind, format_price, format_price_raw,
    format_quote_summary, format_range_pos, format_session_state, format_signed_change,
};

#[test]
fn price_and_change_formatting_handles_bonds_and_non_finite() {
    assert_eq!(
        format_price(5432.1, 2, MarketIndexAssetClass::EquityIndex),
        "5,432.10"
    );
    assert_eq!(
        format_price(4.25, 3, MarketIndexAssetClass::BondYield),
        "4.250%"
    );
    assert_eq!(format_price_raw(f64::NAN, 2), "--");
    assert_eq!(
        format_price(f64::INFINITY, 2, MarketIndexAssetClass::Forex),
        "--"
    );

    assert_eq!(
        format_signed_change(12.345, 2, MarketIndexAssetClass::EquityIndex),
        "+12.35"
    );
    assert_eq!(
        format_signed_change(-0.042, 3, MarketIndexAssetClass::BondYield),
        "-4.2 bps"
    );
    assert_eq!(
        format_signed_change(0.0, 2, MarketIndexAssetClass::EquityIndex),
        "0.00"
    );
    assert_eq!(
        format_signed_change(f64::NAN, 2, MarketIndexAssetClass::EquityIndex),
        "--"
    );
    assert_eq!(format_change_pct(1.234), "+1.23%");
    assert_eq!(format_change_pct(-0.5), "-0.50%");
    assert_eq!(format_change_pct(0.001), "0.00%");
    assert_eq!(format_change_pct(f64::NAN), "--");
    assert_eq!(
        format_compare_value(4.5, MarketIndexAssetClass::BondYield),
        "+4.5 bps"
    );
    assert_eq!(
        format_compare_value(-1.25, MarketIndexAssetClass::EquityIndex),
        "-1.25%"
    );
    assert_eq!(format_range_pos(Some(0.753)), "75%");
    assert_eq!(format_range_pos(Some(f64::NAN)), "--");
    assert_eq!(format_range_pos(None), "--");
}

#[test]
fn countdown_and_localized_labels_resolve() {
    assert_eq!(format_countdown_duration(9), "9s");
    assert_eq!(format_countdown_duration(125), "2m 05s");
    assert_eq!(format_countdown_duration(3_665), "1h 01m 05s");
    assert_eq!(format_countdown_duration(90_000), "1d 1h");

    let mut rt = ReactiveRuntime::new();
    let tr = Translate::new(embedded(), Locale::En);
    let lang = LanguageState::new(&mut rt, tr);
    let cd = format_countdown_localized(&lang, MarketSessionKind::Open, 45);
    assert_eq!(cd, "Opens in 45s");
    assert_eq!(
        format_session_state(&lang, MarketSessionKind::Lunch),
        "Lunch"
    );
    assert_eq!(
        format_override_kind(&lang, DayOverrideKind::EarlyClose),
        "Early Close"
    );
    assert_eq!(
        format_asset_class(&lang, MarketIndexAssetClass::BondYield),
        "Bond Yield"
    );

    let summary = format_quote_summary(
        "S&P 500",
        "SPX",
        Some(5500.25),
        Some(25.25),
        Some(0.46),
        2,
        MarketIndexAssetClass::EquityIndex,
        Some(1_704_067_205_000),
        UtcOffset::UTC,
    );
    assert_eq!(
        summary,
        "S&P 500 (SPX): 5,500.25 | +25.25 (+0.46%) @ 00:00:05"
    );
}

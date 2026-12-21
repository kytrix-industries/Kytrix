use data_core::time::UnixMillis;
use i18n::{locale::Locale, translate::Translate};
use kytrix_model::domains::MarketIndexAssetClass;
use time::UtcOffset;

use crate::{
    format::{
        format_amplitude, format_clipboard_summary, format_clock_hhmmss, format_countdown_hms,
        format_open_gap, format_percent, format_price, format_range_position, format_signed_change,
        normalized_move,
    },
    model::{MarketIndexQuote, ResolvedSessionState},
};

fn ts(ms: i64) -> UnixMillis {
    UnixMillis::new(ms).expect("ts")
}

#[test]
fn formatting_covers_equity_fx_and_bond_yield_bps() {
    let eq_q = MarketIndexQuote {
        last_price: 5234.567,
        open_price: 5210.0,
        high_price: 5250.0,
        low_price: 5200.0,
        prev_close_price: 5200.0,
        change_pct: 0.66,
        is_trading: true,
        timestamp: ts(1_700_000_000_000),
    };
    assert_eq!(
        format_price(eq_q.last_price, MarketIndexAssetClass::EquityIndex, 2),
        "5234.57"
    );
    assert_eq!(
        format_signed_change(eq_q, MarketIndexAssetClass::EquityIndex, 2),
        "+34.57"
    );
    assert_eq!(format_percent(eq_q.change_percent()), "+0.66%");
    assert_eq!(format_range_position(eq_q), "69%");

    let fx_q = MarketIndexQuote {
        last_price: 1.08456,
        open_price: 1.0800,
        high_price: 1.0900,
        low_price: 1.0780,
        prev_close_price: 1.0800,
        change_pct: 0.42,
        is_trading: true,
        timestamp: ts(1_700_000_000_000),
    };
    assert_eq!(
        format_price(fx_q.last_price, MarketIndexAssetClass::Forex, 4),
        "1.0846"
    );

    let yield_q = MarketIndexQuote {
        last_price: 4.285,
        open_price: 4.250,
        high_price: 4.300,
        low_price: 4.240,
        prev_close_price: 4.243,
        change_pct: 0.99,
        is_trading: true,
        timestamp: ts(1_700_000_000_000),
    };
    assert_eq!(
        format_price(yield_q.last_price, MarketIndexAssetClass::BondYield, 3),
        "4.285%"
    );
    assert_eq!(
        format_signed_change(yield_q, MarketIndexAssetClass::BondYield, 3),
        "+4.2 bps"
    );
    assert_eq!(
        format_amplitude(yield_q, MarketIndexAssetClass::BondYield),
        "6.0 bps"
    );
    assert_eq!(
        format_open_gap(yield_q, MarketIndexAssetClass::BondYield, 3),
        "+0.7 bps"
    );
}

#[test]
fn normalized_move_and_time_formatters_behave_as_specified() {
    let q_fx = MarketIndexQuote {
        last_price: 1.0908,
        open_price: 1.08,
        high_price: 1.0908,
        low_price: 1.08,
        prev_close_price: 1.08,
        change_pct: 1.0,
        is_trading: true,
        timestamp: ts(1_700_000_000_000),
    };
    assert!((normalized_move(q_fx, MarketIndexAssetClass::Forex) - 1.0).abs() < 1e-9);
    assert!((normalized_move(q_fx, MarketIndexAssetClass::Volatility) - 0.1).abs() < 1e-9);

    let q_bond = MarketIndexQuote {
        last_price: 4.15,
        open_price: 4.00,
        high_price: 4.15,
        low_price: 4.00,
        prev_close_price: 4.00,
        change_pct: 3.75,
        is_trading: true,
        timestamp: ts(1_700_000_000_000),
    };
    assert!((normalized_move(q_bond, MarketIndexAssetClass::BondYield) - 1.0).abs() < 1e-9);

    assert_eq!(format_countdown_hms(3_661), "01:01:01");
    assert_eq!(
        format_clock_hhmmss(ts(1_700_000_000_000), UtcOffset::UTC),
        "22:13:20"
    );

    let tr = Translate::new(i18n_locales::catalog::embedded(), Locale::En);
    let summary = format_clipboard_summary(
        "US 10Y",
        "US10Y",
        MarketIndexAssetClass::BondYield,
        3,
        Some("USD"),
        Some(q_bond),
        &ResolvedSessionState::from_quote_only(true),
        UtcOffset::UTC,
        &tr,
    );
    assert!(summary.contains("4.150%"));
    assert!(summary.contains("+15.0 bps"));
    assert!(summary.contains("USD"));
}

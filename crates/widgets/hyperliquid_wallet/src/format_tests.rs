use data_core::{
    address::{EvmAddress, EvmTxHash},
    decimal::Decimal,
    time::UnixMillis,
};
use i18n::{locale::Locale, translate::Translate};
use time::UtcOffset;

use crate::format::{
    DASH_PLACEHOLDER, explorer_address_url, explorer_tx_url, format_compact_usd,
    format_cross_day_timestamp, format_leverage, format_lock_remaining, format_pct,
    format_price_with_tick, format_profit_factor, format_qty_with_step, format_relative_age,
    format_short_address, format_signed_compact_usd, format_signed_pct, format_signed_usd,
    format_usd,
};

#[test]
fn price_tick_and_qty_step_preserve_sub_dollar_precision() {
    assert_eq!(
        format_price_with_tick(0.00001234, None).as_str(),
        "0.00001234"
    );
    assert_eq!(
        format_price_with_tick(0.00456, Some(Decimal::new(1, 2))).as_str(),
        "0.00456"
    );
    assert_eq!(
        format_price_with_tick(95_123.5, Some(Decimal::new(1, 1))).as_str(),
        "95123.5"
    );
    assert_eq!(
        format_qty_with_step(0.00045, Some(Decimal::new(1, 2))).as_str(),
        "0.00045"
    );
    assert_eq!(
        format_qty_with_step(12.345, Some(Decimal::new(1, 3))).as_str(),
        "12.345"
    );
    assert_eq!(
        format_price_with_tick(f64::NAN, None).as_str(),
        DASH_PLACEHOLDER
    );
}

#[test]
fn usd_compact_pct_leverage_and_profit_factor_format_cleanly() {
    assert_eq!(format_usd(1_234_567.89).as_str(), "$1,234,567.89");
    assert_eq!(format_signed_usd(-12.5).as_str(), "-$12.50");
    assert_eq!(format_compact_usd(2_500_000.0).as_str(), "$2.50M");
    assert_eq!(format_signed_compact_usd(12_500.0).as_str(), "+$12.5K");
    assert_eq!(format_pct(12.345).as_str(), "12.35%");
    assert_eq!(format_signed_pct(8.1).as_str(), "+8.10%");
    assert_eq!(format_leverage(3.0).as_str(), "3.00x");
    assert_eq!(format_profit_factor(Some(2.15), true).as_str(), "2.15");
    assert_eq!(format_profit_factor(None, true).as_str(), "∞");
    assert_eq!(format_profit_factor(None, false).as_str(), DASH_PLACEHOLDER);
}

#[test]
fn cross_day_timestamp_and_explorer_urls_and_relative_age() {
    let ts = UnixMillis::new(1_735_398_240_000).expect("valid ts");
    assert_eq!(
        format_cross_day_timestamp(ts, UtcOffset::UTC).as_str(),
        "12-28 15:04"
    );

    let mut addr_bytes = [0u8; 20];
    addr_bytes[0] = 0x12;
    addr_bytes[1] = 0x34;
    addr_bytes[18] = 0xab;
    addr_bytes[19] = 0xcd;
    let addr = EvmAddress::from_bytes(addr_bytes);
    assert_eq!(format_short_address(addr).as_str(), "0x1234…abcd");
    let addr_url = explorer_address_url(addr);
    assert_eq!(
        addr_url.as_str(),
        format!(
            "https://app.hyperliquid.xyz/explorer/address/{}",
            addr.to_hex()
        )
    );
    assert!(!addr_url.contains("hypurrscan"));
    let tx = EvmTxHash::from_bytes([0xaa; 32]);
    let tx_url = explorer_tx_url(tx);
    assert_eq!(
        tx_url.as_str(),
        format!("https://app.hyperliquid.xyz/explorer/tx/{}", tx.to_hex())
    );
    assert!(!tx_url.contains("hypurrscan"));

    let tr = Translate::new(i18n_locales::catalog::embedded(), Locale::En);
    assert_eq!(format_relative_age(10_000, 8_000, &tr).as_str(), "Just now");
    assert_eq!(format_relative_age(30_000, 0, &tr).as_str(), "30s ago");
    assert_eq!(format_lock_remaining(1_000, None, &tr).as_str(), "Unlocked");
    assert_eq!(
        format_lock_remaining(0, UnixMillis::new(90 * 60_000), &tr).as_str(),
        "1h 30m"
    );
}

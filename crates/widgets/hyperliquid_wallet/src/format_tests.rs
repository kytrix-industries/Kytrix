use data_core::{
    address::{EvmAddress, EvmTxHash},
    decimal::Decimal,
    time::UnixMillis,
};
use i18n::{locale::Locale, translate::Translate};
use proptest::prelude::*;
use time::UtcOffset;

use crate::{
    config::ExplorerProvider,
    format::{
        DASH_PLACEHOLDER, PRIVACY_MASK, PrivacyMask, explorer_address_url, explorer_tx_url,
        export_csv, format_compact_usd, format_cross_day_timestamp, format_leverage,
        format_lock_remaining, format_pct, format_price_with_tick, format_profit_factor,
        format_qty_with_step, format_relative_age, format_short_address, format_signed_pct,
        format_signed_usd, format_usd,
    },
};

fn parse_rfc4180(input: &str) -> Vec<Vec<String>> {
    let mut rows = Vec::new();
    let mut row = Vec::new();
    let mut field = String::new();
    let mut chars = input.chars().peekable();
    let mut in_quotes = false;
    let mut at_field_start = true;

    while let Some(ch) = chars.next() {
        if in_quotes {
            if ch == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    field.push('"');
                } else {
                    in_quotes = false;
                }
            } else {
                field.push(ch);
            }
        } else if ch == '"' && at_field_start {
            in_quotes = true;
            at_field_start = false;
        } else if ch == ',' {
            row.push(std::mem::take(&mut field));
            at_field_start = true;
        } else if ch == '\r' {
            if chars.peek() == Some(&'\n') {
                chars.next();
            }
            row.push(std::mem::take(&mut field));
            rows.push(std::mem::take(&mut row));
            at_field_start = true;
        } else if ch == '\n' {
            row.push(std::mem::take(&mut field));
            rows.push(std::mem::take(&mut row));
            at_field_start = true;
        } else {
            field.push(ch);
            at_field_start = false;
        }
    }
    if !field.is_empty() || !row.is_empty() {
        row.push(field);
        rows.push(row);
    }
    rows
}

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
fn privacy_mask_hides_usd_and_qty_but_preserves_percentages_and_ratios() {
    let masked = PrivacyMask::new(true);
    assert_eq!(masked.usd(123_456.78).as_str(), PRIVACY_MASK);
    assert_eq!(masked.signed_usd(-987.65).as_str(), PRIVACY_MASK);
    assert_eq!(masked.compact_usd(5_200_000.0).as_str(), PRIVACY_MASK);
    assert_eq!(masked.qty(42.5, None).as_str(), PRIVACY_MASK);

    assert_eq!(masked.pct(14.25).as_str(), "14.25%");
    assert_eq!(masked.signed_pct(-3.45).as_str(), "-3.45%");
    assert_eq!(masked.leverage(4.5).as_str(), "4.50x");
    assert_eq!(format_profit_factor(Some(2.15), true).as_str(), "2.15");
    assert_eq!(format_profit_factor(None, true).as_str(), "∞");
    assert_eq!(format_profit_factor(None, false).as_str(), DASH_PLACEHOLDER);

    assert_eq!(format_usd(1_234_567.89, false).as_str(), "$1,234,567.89");
    assert_eq!(format_signed_usd(-12.5, false).as_str(), "-$12.50");
    assert_eq!(format_compact_usd(2_500_000.0, false).as_str(), "$2.50M");
    assert_eq!(format_pct(12.345).as_str(), "12.35%");
    assert_eq!(format_signed_pct(8.1).as_str(), "+8.10%");
    assert_eq!(format_leverage(3.0).as_str(), "3.00x");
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
    assert!(
        explorer_address_url(ExplorerProvider::Hyperliquid, addr)
            .starts_with("https://app.hyperliquid.xyz/explorer/address/0x1234")
    );
    assert!(
        explorer_address_url(ExplorerProvider::HypurrScan, addr)
            .starts_with("https://hypurrscan.io/address/0x1234")
    );
    let tx = EvmTxHash::from_bytes([0xaa; 32]);
    assert!(
        explorer_tx_url(ExplorerProvider::Hyperliquid, tx)
            .starts_with("https://app.hyperliquid.xyz/explorer/tx/0xaaaa")
    );
    assert!(
        explorer_tx_url(ExplorerProvider::HypurrScan, tx)
            .starts_with("https://hypurrscan.io/tx/0xaaaa")
    );

    let tr = Translate::new(i18n_locales::catalog::embedded(), Locale::En);
    assert_eq!(format_relative_age(10_000, 8_000, &tr).as_str(), "Just now");
    assert_eq!(format_relative_age(30_000, 0, &tr).as_str(), "30s ago");
    assert_eq!(format_lock_remaining(1_000, None, &tr).as_str(), "Unlocked");
    assert_eq!(
        format_lock_remaining(0, UnixMillis::new(90 * 60_000), &tr).as_str(),
        "1h 30m"
    );
}

proptest! {
    #[test]
    fn csv_rfc4180_roundtrips_arbitrary_cells(
        rows in prop::collection::vec(
            prop::collection::vec("[a-zA-Z0-9 ,\"'\r\n$-]{0,24}", 3..=3),
            0..12
        )
    ) {
        let headers = ["Col A", "Col,B", "Col \"C\""];
        let csv = export_csv(&headers, &rows);
        let parsed = parse_rfc4180(&csv);
        prop_assert_eq!(parsed.len(), rows.len() + 1);
        prop_assert_eq!(
            parsed[0].as_slice(),
            &["Col A".to_owned(), "Col,B".to_owned(), "Col \"C\"".to_owned()]
        );
        for (i, expected) in rows.iter().enumerate() {
            prop_assert_eq!(&parsed[i + 1], expected);
        }
    }
}

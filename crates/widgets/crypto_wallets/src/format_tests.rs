use kytrix_model::domains::{WalletAssetKind, WalletChain, WalletTxKind};
use time::UtcOffset;

use crate::format::{
    asset_kind_label_key, chain_label_key, compute_implied_unit_price, format_amount_display,
    format_compact_usd, format_exact_usd, format_implied_unit_price, format_signed_compact_usd,
    format_time_full, format_time_hms, format_transfer_a11y, strip_paragraph_markup,
    tx_kind_label_key,
};

#[test]
fn formats_amounts_and_usd_values() {
    assert_eq!(format_amount_display("12.340000", 12.34).as_str(), "12.34");
    assert_eq!(
        format_amount_display("0.00012345", 0.00012345).as_str(),
        "0.000123"
    );
    assert_eq!(
        format_amount_display("2500000.0", 2_500_000.0).as_str(),
        "2.50M"
    );

    assert_eq!(format_compact_usd(f64::NAN).as_str(), "--");
    assert_eq!(format_compact_usd(-1.0).as_str(), "--");
    assert_eq!(format_compact_usd(0.42).as_str(), "$0.42");
    assert_eq!(format_compact_usd(420.0).as_str(), "$420");
    assert_eq!(format_compact_usd(12_340.0).as_str(), "$12.3K");
    assert_eq!(format_compact_usd(1_250_000.0).as_str(), "$1.25M");
    assert_eq!(format_compact_usd(2_500_000_000.0).as_str(), "$2.50B");

    assert_eq!(format_signed_compact_usd(12_340.0).as_str(), "+$12.3K");
    assert_eq!(format_signed_compact_usd(-12_340.0).as_str(), "-$12.3K");
    assert_eq!(format_signed_compact_usd(0.0).as_str(), "$0");

    assert_eq!(format_exact_usd(12345.67).as_str(), "$12,345.67");
    assert_eq!(format_exact_usd(f64::INFINITY).as_str(), "--");
}

#[test]
fn implied_unit_price_handles_valid_and_zero_inputs() {
    assert_eq!(compute_implied_unit_price(6_300.0, 42.0), Some(150.0));
    assert_eq!(compute_implied_unit_price(6_300.0, 0.0), None);
    assert_eq!(compute_implied_unit_price(f64::NAN, 10.0), None);

    assert_eq!(
        format_implied_unit_price(6_300.0, 42.0).as_deref(),
        Some("$150.0000")
    );
    assert_eq!(
        format_implied_unit_price(250_000.0, 100.0).as_deref(),
        Some("$2,500.00")
    );
    assert_eq!(
        format_implied_unit_price(0.5, 100.0).as_deref(),
        Some("$0.005000")
    );
}

#[test]
fn timestamps_and_labels_format_cleanly() {
    let zone = UtcOffset::UTC;
    assert_eq!(
        format_time_hms(1_700_000_000_000, zone).as_str(),
        "22:13:20"
    );
    assert_eq!(
        format_time_full(1_700_000_000_000, zone).as_str(),
        "2023-11-14 22:13:20"
    );
    assert_eq!(
        strip_paragraph_markup("<p align=\"center\">Hello</p>").as_str(),
        "Hello"
    );
    assert_eq!(
        asset_kind_label_key(WalletAssetKind::Erc20),
        "widget.crypto_wallets.asset_erc20"
    );
    assert_eq!(
        tx_kind_label_key(WalletTxKind::Swap),
        "widget.crypto_wallets.tx_swap"
    );
    assert_eq!(
        chain_label_key(WalletChain::Solana),
        "widget.crypto_wallets.chain_sol"
    );

    let tr = i18n::translate::Translate::new(
        i18n_locales::catalog::embedded(),
        i18n::locale::Locale::En,
    );
    let lang = widget::services::LanguageState::new(&mut ui::reactive::ReactiveRuntime::new(), tr);
    let a11y = format_transfer_a11y(&lang, "10.0", "ETH", "22:13:20");
    assert!(a11y.contains("10.0 ETH"));
}

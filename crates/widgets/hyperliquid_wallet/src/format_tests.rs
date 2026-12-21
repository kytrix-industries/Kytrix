use data_core::{address::EvmAddress, decimal::Decimal, time::UnixMillis};
use i18n::{locale::Locale, translate::Translate};
use i18n_locales::catalog::embedded;
use market_model::market::PositionSide;
use ui::{reactive::ReactiveRuntime, theme::Theme};
use widget::services::LanguageState;

use super::{
    config::ExplorerProvider,
    format::{
        DisplayPrecision, LiqRiskTier, PRIVACY_MASK, PrivacyMask, explorer_address_url,
        explorer_tx_url, format_compact_usd, format_liq_distance, format_relative_age,
        format_signed_compact_usd, format_truncated_address, format_vault_lockup, liq_distance_pct,
        liq_risk_color, liq_risk_tier,
    },
};

fn en_lang() -> LanguageState {
    let mut rt = ReactiveRuntime::new();
    LanguageState::new(&mut rt, Translate::new(embedded(), Locale::En))
}

#[test]
fn privacy_mask_masks_amounts_addresses_and_preserves_aliases() {
    let addr = EvmAddress::parse("0x1234567890abcdef1234567890abcdef12345678").expect("addr");
    assert_eq!(format_truncated_address(addr), "0x1234…5678");
    assert_eq!(PrivacyMask::mask_address(false, addr), "0x1234…5678");
    assert_eq!(PrivacyMask::mask_address(true, addr), PRIVACY_MASK);

    assert_eq!(PrivacyMask::wallet_label("Whale A", addr, true), "Whale A");
    assert_eq!(PrivacyMask::wallet_label("  ", addr, true), PRIVACY_MASK);
    assert_eq!(PrivacyMask::wallet_label("  ", addr, false), "0x1234…5678");

    assert_eq!(PrivacyMask::usd(Decimal::from(1234), true), PRIVACY_MASK);
    assert_eq!(PrivacyMask::usd(Decimal::from(1234), false), "$1,234.00");
    assert_eq!(
        PrivacyMask::signed_compact_usd(Decimal::from(-250_000), false),
        "-$250.00K"
    );
    assert_eq!(
        PrivacyMask::signed_compact_usd(Decimal::from(-250_000), true),
        PRIVACY_MASK
    );

    let precision = DisplayPrecision::money_only();
    assert_eq!(
        PrivacyMask::asset_quantity(&precision, "USDC", Decimal::from(500), true),
        PRIVACY_MASK
    );
    assert_eq!(
        PrivacyMask::asset_quantity(&precision, "USDC", Decimal::from(500), false),
        "500.00"
    );
}

#[test]
fn liq_distance_and_tiers_match_contract() {
    let theme = Theme::dark();
    let p = &theme.palette;

    let long_danger =
        liq_distance_pct(PositionSide::Long, Decimal::from(100), Decimal::from(97)).expect("dist");
    assert!((long_danger - 3.0).abs() < 1e-9);
    assert_eq!(liq_risk_tier(long_danger), LiqRiskTier::Danger);
    assert_eq!(liq_risk_color(LiqRiskTier::Danger, p), p.danger);

    let short_warn = liq_distance_pct(PositionSide::Short, Decimal::from(100), Decimal::from(110))
        .expect("dist");
    assert!((short_warn - 10.0).abs() < 1e-9);
    assert_eq!(liq_risk_tier(short_warn), LiqRiskTier::Warning);
    assert_eq!(liq_risk_color(LiqRiskTier::Warning, p), p.warning);

    let long_safe =
        liq_distance_pct(PositionSide::Long, Decimal::from(100), Decimal::from(70)).expect("dist");
    assert!((long_safe - 30.0).abs() < 1e-9);
    assert_eq!(liq_risk_tier(long_safe), LiqRiskTier::Safe);
    assert_eq!(liq_risk_color(LiqRiskTier::Safe, p), p.text_secondary);

    let breached =
        liq_distance_pct(PositionSide::Long, Decimal::from(90), Decimal::from(95)).expect("dist");
    assert_eq!(breached, 0.0);
    let (label, color) = format_liq_distance(Some(breached), p);
    assert_eq!(label, "0.00%");
    assert_eq!(color, p.danger);
}

#[test]
fn vault_lockup_explorer_urls_and_compact_formatting_work() {
    let lang = en_lang();
    let now = 1_750_000_000_000i64;

    assert_eq!(format_vault_lockup(None, now, &lang), "Unlocked");
    assert_eq!(
        format_vault_lockup(UnixMillis::new(now - 1_000), now, &lang),
        "Unlocked"
    );
    assert_eq!(
        format_vault_lockup(
            UnixMillis::new(now + 3 * 86_400_000 + 2 * 3_600_000),
            now,
            &lang
        ),
        "3d 2h"
    );
    assert_eq!(
        format_vault_lockup(
            UnixMillis::new(now + 5 * 3_600_000 + 15 * 60_000),
            now,
            &lang
        ),
        "5h 15m"
    );
    assert_eq!(
        format_vault_lockup(UnixMillis::new(now + 45_000), now, &lang),
        "1m"
    );

    let addr = EvmAddress::from_bytes([0xab; 20]);
    assert_eq!(
        explorer_address_url(ExplorerProvider::Hyperliquid, addr),
        "https://app.hyperliquid.xyz/explorer/address/0xabababababababababababababababababababab"
    );
    assert_eq!(
        explorer_address_url(ExplorerProvider::HypurrScan, addr),
        "https://hypurrscan.io/address/0xabababababababababababababababababababab"
    );
    assert_eq!(
        explorer_tx_url(ExplorerProvider::Hyperliquid, "0xdeadbeef"),
        "https://app.hyperliquid.xyz/explorer/tx/0xdeadbeef"
    );
    assert_eq!(
        explorer_tx_url(ExplorerProvider::HypurrScan, "0xdeadbeef"),
        "https://hypurrscan.io/tx/0xdeadbeef"
    );

    assert_eq!(format_compact_usd(1_500_000_000.0), "$1.50B");
    assert_eq!(format_compact_usd(-2_500_000.0), "-$2.50M");
    assert_eq!(format_signed_compact_usd(12_340.0), "+$12.34K");
    assert_eq!(format_relative_age(now - 30_000, now, &lang), "30s ago");
    assert_eq!(format_relative_age(now - 120_000, now, &lang), "2min ago");
}

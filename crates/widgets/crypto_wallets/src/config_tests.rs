use kytrix_model::domains::{WalletAssetKind, WalletTxKind};
use smol_str::SmolStr;
use widget::persistence::{VersionedWidgetConfig, WidgetConfig};

use crate::{
    address::WalletKey,
    config::{
        AssetKindMask, ChainFilter, CryptoWalletsConfig, DEFAULT_LARGE_USD, DEFAULT_MIN_AUDIO_USD,
        DEFAULT_MIN_TOAST_USD, DEFAULT_WHALE_USD, DirectionFilter, EthExplorer, MinUsdFilter,
        SolExplorer, SummaryWindow, TxKindMask, sanitize_alias,
    },
};

#[test]
fn defaults_match_spec() {
    let cfg = CryptoWalletsConfig::default();
    assert_eq!(CryptoWalletsConfig::SCHEMA_VERSION.get(), 1);
    assert_eq!(cfg.chain_filter, ChainFilter::All);
    assert_eq!(cfg.direction_filter, DirectionFilter::All);
    assert_eq!(cfg.summary_window, SummaryWindow::H1);
    assert_eq!(cfg.min_usd, MinUsdFilter::All);
    assert!(cfg.asset_kind_mask.is_all());
    assert!(cfg.tx_kind_mask.is_all());
    assert!(!cfg.hide_dust_spam);
    assert_eq!(cfg.eth_explorer, EthExplorer::Etherscan);
    assert_eq!(cfg.sol_explorer, SolExplorer::Solscan);
    assert_eq!(cfg.large_usd, DEFAULT_LARGE_USD);
    assert_eq!(cfg.whale_usd, DEFAULT_WHALE_USD);
    assert!(!cfg.sound_enabled);
    assert_eq!(cfg.min_audio_usd, DEFAULT_MIN_AUDIO_USD);
    assert!(!cfg.toast_enabled);
    assert_eq!(cfg.min_toast_usd, DEFAULT_MIN_TOAST_USD);
    assert!(cfg.aliases.is_empty());
    assert_eq!(cfg.active_filter_count(), 0);
}

#[test]
fn sanitize_repairs_invalid_bounds_and_aliases() {
    let eth = WalletKey::parse_auto("0x000000000000000000000000000000000000dead").unwrap();
    let sol = WalletKey::parse_auto("11111111111111111111111111111111").unwrap();
    let mut cfg = CryptoWalletsConfig {
        large_usd: f64::NAN,
        whale_usd: 1_000.0,
        min_audio_usd: -5.0,
        min_toast_usd: f64::INFINITY,
        asset_kind_mask: AssetKindMask(0),
        tx_kind_mask: TxKindMask(0b1000_0000),
        selected_wallets: vec![eth.clone(), eth.clone()],
        selected_token: Some(SmolStr::new_static("   ")),
        ..CryptoWalletsConfig::default()
    };
    cfg.aliases
        .insert(eth.clone(), SmolStr::new_static("  Treasury\n "));
    cfg.aliases.insert(sol, SmolStr::new_static("   "));

    cfg.sanitize();
    assert_eq!(cfg.large_usd, DEFAULT_LARGE_USD);
    assert_eq!(cfg.whale_usd, DEFAULT_LARGE_USD);
    assert_eq!(cfg.min_audio_usd, DEFAULT_MIN_AUDIO_USD);
    assert_eq!(cfg.min_toast_usd, DEFAULT_MIN_TOAST_USD);
    assert!(cfg.asset_kind_mask.is_all());
    assert!(cfg.tx_kind_mask.is_all());
    assert_eq!(cfg.selected_wallets.len(), 1);
    assert_eq!(cfg.selected_token, None);
    assert_eq!(cfg.aliases.len(), 1);
    assert_eq!(cfg.aliases.get(&eth).map(SmolStr::as_str), Some("Treasury"));
}

#[test]
fn versioned_config_round_trip_preserves_aliases_and_masks() {
    let eth = WalletKey::parse_auto("0x000000000000000000000000000000000000dead").unwrap();
    let mut cfg = CryptoWalletsConfig {
        chain_filter: ChainFilter::Ethereum,
        direction_filter: DirectionFilter::Incoming,
        summary_window: SummaryWindow::H24,
        min_usd: MinUsdFilter::U10K,
        asset_kind_mask: AssetKindMask(WalletAssetKind::Erc20.bit()),
        tx_kind_mask: TxKindMask(WalletTxKind::Swap.bit() | WalletTxKind::Transfer.bit()),
        selected_wallets: vec![eth.clone()],
        selected_token: Some(SmolStr::new_static("USDC")),
        hide_dust_spam: true,
        eth_explorer: EthExplorer::DeBank,
        sol_explorer: SolExplorer::Gmgn,
        large_usd: 75_000.0,
        whale_usd: 500_000.0,
        sound_enabled: true,
        min_audio_usd: 25_000.0,
        toast_enabled: true,
        min_toast_usd: 250_000.0,
        aliases: Default::default(),
    };
    cfg.aliases
        .insert(eth, SmolStr::new_static("Market Maker 1"));
    cfg.sanitize();
    assert_eq!(cfg.active_filter_count(), 6);

    let encoded = VersionedWidgetConfig::encode(&cfg).unwrap();
    let mut decoded: CryptoWalletsConfig = encoded.decode().unwrap();
    decoded.sanitize();
    assert_eq!(decoded, cfg);
    assert_eq!(sanitize_alias("  \x07Alpha  ").as_str(), "Alpha");
}

#[test]
fn min_usd_buckets_and_masks_behave_deterministically() {
    assert_eq!(MinUsdFilter::bucket_for_usd(f64::NAN), 0);
    assert_eq!(MinUsdFilter::bucket_for_usd(99.9), 0);
    assert_eq!(MinUsdFilter::bucket_for_usd(100.0), 1);
    assert_eq!(MinUsdFilter::bucket_for_usd(1_000.0), 2);
    assert_eq!(MinUsdFilter::bucket_for_usd(10_000.0), 3);
    assert_eq!(MinUsdFilter::bucket_for_usd(100_000.0), 4);
    assert_eq!(MinUsdFilter::bucket_for_usd(1_000_000.0), 5);
    assert_eq!(SummaryWindow::M15.duration_ms(), 900_000);
    assert_eq!(SummaryWindow::H24.duration_ms(), 86_400_000);
}

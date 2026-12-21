use std::collections::BTreeMap;

use data_core::time::UnixMillis;
use kytrix_model::domains::{
    WalletAssetKind, WalletChain, WalletSelection, WalletTransfer, WalletTxKind,
};
use smol_str::{SmolStr, format_smolstr};

use crate::{
    address::WalletKey,
    config::{
        AssetKindMask, ChainFilter, CryptoWalletsConfig, DirectionFilter, MinUsdFilter,
        SummaryWindow, TxKindMask,
    },
    engine::{
        MAX_TRANSFERS, StreamScrollState, TransferDirection, TransferMeta, TransferTier,
        WalletEngine,
    },
};

fn ts(ms: i64) -> UnixMillis {
    UnixMillis::new(ms).expect("ts")
}

fn make_transfer(
    chain: WalletChain,
    event_id: &str,
    from: Option<&str>,
    to: Option<&str>,
    amount: &str,
    symbol: &str,
    usd_value: Option<f64>,
    ts_ms: i64,
) -> WalletTransfer {
    WalletTransfer {
        chain,
        event_id: SmolStr::new(event_id),
        tx_hash: format_smolstr!("tx_{event_id}"),
        from_address: from.map(SmolStr::new),
        to_address: to.map(SmolStr::new),
        amount: SmolStr::new(amount),
        token_symbol: SmolStr::new(symbol),
        token_address: None,
        token_decimals: Some(6),
        asset_kind: match chain {
            WalletChain::Ethereum => WalletAssetKind::Erc20,
            WalletChain::Solana => WalletAssetKind::Spl,
        },
        tx_kind: WalletTxKind::Transfer,
        usd_value,
        timestamp_ms: ts(ts_ms),
    }
}

#[test]
fn transfer_meta_size_is_strictly_48_bytes() {
    assert_eq!(std::mem::size_of::<TransferMeta>(), 48);
}

#[test]
fn fifo_cap_and_cross_chain_dedup_work() {
    let mut engine = WalletEngine::new();
    let base_ts = 1_700_000_000_000_i64;
    for i in 0..=MAX_TRANSFERS {
        let out = engine.push_transfer(make_transfer(
            WalletChain::Ethereum,
            &format!("ev_{i}"),
            Some("0x1111111111111111111111111111111111111111"),
            Some("0x2222222222222222222222222222222222222222"),
            "10",
            "USDC",
            Some(10.0),
            base_ts + i as i64 * 10,
        ));
        assert!(out.inserted);
    }
    assert_eq!(engine.total_len(), MAX_TRANSFERS);

    let dup = engine.push_transfer(make_transfer(
        WalletChain::Ethereum,
        "ev_2000",
        Some("0x1111111111111111111111111111111111111111"),
        Some("0x2222222222222222222222222222222222222222"),
        "10",
        "USDC",
        Some(10.0),
        base_ts + 99_999,
    ));
    assert!(!dup.inserted);

    let cross_chain = engine.push_transfer(make_transfer(
        WalletChain::Solana,
        "ev_2000",
        Some("11111111111111111111111111111111"),
        Some("So11111111111111111111111111111111111111112"),
        "5",
        "SOL",
        Some(750.0),
        base_ts + 100_000,
    ));
    assert!(cross_chain.inserted);
    assert_eq!(engine.total_len(), MAX_TRANSFERS);
}

#[test]
fn incremental_window_summary_matches_clean_rebuild_and_evicts_tail() {
    let mut engine = WalletEngine::new();
    let watched_eth = "0x1111111111111111111111111111111111111111";
    let eth_sel = vec![WalletSelection {
        address: SmolStr::new_static(watched_eth),
        created_at_ms: ts(1_000),
    }];
    let cfg = CryptoWalletsConfig::default();
    engine.sync_monitored_and_config(&eth_sel, &[], &cfg, None, "", None);

    let t0 = 1_700_000_000_000_i64;
    for i in 0..20 {
        let (from, to) = if i % 2 == 0 {
            ("0x2222222222222222222222222222222222222222", watched_eth)
        } else {
            (watched_eth, "0x3333333333333333333333333333333333333333")
        };
        let usd = if i == 0 { 300_000.0 } else { 15_000.0 };
        engine.push_transfer(make_transfer(
            WalletChain::Ethereum,
            &format!("w_{i}"),
            Some(from),
            Some(to),
            "100",
            "USDC",
            Some(usd),
            t0 + i * 60_000,
        ));
    }

    let inc_15m = engine.window_summary(SummaryWindow::M15);
    let inc_1h = engine.window_summary(SummaryWindow::H1);
    engine.rebuild_projection();
    assert!((inc_15m.in_usd - engine.window_summary(SummaryWindow::M15).in_usd).abs() < 1e-6);
    assert!((inc_15m.out_usd - engine.window_summary(SummaryWindow::M15).out_usd).abs() < 1e-6);
    assert_eq!(
        inc_15m.tx_count,
        engine.window_summary(SummaryWindow::M15).tx_count
    );
    assert_eq!(
        inc_1h.whale_count,
        engine.window_summary(SummaryWindow::H1).whale_count
    );
    assert_eq!(inc_1h.whale_count, 1);

    let changed = engine.advance_clock(t0 + 19 * 60_000 + 3_600_000 + 1, SummaryWindow::H1);
    assert!(changed);
    assert_eq!(engine.window_summary(SummaryWindow::H1).tx_count, 0);
}

#[test]
fn filters_direction_chain_dust_masks_and_alias_search() {
    let mut engine = WalletEngine::new();
    let watched = "0x1111111111111111111111111111111111111111";
    let key = WalletKey::parse_auto(watched).unwrap();
    let mut aliases = BTreeMap::new();
    aliases.insert(key, SmolStr::new_static("VaultAlpha"));
    let eth_sel = vec![WalletSelection {
        address: SmolStr::new_static(watched),
        created_at_ms: ts(1_000),
    }];
    let mut cfg = CryptoWalletsConfig {
        aliases,
        ..CryptoWalletsConfig::default()
    };
    engine.sync_monitored_and_config(&eth_sel, &[], &cfg, None, "", None);

    engine.push_transfer(make_transfer(
        WalletChain::Ethereum,
        "in_big",
        Some("0x9999999999999999999999999999999999999999"),
        Some(watched),
        "500",
        "USDC",
        Some(50_000.0),
        1_700_000_000_000,
    ));
    engine.push_transfer(make_transfer(
        WalletChain::Ethereum,
        "dust_tx",
        Some(watched),
        Some("0x9999999999999999999999999999999999999999"),
        "0.01",
        "USDC",
        Some(0.01),
        1_700_000_001_000,
    ));
    engine.push_transfer(make_transfer(
        WalletChain::Solana,
        "sol_tx",
        Some("11111111111111111111111111111111"),
        Some("So11111111111111111111111111111111111111112"),
        "10",
        "SOL",
        Some(1_500.0),
        1_700_000_002_000,
    ));
    assert_eq!(engine.filtered_len(), 3);

    cfg.hide_dust_spam = true;
    engine.apply_filter(&cfg, None, "");
    assert_eq!(engine.filtered_len(), 2);

    cfg.chain_filter = ChainFilter::Ethereum;
    cfg.direction_filter = DirectionFilter::Incoming;
    cfg.min_usd = MinUsdFilter::U10K;
    cfg.asset_kind_mask = AssetKindMask(WalletAssetKind::Erc20.bit());
    cfg.tx_kind_mask = TxKindMask(WalletTxKind::Transfer.bit());
    engine.apply_filter(&cfg, None, "vaultalpha");
    assert_eq!(engine.filtered_len(), 1);
    let meta = engine.filtered_meta(0).unwrap();
    assert_eq!(meta.direction(), TransferDirection::Incoming);
    assert_eq!(meta.tier(), TransferTier::Large);
}

#[test]
fn scroll_state_follow_and_jump_behave_accurately() {
    let mut scroll = StreamScrollState::default();
    scroll.on_new_matched_at_top(3);
    assert_eq!(scroll.offset, 0);
    assert_eq!(scroll.missed_live_count, 0);

    scroll.set_offset(5, 100, 10);
    scroll.on_new_matched_at_top(4);
    assert_eq!(scroll.offset, 9);
    assert_eq!(scroll.missed_live_count, 4);

    scroll.jump_to_latest();
    assert_eq!(scroll.offset, 0);
    assert_eq!(scroll.missed_live_count, 0);
}

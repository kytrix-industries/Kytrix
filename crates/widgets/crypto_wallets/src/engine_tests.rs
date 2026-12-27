use std::collections::BTreeMap;

use data_core::{
    address::WalletAddress,
    decimal::{Decimal, parse_decimal},
    time::UnixMillis,
};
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

fn eth_addr(raw: &str) -> WalletAddress {
    WalletAddress::parse_evm_case_insensitive(raw).expect("eth addr")
}

fn sol_addr(raw: &str) -> WalletAddress {
    WalletAddress::parse_solana(raw).expect("sol addr")
}

fn chain_addr(chain: WalletChain, raw: &str) -> WalletAddress {
    match chain {
        WalletChain::Ethereum => eth_addr(raw),
        WalletChain::Solana => sol_addr(raw),
    }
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
        from_address: from.map(|a| chain_addr(chain, a)),
        to_address: to.map(|a| chain_addr(chain, a)),
        amount: parse_decimal(amount).expect("amount"),
        token_symbol: SmolStr::new(symbol),
        token_address: None,
        token_decimals: Some(6),
        asset_kind: match chain {
            WalletChain::Ethereum => WalletAssetKind::Erc20,
            WalletChain::Solana => WalletAssetKind::Spl,
        },
        tx_kind: WalletTxKind::Transfer,
        usd_value: usd_value.map(|v| Decimal::try_from(v).expect("usd")),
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
        address: eth_addr(watched_eth),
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
        address: eth_addr(watched),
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

#[test]
fn address_and_token_tables_stay_bounded_over_10k_unique_transfers_with_pinned_addresses() {
    let mut engine = WalletEngine::new();
    let watched = "0x1111111111111111111111111111111111111111";
    let aliased = "0x2222222222222222222222222222222222222222";
    let aliased_key = WalletKey::parse_auto(aliased).expect("aliased key");
    let mut aliases = BTreeMap::new();
    aliases.insert(aliased_key.clone(), SmolStr::new_static("TreasuryPinned"));
    let eth_sel = vec![WalletSelection {
        address: eth_addr(watched),
        created_at_ms: ts(1_000),
    }];
    let cfg = CryptoWalletsConfig {
        aliases,
        ..CryptoWalletsConfig::default()
    };
    engine.sync_monitored_and_config(&eth_sel, &[], &cfg, None, "", None);

    let total_pushed = 12_000_u64;
    let base_ts = 1_760_000_000_000_i64;
    for i in 0..total_pushed {
        let from = format!("0x{:040x}", 0x10_0000 + i * 2);
        let to = format!("0x{:040x}", 0x10_0001 + i * 2);
        let sym = format!("TOK{i:05}");
        let out = engine.push_transfer(make_transfer(
            WalletChain::Ethereum,
            &format!("uniq_{i}"),
            Some(&from),
            Some(&to),
            "42",
            &sym,
            Some(250.0),
            base_ts + (i as i64) * 10,
        ));
        assert!(out.inserted);
    }

    assert_eq!(engine.total_len(), MAX_TRANSFERS);
    assert!(
        engine.addresses().active_len() <= MAX_TRANSFERS * 2 + 2,
        "active addresses leaked: {}",
        engine.addresses().active_len()
    );
    assert!(
        engine.addresses().slot_len() <= MAX_TRANSFERS * 2 + 4,
        "address slab leaked: {}",
        engine.addresses().slot_len()
    );
    assert!(
        engine.tokens().active_len() <= MAX_TRANSFERS,
        "active tokens leaked: {}",
        engine.tokens().active_len()
    );
    assert!(
        engine.tokens().slot_len() <= MAX_TRANSFERS + 2,
        "token slab leaked: {}",
        engine.tokens().slot_len()
    );
    assert_eq!(engine.tokens().distinct_symbol_count(), MAX_TRANSFERS);

    let watched_key = WalletKey::parse_auto(watched).expect("watched key");
    let watched_id = engine
        .addresses()
        .lookup(&watched_key)
        .expect("monitored address stays pinned");
    assert!(engine.addresses().is_monitored(watched_id.0));
    let aliased_id = engine
        .addresses()
        .lookup(&aliased_key)
        .expect("aliased address stays pinned");
    assert_eq!(
        engine.addresses().display_name(aliased_id.0).as_str(),
        "TreasuryPinned"
    );

    let latest_sym = format!("TOK{:05}", total_pushed - 1);
    let evicted_sym = "TOK00000";
    let symbols = engine.tokens().distinct_symbols();
    assert_eq!(symbols.len(), MAX_TRANSFERS);
    assert!(symbols.binary_search(&SmolStr::new(&latest_sym)).is_ok());
    assert!(symbols.binary_search(&SmolStr::new(evicted_sym)).is_err());

    engine.apply_filter(&cfg, None, latest_sym.as_str());
    assert_eq!(engine.filtered_len(), 1);
    engine.apply_filter(&cfg, None, evicted_sym);
    assert_eq!(engine.filtered_len(), 0);

    let empty_cfg = CryptoWalletsConfig::default();
    engine.sync_monitored_and_config(&[], &[], &empty_cfg, None, "", None);
    assert!(engine.addresses().lookup(&watched_key).is_none());
    assert!(engine.addresses().lookup(&aliased_key).is_none());
    assert_eq!(engine.addresses().active_len(), MAX_TRANSFERS * 2);
}

#[test]
fn hydrate_transfers_matches_push_transfer_parity_and_truncates_to_cap() {
    let watched_eth = "0x1111111111111111111111111111111111111111";
    let eth_sel = vec![WalletSelection {
        address: eth_addr(watched_eth),
        created_at_ms: ts(1_000),
    }];
    let cfg = CryptoWalletsConfig::default();
    let base_ts = 1_760_000_000_000_i64;

    let mut raw = Vec::with_capacity(MAX_TRANSFERS + 25);
    for i in 0..(MAX_TRANSFERS + 20) {
        let scrambled = (i * 37) % (MAX_TRANSFERS + 20);
        raw.push(make_transfer(
            WalletChain::Ethereum,
            &format!("hyd_{scrambled}"),
            Some("0x2222222222222222222222222222222222222222"),
            Some(watched_eth),
            "50",
            "USDC",
            Some(100.0 + scrambled as f64),
            base_ts + scrambled as i64 * 1_000,
        ));
    }
    raw.push(raw[0].clone());

    let mut hydrated = WalletEngine::new();
    hydrated.sync_monitored_and_config(&eth_sel, &[], &cfg, None, "", None);
    hydrated.hydrate_transfers(raw.clone());

    let mut pushed = WalletEngine::new();
    pushed.sync_monitored_and_config(&eth_sel, &[], &cfg, None, "", None);
    for tx in raw {
        let _ = pushed.push_transfer(tx);
    }

    assert_eq!(hydrated.total_len(), MAX_TRANSFERS);
    assert_eq!(hydrated.filtered_len(), pushed.filtered_len());
    assert!((hydrated.scale_max_usd() - pushed.scale_max_usd()).abs() < 1e-6);
    for idx in 0..hydrated.filtered_len() {
        let a = hydrated.filtered_meta(idx).expect("hydrated meta");
        let b = pushed.filtered_meta(idx).expect("pushed meta");
        assert_eq!(a.timestamp_ms, b.timestamp_ms);
        assert_eq!(
            hydrated.payload(a).expect("a payload").event_id,
            pushed.payload(b).expect("b payload").event_id
        );
    }
    let h_sum = hydrated.window_summary(SummaryWindow::H1);
    let p_sum = pushed.window_summary(SummaryWindow::H1);
    assert_eq!(h_sum.tx_count, p_sum.tx_count);
    assert!((h_sum.in_usd - p_sum.in_usd).abs() < 1e-6);
}

#[test]
fn localized_out_of_order_push_avoids_projection_rebuild_and_tracks_scale_max() {
    let mut engine = WalletEngine::new();
    let watched_eth = "0x1111111111111111111111111111111111111111";
    let watched_sol = "So11111111111111111111111111111111111111112";
    let eth_sel = vec![WalletSelection {
        address: eth_addr(watched_eth),
        created_at_ms: ts(1_000),
    }];
    let sol_sel = vec![WalletSelection {
        address: sol_addr(watched_sol),
        created_at_ms: ts(1_000),
    }];
    let cfg = CryptoWalletsConfig::default();
    engine.sync_monitored_and_config(&eth_sel, &sol_sel, &cfg, None, "", None);
    let rebuilds_before = engine.projection_rebuild_count();

    let base_ts = 1_760_000_000_000_i64;
    for i in 0..MAX_TRANSFERS {
        let is_sol = i % 2 == 1;
        let ts_ms = if is_sol {
            base_ts + (i as i64 - 1) * 1_000 - 400
        } else {
            base_ts + i as i64 * 1_000
        };
        let usd = if i == 1 {
            500_000.0
        } else {
            1_000.0 + i as f64
        };
        let out = engine.push_transfer(make_transfer(
            if is_sol {
                WalletChain::Solana
            } else {
                WalletChain::Ethereum
            },
            &format!("ooo_{i}"),
            Some(if is_sol {
                "11111111111111111111111111111111"
            } else {
                "0x2222222222222222222222222222222222222222"
            }),
            Some(if is_sol { watched_sol } else { watched_eth }),
            "10",
            if is_sol { "SOL" } else { "USDC" },
            Some(usd),
            ts_ms,
        ));
        assert!(out.inserted);
    }

    assert_eq!(engine.projection_rebuild_count(), rebuilds_before);
    assert!((engine.scale_max_usd() - 500_000.0).abs() < 1e-6);

    let inc_h1 = engine.window_summary(SummaryWindow::H1);
    let inc_order: Vec<i64> = (0..engine.filtered_len())
        .map(|idx| engine.filtered_meta(idx).expect("meta").timestamp_ms)
        .collect();
    assert!(inc_order.windows(2).all(|w| w[0] >= w[1]));

    engine.push_transfer(make_transfer(
        WalletChain::Ethereum,
        "evict_max",
        Some("0x2222222222222222222222222222222222222222"),
        Some(watched_eth),
        "10",
        "USDC",
        Some(500.0),
        base_ts + (MAX_TRANSFERS as i64 + 10) * 1_000,
    ));
    assert_eq!(engine.projection_rebuild_count(), rebuilds_before);
    assert!(engine.scale_max_usd() < 500_000.0);
    assert!((engine.scale_max_usd() - (1_000.0 + (MAX_TRANSFERS - 1) as f64)).abs() < 1e-6);

    let after_evict_h1 = engine.window_summary(SummaryWindow::H1);
    engine.rebuild_projection();
    let rebuilt_h1 = engine.window_summary(SummaryWindow::H1);
    assert_eq!(after_evict_h1.tx_count, rebuilt_h1.tx_count);
    assert!((after_evict_h1.in_usd - rebuilt_h1.in_usd).abs() < 1e-6);
    assert!(inc_h1.in_usd > rebuilt_h1.in_usd);
}

#[test]
fn raw_transfers_snapshot_round_trips_and_distinct_symbols_rev_tracks_changes() {
    let mut engine = WalletEngine::new();
    let rev0 = engine.tokens().distinct_symbols_rev();

    let mut tx1 = make_transfer(
        WalletChain::Ethereum,
        "rt_1",
        Some("0x1111111111111111111111111111111111111111"),
        Some("0x2222222222222222222222222222222222222222"),
        "123.45",
        "USDC",
        Some(123.45),
        1_760_000_000_000,
    );
    tx1.token_address = Some(eth_addr("0xa0b86991c6218b36c1d19d4a2e9eb0ce3606eb48"));
    engine.push_transfer(tx1.clone());
    let rev1 = engine.tokens().distinct_symbols_rev();
    assert_ne!(rev1, rev0);

    let tx2 = make_transfer(
        WalletChain::Ethereum,
        "rt_2",
        Some("0x1111111111111111111111111111111111111111"),
        Some("0x2222222222222222222222222222222222222222"),
        "99",
        "USDC",
        Some(99.0),
        1_760_000_001_000,
    );
    engine.push_transfer(tx2);
    assert_eq!(engine.tokens().distinct_symbols_rev(), rev1);

    let snap = engine.raw_transfers_snapshot();
    assert_eq!(snap.len(), 2);
    assert_eq!(snap[1].chain, tx1.chain);
    assert_eq!(snap[1].event_id, tx1.event_id);
    assert_eq!(snap[1].tx_hash, tx1.tx_hash);
    assert_eq!(snap[1].from_address, tx1.from_address);
    assert_eq!(snap[1].to_address, tx1.to_address);
    assert_eq!(snap[1].token_symbol, tx1.token_symbol);
    assert_eq!(snap[1].token_address, tx1.token_address);
    assert_eq!(snap[1].token_decimals, tx1.token_decimals);
    assert_eq!(snap[1].amount, tx1.amount);
    assert_eq!(snap[1].usd_value, tx1.usd_value);
    assert_eq!(snap[1].asset_kind, tx1.asset_kind);
    assert_eq!(snap[1].tx_kind, tx1.tx_kind);
    assert_eq!(snap[1].timestamp_ms, tx1.timestamp_ms);
}

use std::collections::{BTreeMap, BTreeSet};

use data_core::{
    address::WalletAddress,
    decimal::{Decimal, parse_decimal},
    time::UnixMillis,
};
use i18n::{locale::Locale, translate::Translate};
use kytrix_model::domains::{
    WalletAssetKind, WalletChain, WalletSelection, WalletTransfer, WalletTxKind,
};
use proptest::prelude::*;
use smol_str::SmolStr;
use ui::controls::feedback::ToastTone;
use widget_crypto_wallets::{
    address::{
        AddressParseError, WalletKey, detect_and_canonicalize, format_short_address,
        parse_batch_addresses,
    },
    alerts::{TOAST_BATCH_WINDOW_MS, WalletAlertEngine},
    config::{
        AssetKindMask, ChainFilter, CryptoWalletsConfig, DirectionFilter, EthExplorer,
        MinUsdFilter, SolExplorer, SummaryWindow, TxKindMask,
    },
    engine::{
        MAX_TRANSFERS, TransferDirection, TransferMeta, TransferTier, WalletEngine,
        resolve_direction,
    },
    explorer::{row_primary_url, tx_url},
    flash::{
        FlashCandidate, FlashReconcileFlags, FlashTone, SlotFlashAction, WHALE_FLASH_DURATION_S,
        WHALE_FLASH_PEAK_OPACITY, WalletFlashTracker,
    },
    format::{
        compute_implied_unit_price, format_amount_display, format_compact_usd,
        format_implied_unit_price,
    },
    sound::{CUE_WALLET_IN, CUE_WALLET_IN_WHALE, WalletSoundThrottle, WalletTone},
};

fn ts(ms: i64) -> UnixMillis {
    UnixMillis::new(ms.max(0)).expect("ts")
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
    timestamp_ms: i64,
) -> WalletTransfer {
    WalletTransfer {
        chain,
        event_id: SmolStr::new(event_id),
        tx_hash: SmolStr::new(format!("tx_{event_id}")),
        from_address: from.map(|a| chain_addr(chain, a)),
        to_address: to.map(|a| chain_addr(chain, a)),
        token_symbol: SmolStr::new(symbol),
        token_address: Some(match chain {
            WalletChain::Ethereum => eth_addr("0xa0b86991c6218b36c1d19d4a2e9eb0ce3606eb48"),
            WalletChain::Solana => sol_addr("EPjFWdd5AufqSSqeM2qN1xzybapC8G4wEGGkZwyTDt1v"),
        }),
        token_decimals: Some(6),
        amount: parse_decimal(amount).expect("amount"),
        usd_value: usd_value.map(|v| Decimal::try_from(v).expect("usd")),
        asset_kind: match chain {
            WalletChain::Ethereum => WalletAssetKind::Erc20,
            WalletChain::Solana => WalletAssetKind::Spl,
        },
        tx_kind: WalletTxKind::Transfer,
        timestamp_ms: ts(timestamp_ms),
    }
}

#[test]
fn transfer_meta_layout_invariant() {
    assert_eq!(std::mem::size_of::<TransferMeta>(), 48);
    assert_eq!(std::mem::align_of::<TransferMeta>(), 8);
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    #[test]
    fn evm_mixed_case_addresses_always_canonicalize_to_lowercase_hex(
        bytes in prop::array::uniform20(0u8..=255u8),
        upper_mask in prop::array::uniform20(0u8..=255u8),
        leading_spaces in "[ \t]{0,3}",
        trailing_spaces in "[ \t]{0,3}",
        upper_prefix in prop::bool::ANY,
    ) {
        let mut raw = leading_spaces;
        raw.push_str(if upper_prefix { "0X" } else { "0x" });
        let mut expected = String::from("0x");
        for (idx, b) in bytes.iter().enumerate() {
            let low = format!("{b:02x}");
            expected.push_str(&low);
            let use_upper = (upper_mask[idx] & 1) == 1;
            if use_upper {
                raw.push_str(&low.to_ascii_uppercase());
            } else {
                raw.push_str(&low);
            }
        }
        raw.push_str(trailing_spaces.as_str());

        let parsed = detect_and_canonicalize(&raw).expect("valid evm address");
        prop_assert_eq!(parsed.chain, WalletChain::Ethereum);
        prop_assert_eq!(parsed.address.as_str(), expected.as_str());

        let json = serde_json::to_string(&parsed).expect("serialize wallet key");
        let round_trip: WalletKey = serde_json::from_str(&json).expect("deserialize wallet key");
        prop_assert_eq!(round_trip, parsed);
    }

    #[test]
    fn invalid_prefixes_and_malformed_addresses_never_panic(raw in "[^0-9a-zA-Z]{0,12}|0x[g-zG-Z0-9]{0,39}|[1-9A-HJ-NP-Za-km-z]{0,15}") {
        let res = detect_and_canonicalize(&raw);
        prop_assert!(res.is_err());
        let short = format_short_address(&raw);
        prop_assert!(!short.is_empty());
        let batch = parse_batch_addresses(&raw);
        prop_assert!(batch.valid.is_empty());
    }

    #[test]
    fn incremental_engine_projection_and_summaries_match_clean_rebuild_oracle(
        entries in prop::collection::vec(
            (
                prop::bool::ANY,
                0u8..=3u8,
                0.01f64..1_000_000.0f64,
                1_700_000_000_000i64..1_700_090_000_000i64,
                prop::bool::ANY,
            ),
            1..180,
        ),
        chain_idx in 0usize..3usize,
        dir_idx in 0usize..4usize,
        min_usd_idx in 0usize..6usize,
        hide_dust in prop::bool::ANY,
    ) {
        let watched_eth = "0x1111111111111111111111111111111111111111";
        let watched_sol = "So11111111111111111111111111111111111111112";
        let other_eth = "0x2222222222222222222222222222222222222222";
        let other_sol = "EPjFWdd5AufqSSqeM2qN1xzybapC8G4wEGGkZwyTDt1v";

        let mut cfg = CryptoWalletsConfig {
            chain_filter: match chain_idx {
                0 => ChainFilter::All,
                1 => ChainFilter::Ethereum,
                _ => ChainFilter::Solana,
            },
            direction_filter: match dir_idx {
                0 => DirectionFilter::All,
                1 => DirectionFilter::Incoming,
                2 => DirectionFilter::Outgoing,
                _ => DirectionFilter::SelfTransfer,
            },
            min_usd: MinUsdFilter::ALL[min_usd_idx],
            hide_dust_spam: hide_dust,
            ..CryptoWalletsConfig::default()
        };
        cfg.sanitize();

        let eth_sel = vec![WalletSelection {
            address: eth_addr(watched_eth),
            created_at_ms: ts(1_000),
        }];
        let sol_sel = vec![WalletSelection {
            address: sol_addr(watched_sol),
            created_at_ms: ts(1_000),
        }];

        let mut engine = WalletEngine::new();
        engine.sync_monitored_and_config(&eth_sel, &sol_sel, &cfg, None, "", None);

        for (i, (is_sol, dir_kind, usd, ts_ms, zero_amt)) in entries.into_iter().enumerate() {
            let (chain, from, to) = if is_sol {
                match dir_kind {
                    0 => (WalletChain::Solana, Some(other_sol), Some(watched_sol)),
                    1 => (WalletChain::Solana, Some(watched_sol), Some(other_sol)),
                    2 => (WalletChain::Solana, Some(watched_sol), Some(watched_sol)),
                    _ => (WalletChain::Solana, Some(other_sol), Some(other_sol)),
                }
            } else {
                match dir_kind {
                    0 => (WalletChain::Ethereum, Some(other_eth), Some(watched_eth)),
                    1 => (WalletChain::Ethereum, Some(watched_eth), Some(other_eth)),
                    2 => (WalletChain::Ethereum, Some(watched_eth), Some(watched_eth)),
                    _ => (WalletChain::Ethereum, Some(other_eth), Some(other_eth)),
                }
            };
            let amt = if zero_amt { "0" } else { "125.5" };
            let ev_id = format!("ev_{i}");
            engine.push_transfer(make_transfer(
                chain,
                &ev_id,
                from,
                to,
                amt,
                if is_sol { "SOL" } else { "ETH" },
                Some(usd),
                ts_ms,
            ));
        }

        let inc_summaries = [
            engine.window_summary(SummaryWindow::M15),
            engine.window_summary(SummaryWindow::H1),
            engine.window_summary(SummaryWindow::H4),
            engine.window_summary(SummaryWindow::H24),
        ];

        for i in 1..engine.filtered_len() {
            let prev = engine.filtered_meta(i - 1).expect("prev");
            let cur = engine.filtered_meta(i).expect("cur");
            prop_assert!(
                prev.timestamp_ms > cur.timestamp_ms
                    || (prev.timestamp_ms == cur.timestamp_ms && prev.id >= cur.id)
            );
        }

        engine.rebuild_projection();
        for (idx, w) in SummaryWindow::ALL.iter().copied().enumerate() {
            let oracle = engine.window_summary(w);
            prop_assert_eq!(inc_summaries[idx].tx_count, oracle.tx_count);
            prop_assert_eq!(inc_summaries[idx].whale_count, oracle.whale_count);
            prop_assert!((inc_summaries[idx].in_usd - oracle.in_usd).abs() < 1e-4);
            prop_assert!((inc_summaries[idx].out_usd - oracle.out_usd).abs() < 1e-4);
        }
    }

    #[test]
    fn config_sanitize_repairs_arbitrary_invalid_thresholds(
        large in -1000.0f64..1_000_000.0f64,
        whale in -1000.0f64..1_000_000.0f64,
        audio in -500.0f64..1_000_000.0f64,
        toast in -500.0f64..1_000_000.0f64,
        inject_nan in prop::bool::ANY,
    ) {
        let mut cfg = CryptoWalletsConfig {
            large_usd: if inject_nan { f64::NAN } else { large },
            whale_usd: if inject_nan { f64::INFINITY } else { whale },
            min_audio_usd: if inject_nan { f64::NEG_INFINITY } else { audio },
            min_toast_usd: toast,
            asset_kind_mask: AssetKindMask(0),
            tx_kind_mask: TxKindMask(0),
            aliases: {
                let mut m = BTreeMap::new();
                m.insert(
                    WalletKey::new(
                        WalletChain::Ethereum,
                        SmolStr::new_static("0x1111111111111111111111111111111111111111"),
                    ),
                    SmolStr::new("  ".to_string() + &"a".repeat(80)),
                );
                m
            },
            ..CryptoWalletsConfig::default()
        };
        cfg.sanitize();
        prop_assert!(cfg.large_usd.is_finite() && cfg.large_usd >= 0.0);
        prop_assert!(cfg.whale_usd.is_finite() && cfg.whale_usd >= cfg.large_usd);
        prop_assert!(cfg.min_audio_usd.is_finite() && cfg.min_audio_usd >= 0.0);
        prop_assert!(cfg.min_toast_usd.is_finite() && cfg.min_toast_usd >= 0.0);
        prop_assert_ne!(cfg.asset_kind_mask.0, 0);
        prop_assert_ne!(cfg.tx_kind_mask.0, 0);
        for alias in cfg.aliases.values() {
            prop_assert!(alias.chars().count() <= 32);
        }
    }

    #[test]
    fn unit_price_and_compact_usd_never_panic_or_produce_non_finite(
        usd in prop_oneof![
            Just(f64::NAN),
            Just(f64::INFINITY),
            Just(f64::NEG_INFINITY),
            -1e12f64..1e12f64
        ],
        amount in prop_oneof![
            Just(0.0f64),
            Just(-1.0f64),
            Just(f64::NAN),
            0.0f64..1e9f64
        ],
    ) {
        let formatted_usd = format_compact_usd(usd);
        prop_assert!(!formatted_usd.is_empty());
        let unit = compute_implied_unit_price(usd, amount);
        if let Some(u) = unit {
            prop_assert!(u.is_finite() && u >= 0.0);
        }
        let unit_str = format_implied_unit_price(usd, amount);
        if let Some(s) = unit_str {
            prop_assert!(s.starts_with('$'));
        }
    }

    #[test]
    fn flash_tracker_respects_bounds_whale_exemption_and_reduce_motion(
        is_whale in prop::bool::ANY,
        reduce_motion in prop::bool::ANY,
        burst_count in 1usize..50usize,
    ) {
        let mut tracker = WalletFlashTracker::new();
        let mut meta = TransferMeta {
            id: 1,
            timestamp_ms: 1_000_000,
            usd_value: if is_whale { 300_000.0 } else { 10_000.0 },
            amount_f64: 10.0,
            from_addr: 0,
            to_addr: 1,
            token_id: 0,
            packed: TransferMeta::pack(
                WalletChain::Ethereum,
                TransferDirection::Incoming,
                WalletAssetKind::Erc20,
                WalletTxKind::Transfer,
                0,
                if is_whale {
                    TransferTier::Whale
                } else {
                    TransferTier::Normal
                },
                false,
                0,
            ),
        };
        let mut actions = Vec::new();
        for i in 0..burst_count {
            meta.id = (i + 1) as u64;
            let cand = FlashCandidate {
                id: meta.id,
                tone: FlashTone::Positive,
                tier: meta.tier(),
            };
            tracker.reconcile(
                &[meta],
                &[None],
                &[cand],
                FlashReconcileFlags {
                    now_s: 10.0 + (i as f64) * 0.005,
                    allow_trigger: true,
                    reduce_motion,
                },
                &mut actions,
            );
            if reduce_motion {
                prop_assert_eq!(actions[0], SlotFlashAction::EnsureOff);
            } else {
                match actions[0] {
                    SlotFlashAction::TriggerFresh { peak_opacity, .. } => {
                        prop_assert!(peak_opacity > 0.0 && peak_opacity <= WHALE_FLASH_PEAK_OPACITY);
                        if is_whale {
                            prop_assert!((peak_opacity - WHALE_FLASH_PEAK_OPACITY).abs() < 1e-6);
                        }
                    }
                    _ => prop_assert!(false, "expected TriggerFresh"),
                }
            }
        }
        prop_assert_eq!(resolve_direction(false, true), TransferDirection::Incoming);
        prop_assert!(MAX_TRANSFERS == 2_000);
    }
}

fn evm_from_u64(n: u64) -> String {
    format!("0x{n:040x}")
}

#[test]
fn engine_5000_distinct_transfers_slab_reuse_and_intern_stability() {
    let mut engine = WalletEngine::new();
    let base_ts = 1_760_000_000_000_i64;
    for i in 0..5_000_u64 {
        let from = evm_from_u64(10_000 + i * 2);
        let to = evm_from_u64(10_001 + i * 2);
        let tok_addr = evm_from_u64(500_000 + i);
        let sym = format!("T{i}");
        let mut tx = make_transfer(
            WalletChain::Ethereum,
            &format!("distinct_{i}"),
            Some(&from),
            Some(&to),
            "12.34",
            &sym,
            Some(1_000.0 + i as f64),
            base_ts + (i as i64) * 10,
        );
        tx.token_address = Some(eth_addr(&tok_addr));
        let out = engine.push_transfer(tx);
        assert!(out.inserted);
    }
    assert_eq!(engine.total_len(), MAX_TRANSFERS);
    assert_eq!(engine.filtered_len(), MAX_TRANSFERS);
    assert_eq!(engine.addresses().active_len(), MAX_TRANSFERS * 2);
    assert_eq!(engine.tokens().active_len(), MAX_TRANSFERS);
    assert!(engine.addresses().slot_len() <= MAX_TRANSFERS * 2 + 2);
    assert!(engine.tokens().slot_len() <= MAX_TRANSFERS + 1);

    let mut used_slots = BTreeSet::new();
    for idx in 0..engine.filtered_len() {
        let meta = engine.filtered_meta(idx).expect("meta");
        let slot = meta.payload_slot();
        assert!(slot < 2_048);
        assert!(used_slots.insert(slot), "duplicate payload slot {slot}");
        let payload = engine.payload(meta).expect("payload present");
        let expected_idx = 4_999 - idx as u64;
        assert_eq!(
            payload.event_id.as_str(),
            format!("distinct_{expected_idx}")
        );
        let from_entry = engine.addresses().get(meta.from_addr).expect("from");
        assert_eq!(
            from_entry.key.address.as_str(),
            evm_from_u64(10_000 + expected_idx * 2)
        );
        let tok_entry = engine.tokens().get(meta.token_id).expect("token");
        assert_eq!(tok_entry.symbol.as_str(), format!("T{expected_idx}"));
    }

    for j in 0..1_000_u64 {
        let ts_ms = base_ts + 35_000_i64 + ((j * 7) % 15_000) as i64;
        let from = evm_from_u64(900_000 + j);
        let to = evm_from_u64(950_000 + j);
        let tx = make_transfer(
            WalletChain::Ethereum,
            &format!("ooo_{j}"),
            Some(&from),
            Some(&to),
            "5",
            &format!("OT{j}"),
            Some(500.0),
            ts_ms,
        );
        let out = engine.push_transfer(tx);
        assert!(out.inserted);
    }
    assert_eq!(engine.total_len(), MAX_TRANSFERS);
    let mut slots_after = BTreeSet::new();
    for idx in 0..engine.filtered_len() {
        let meta = engine.filtered_meta(idx).expect("meta");
        assert!(slots_after.insert(meta.payload_slot()));
        assert!(engine.payload(meta).is_some());
    }
}

#[test]
fn engine_out_of_order_duplicate_and_tie_break_vs_oracle() {
    let mut engine = WalletEngine::new();
    let watched = "0x1111111111111111111111111111111111111111";
    let other = "0x2222222222222222222222222222222222222222";
    let t_same = 1_760_000_000_000_i64;

    let o1 = engine.push_transfer(make_transfer(
        WalletChain::Ethereum,
        "ev_a",
        Some(other),
        Some(watched),
        "10",
        "USDC",
        Some(100.0),
        t_same,
    ));
    let o2 = engine.push_transfer(make_transfer(
        WalletChain::Solana,
        "ev_a",
        Some("11111111111111111111111111111111"),
        Some("So11111111111111111111111111111111111111112"),
        "10",
        "SOL",
        Some(200.0),
        t_same,
    ));
    let o3 = engine.push_transfer(make_transfer(
        WalletChain::Ethereum,
        "ev_older",
        Some(other),
        Some(watched),
        "10",
        "USDC",
        Some(300.0),
        t_same - 5_000,
    ));
    let o4 = engine.push_transfer(make_transfer(
        WalletChain::Ethereum,
        "ev_mid",
        Some(other),
        Some(watched),
        "10",
        "USDC",
        Some(400.0),
        t_same - 2_000,
    ));
    let dup = engine.push_transfer(make_transfer(
        WalletChain::Ethereum,
        "ev_a",
        Some(other),
        Some(watched),
        "999",
        "USDC",
        Some(999.0),
        t_same + 1_000,
    ));
    assert!(o1.inserted && o2.inserted && o3.inserted && o4.inserted);
    assert!(!dup.inserted);
    assert_eq!(engine.total_len(), 4);

    let ordered_ids: Vec<u64> = (0..engine.filtered_len())
        .map(|i| engine.filtered_meta(i).expect("meta").id)
        .collect();
    assert_eq!(
        ordered_ids,
        vec![
            o2.meta.expect("m2").id,
            o1.meta.expect("m1").id,
            o4.meta.expect("m4").id,
            o3.meta.expect("m3").id,
        ]
    );
    let snap = engine.raw_transfers_snapshot();
    assert_eq!(snap.len(), 4);
    assert_eq!(snap[0].chain, WalletChain::Solana);
    assert_eq!(snap[1].chain, WalletChain::Ethereum);
    assert_eq!(snap[2].event_id.as_str(), "ev_mid");
    assert_eq!(snap[3].event_id.as_str(), "ev_older");
}

#[test]
fn engine_window_summary_exact_boundary_nan_zero_dust_and_parity() {
    let watched = "0x1111111111111111111111111111111111111111";
    let other = "0x2222222222222222222222222222222222222222";
    let eth_sel = vec![WalletSelection {
        address: eth_addr(watched),
        created_at_ms: ts(1_000),
    }];

    for window in SummaryWindow::ALL {
        let mut engine = WalletEngine::new();
        let cfg = CryptoWalletsConfig::default();
        let now_ms = 1_760_100_000_000_i64;
        engine.sync_monitored_and_config(&eth_sel, &[], &cfg, None, "", Some(now_ms));

        let exact_in = now_ms - window.duration_ms();
        let just_out = exact_in - 1;
        engine.push_transfer(make_transfer(
            WalletChain::Ethereum,
            "exact_in",
            Some(other),
            Some(watched),
            "10",
            "USDC",
            Some(500.0),
            exact_in,
        ));
        engine.push_transfer(make_transfer(
            WalletChain::Ethereum,
            "just_out",
            Some(other),
            Some(watched),
            "10",
            "USDC",
            Some(700.0),
            just_out,
        ));

        let inc = engine.window_summary(window);
        assert_eq!(inc.tx_count, 1);
        assert!((inc.in_usd - 500.0).abs() < 1e-6);

        engine.rebuild_projection();
        let rebuilt = engine.window_summary(window);
        assert_eq!(rebuilt.tx_count, 1);
        assert!((rebuilt.in_usd - 500.0).abs() < 1e-6);
    }

    let mut engine = WalletEngine::new();
    let mut cfg = CryptoWalletsConfig::default();
    let now_ms = 1_760_200_000_000_i64;
    engine.sync_monitored_and_config(&eth_sel, &[], &cfg, None, "", Some(now_ms));

    let out_nan = engine.push_transfer(make_transfer(
        WalletChain::Ethereum,
        "nan_usd",
        Some(other),
        Some(watched),
        "5",
        "USDC",
        None,
        now_ms,
    ));
    assert!(!out_nan.meta.expect("nan meta").has_usd());
    assert!(!out_nan.meta.expect("nan meta").is_dust());

    let out_zero = engine.push_transfer(make_transfer(
        WalletChain::Ethereum,
        "zero_amt",
        Some(other),
        Some(watched),
        "0",
        "USDC",
        Some(1_000.0),
        now_ms,
    ));
    assert!(out_zero.meta.expect("zero meta").is_dust());

    let out_neg = engine.push_transfer(make_transfer(
        WalletChain::Ethereum,
        "neg_amt",
        Some(watched),
        Some(other),
        "-5",
        "USDC",
        Some(2_000.0),
        now_ms,
    ));
    assert!(out_neg.meta.expect("neg meta").is_dust());

    let out_valid = engine.push_transfer(make_transfer(
        WalletChain::Ethereum,
        "valid_in",
        Some(other),
        Some(watched),
        "100",
        "USDC",
        Some(100.0),
        now_ms,
    ));
    assert!(!out_valid.meta.expect("valid meta").is_dust());

    assert_eq!(engine.filtered_len(), 4);
    let sum_all = engine.window_summary(SummaryWindow::H1);
    assert_eq!(sum_all.tx_count, 4);
    assert!((sum_all.in_usd - 1_100.0).abs() < 1e-6);
    assert!((sum_all.out_usd - 2_000.0).abs() < 1e-6);

    cfg.hide_dust_spam = true;
    engine.apply_filter(&cfg, None, "");
    assert_eq!(engine.filtered_len(), 2);
    let sum_no_dust = engine.window_summary(SummaryWindow::H1);
    assert_eq!(sum_no_dust.tx_count, 2);
    assert!((sum_no_dust.in_usd - 100.0).abs() < 1e-6);
    assert!((sum_no_dust.out_usd - 0.0).abs() < 1e-6);
}

#[test]
fn address_mixed_batch_oversized_and_base58_edge_cases() {
    let eth_a = "0xAbCdEf0123456789AbCdEf0123456789AbCdEf01";
    let eth_a_lower = "0xabcdef0123456789abcdef0123456789abcdef01";
    let sol_a = "So11111111111111111111111111111111111111112";
    let sol_short = "1111111111111111111111111111111";
    let sol_non_canon = "1So11111111111111111111111111111111111111112";
    let oversized = "a".repeat(10_000);
    let input = format!(
        "\r\n  {eth_a} , ,\n\n{sol_a},\r\n{eth_a_lower}\n{sol_short}\n{sol_non_canon}\n{oversized}\n"
    );
    let parsed = parse_batch_addresses(&input);
    assert_eq!(parsed.valid.len(), 2);
    assert_eq!(parsed.duplicates_skipped, 1);
    assert_eq!(parsed.invalid_lines.len(), 3);
    assert_eq!(parsed.invalid_lines[0].line, 6);
    assert_eq!(parsed.invalid_lines[1].line, 7);
    assert_eq!(parsed.invalid_lines[2].line, 8);

    assert_eq!(
        detect_and_canonicalize(sol_short).unwrap_err(),
        AddressParseError::InvalidFormat
    );
    assert_eq!(
        detect_and_canonicalize(sol_non_canon).unwrap_err(),
        AddressParseError::InvalidFormat
    );
    assert_eq!(
        detect_and_canonicalize(&oversized).unwrap_err(),
        AddressParseError::InvalidFormat
    );
    assert_eq!(
        format_short_address("0x你好世界测试地址长度超过十二个字符"),
        SmolStr::new_static("0x你好…二个字符")
    );
}

#[test]
fn explorer_fallback_and_row_primary_url_edge_cases() {
    assert_eq!(
        tx_url(
            EthExplorer::DeBank,
            SolExplorer::Solscan,
            WalletChain::Ethereum,
            "0xh"
        )
        .as_str(),
        "https://etherscan.io/tx/0xh"
    );
    assert_eq!(
        tx_url(
            EthExplorer::Etherscan,
            SolExplorer::Birdeye,
            WalletChain::Solana,
            "sig"
        )
        .as_str(),
        "https://solscan.io/tx/sig"
    );
    assert_eq!(
        tx_url(
            EthExplorer::Etherscan,
            SolExplorer::Gmgn,
            WalletChain::Solana,
            "sig"
        )
        .as_str(),
        "https://solscan.io/tx/sig"
    );
    assert_eq!(
        row_primary_url(
            EthExplorer::DeBank,
            SolExplorer::Solscan,
            WalletChain::Ethereum,
            Some(""),
            "0xh"
        )
        .as_str(),
        "https://etherscan.io/tx/0xh"
    );
    assert_eq!(
        row_primary_url(
            EthExplorer::DeBank,
            SolExplorer::Solscan,
            WalletChain::Ethereum,
            None,
            ""
        )
        .as_str(),
        "https://etherscan.io"
    );
    assert_eq!(
        row_primary_url(
            EthExplorer::Etherscan,
            SolExplorer::Gmgn,
            WalletChain::Solana,
            None,
            ""
        )
        .as_str(),
        "https://solscan.io"
    );
}

#[test]
fn alerts_100_transfer_burst_2s_window_warm_suppression_and_whale_exemption() {
    let tr = Translate::new(i18n_locales::catalog::embedded(), Locale::En);
    let mut alerts = WalletAlertEngine::new();
    let cfg = CryptoWalletsConfig {
        sound_enabled: true,
        min_audio_usd: 10_000.0,
        toast_enabled: true,
        min_toast_usd: 100_000.0,
        ..CryptoWalletsConfig::default()
    };

    let mut base_meta = TransferMeta {
        id: 1,
        timestamp_ms: 1_760_000_000_000,
        usd_value: 150_000.0,
        amount_f64: 100.0,
        from_addr: 0,
        to_addr: 1,
        token_id: 0,
        packed: TransferMeta::pack(
            WalletChain::Ethereum,
            TransferDirection::Incoming,
            WalletAssetKind::Erc20,
            WalletTxKind::Transfer,
            4,
            TransferTier::Large,
            false,
            0,
        ),
    };

    let warm_eval = alerts.evaluate_transfer(&cfg, &base_meta, "USDC", "150000", true, 1_000, &tr);
    assert!(warm_eval.sound_cue.is_none());
    assert!(warm_eval.toast.is_none());
    assert!(!alerts.has_pending_toasts());

    let mut emitted_toasts = Vec::new();
    for i in 0..100_u64 {
        let mut m = base_meta;
        m.id = i + 1;
        if i == 50 {
            m.usd_value = 250_000.0;
            m = m.with_direction_and_tier(TransferDirection::Incoming, TransferTier::Whale);
        }
        let now_ms = 1_000 + (i as i64) * 20;
        let eval = alerts.evaluate_transfer(&cfg, &m, "USDC", "250000", false, now_ms, &tr);
        if let Some(t) = eval.toast {
            emitted_toasts.push(t);
        }
    }
    assert!(emitted_toasts.is_empty());
    let flushed = alerts
        .flush_due_toast(1_000 + TOAST_BATCH_WINDOW_MS, &tr)
        .expect("100 transfers flushed after 2000ms");
    assert_eq!(flushed.tone, ToastTone::Warning);
    assert!(flushed.title.contains("100"));
    assert!(flushed.detail.as_deref().unwrap_or("").contains("$250.0K"));
    assert!(!alerts.has_pending_toasts());

    let mut throttle = WalletSoundThrottle::new();
    assert!(throttle.allows(1_000, WalletTone::InNormal));
    assert!(!throttle.allows(1_599, WalletTone::InNormal));
    assert!(throttle.allows(1_599, WalletTone::InWhale));
    assert!(!throttle.allows(1_898, WalletTone::InWhale));
    assert!(throttle.allows(1_899, WalletTone::InWhale));
    let _ = (CUE_WALLET_IN, CUE_WALLET_IN_WHALE);

    let mut flash = WalletFlashTracker::new();
    let mut actions = Vec::new();
    for i in 0..99_u64 {
        base_meta.id = 1000 + i;
        flash.reconcile(
            &[base_meta],
            &[None],
            &[FlashCandidate {
                id: base_meta.id,
                tone: FlashTone::Positive,
                tier: TransferTier::Large,
            }],
            FlashReconcileFlags {
                now_s: 5.0 + (i as f64) * 0.004,
                allow_trigger: true,
                reduce_motion: false,
            },
            &mut actions,
        );
    }
    let att_before = flash.attenuated_triggers_total();
    assert!(att_before > 0);
    let whale_meta = TransferMeta {
        id: 2000,
        usd_value: 250_000.0,
        ..base_meta.with_direction_and_tier(TransferDirection::Incoming, TransferTier::Whale)
    };
    flash.reconcile(
        &[whale_meta],
        &[None],
        &[FlashCandidate {
            id: whale_meta.id,
            tone: FlashTone::Positive,
            tier: TransferTier::Whale,
        }],
        FlashReconcileFlags {
            now_s: 5.45,
            allow_trigger: true,
            reduce_motion: false,
        },
        &mut actions,
    );
    assert_eq!(flash.attenuated_triggers_total(), att_before);
    assert!(matches!(
        actions[0],
        SlotFlashAction::TriggerFresh {
            peak_opacity,
            duration_s,
            ..
        } if (peak_opacity - WHALE_FLASH_PEAK_OPACITY).abs() < 1e-6
            && (duration_s - WHALE_FLASH_DURATION_S).abs() < 1e-6
    ));
}

#[test]
fn engine_late_interned_selected_wallet_matches_after_push() {
    let watched = "0x1111111111111111111111111111111111111111";
    let other = "0x2222222222222222222222222222222222222222";
    let key = WalletKey::parse_auto(watched).expect("key");
    let mut cfg = CryptoWalletsConfig {
        selected_wallets: vec![key],
        ..CryptoWalletsConfig::default()
    };
    cfg.sanitize();

    let mut engine = WalletEngine::new();
    engine.apply_filter(&cfg, None, "");
    engine.push_transfer(make_transfer(
        WalletChain::Ethereum,
        "late_1",
        Some(other),
        Some(watched),
        "10",
        "USDC",
        Some(100.0),
        1_760_000_000_000,
    ));
    assert_eq!(engine.filtered_len(), 1);
}

#[test]
fn engine_clear_resets_compiled_filter_caches_before_next_push() {
    let watched = "0x1111111111111111111111111111111111111111";
    let other = "0x2222222222222222222222222222222222222222";
    let mut engine = WalletEngine::new();
    engine.push_transfer(make_transfer(
        WalletChain::Ethereum,
        "pre_clear_1",
        Some(other),
        Some(watched),
        "10",
        "USDC",
        Some(100.0),
        1_760_000_000_000,
    ));
    engine.push_transfer(make_transfer(
        WalletChain::Ethereum,
        "pre_clear_2",
        Some("0x3333333333333333333333333333333333333333"),
        Some("0x4444444444444444444444444444444444444444"),
        "20",
        "USDT",
        Some(200.0),
        1_760_000_000_500,
    ));
    let mut cfg = CryptoWalletsConfig {
        selected_token: Some(SmolStr::new_static("USDC")),
        ..CryptoWalletsConfig::default()
    };
    cfg.sanitize();
    engine.apply_filter(&cfg, None, "usdc");
    assert_eq!(engine.filtered_len(), 1);

    engine.clear();
    engine.push_transfer(make_transfer(
        WalletChain::Ethereum,
        "after_clear",
        Some(other),
        Some(watched),
        "10",
        "USDC",
        Some(100.0),
        1_760_000_001_000,
    ));
    assert_eq!(engine.total_len(), 1);
}

#[test]
fn format_amount_display_handles_utf8_input_safely() {
    let out = format_amount_display("1.你好世界", 0.0);
    assert!(!out.is_empty());
}

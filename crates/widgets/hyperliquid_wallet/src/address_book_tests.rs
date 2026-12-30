use std::{
    fs,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

use data_core::address::EvmAddress;
use smol_str::SmolStr;
use tempfile::tempdir;
use ui::runtime::types::Dispatcher;

use crate::address_book::{
    ADDRESS_BOOK_SCHEMA_VERSION, AddressBookDocument, AddressBookError, BundleDraft, BundleEdit,
    BundleId, COLOR_SLOT_COUNT, HyperliquidAddressBookStore, MAX_ALIAS_CHARS, MAX_BUNDLES,
    MAX_REALTIME_WS_SLOTS, MAX_WALLETS, ReorderPlacement, WalletDraft, WalletEdit, WalletEntry,
    WalletStreamMode, parse_single_evm_address, parse_tags_csv,
};

fn addr(n: u8) -> EvmAddress {
    let mut bytes = [0u8; 20];
    bytes[19] = n;
    bytes[0] = 0xab;
    EvmAddress::from_bytes(bytes)
}

#[test]
fn auto_assigns_ws_for_first_8_then_rest_and_decouples_pin() {
    let store = HyperliquidAddressBookStore::in_memory_empty();
    for i in 1..=12u8 {
        let entry = store
            .add_wallet(WalletDraft::new(addr(i)))
            .expect("add wallet");
        if i <= 8 {
            assert_eq!(entry.stream_mode, WalletStreamMode::RealtimeWs);
        } else {
            assert_eq!(entry.stream_mode, WalletStreamMode::RestPoll);
        }
    }
    assert_eq!(store.permanent_ws_count(), 8);
    assert_eq!(store.rest_wallet_count(), 4);
    assert_eq!(store.rest_capacity(), MAX_WALLETS - 8);
    assert_eq!(store.load().permanent_ws_count(), 8);
    assert_eq!(store.load().rest_wallet_count(), 4);
    assert_eq!(store.load().rest_capacity(), MAX_WALLETS - 8);
    assert_eq!(store.load().document.permanent_ws_count(), 8);
    assert_eq!(store.load().document.rest_wallet_count(), 4);
    assert_eq!(store.load().document.rest_capacity(), MAX_WALLETS - 8);

    assert!(store.set_pinned(addr(10), true).expect("pin rest wallet"));
    let snap = store.load();
    let w10 = snap.document.wallet(addr(10)).expect("wallet 10");
    assert!(w10.pinned);
    assert_eq!(w10.stream_mode, WalletStreamMode::RestPoll);
    assert_eq!(snap.permanent_ws_count(), 8);
    assert_eq!(snap.rest_wallet_count(), 4);

    assert!(store.set_pinned(addr(1), true).expect("pin ws wallet"));
    assert!(store.set_pinned(addr(1), false).expect("unpin ws wallet"));
    {
        let snap1 = store.load();
        let w1 = snap1.document.wallet(addr(1)).expect("wallet 1");
        assert!(!w1.pinned);
        assert_eq!(w1.stream_mode, WalletStreamMode::RealtimeWs);

        let sorted = snap1.document.ordered_wallets();
        assert_eq!(sorted[0].address, addr(10));
    }
}

#[test]
fn dynamic_ws_and_rest_quota_invariants() {
    let store = HyperliquidAddressBookStore::in_memory_empty();
    assert_eq!(store.permanent_ws_count(), 0);
    assert_eq!(store.rest_wallet_count(), 0);
    assert_eq!(store.rest_capacity(), MAX_WALLETS);

    for i in 1..=50u8 {
        let mut draft = WalletDraft::new(addr(i));
        draft.stream_mode = Some(WalletStreamMode::RestPoll);
        store.add_wallet(draft).expect("add rest wallet");
    }
    assert_eq!(store.permanent_ws_count(), 0);
    assert_eq!(store.rest_wallet_count(), 50);
    assert_eq!(store.rest_capacity(), 50);
    assert!(matches!(
        store.add_wallet(WalletDraft::new(addr(51))),
        Err(AddressBookError::WalletLimitReached { max: MAX_WALLETS })
    ));

    for i in 1..=5u8 {
        assert!(
            store
                .set_stream_mode(addr(i), WalletStreamMode::RealtimeWs)
                .expect("upgrade to ws")
        );
    }
    let snap5 = store.load();
    assert_eq!(snap5.permanent_ws_count(), 5);
    assert_eq!(snap5.rest_wallet_count(), 45);
    assert_eq!(snap5.rest_capacity(), 45);
    assert_eq!(
        snap5.permanent_ws_count() + snap5.rest_wallet_count(),
        MAX_WALLETS
    );

    for i in 6..=8u8 {
        assert!(
            store
                .set_stream_mode(addr(i), WalletStreamMode::RealtimeWs)
                .expect("upgrade to ws")
        );
    }
    assert_eq!(store.permanent_ws_count(), 8);
    assert_eq!(store.rest_wallet_count(), 42);
    assert_eq!(store.rest_capacity(), 42);

    store.remove_wallet(addr(1)).expect("remove ws wallet");
    assert_eq!(store.permanent_ws_count(), 7);
    assert_eq!(store.rest_wallet_count(), 42);
    assert_eq!(store.rest_capacity(), 43);

    let added_ws = store
        .add_wallet(WalletDraft::new(addr(60)))
        .expect("auto ws into free slot");
    assert_eq!(added_ws.stream_mode, WalletStreamMode::RealtimeWs);
    assert_eq!(store.permanent_ws_count(), 8);
    assert_eq!(store.rest_wallet_count(), 42);
    assert_eq!(store.rest_capacity(), 42);

    store.remove_wallet(addr(10)).expect("remove rest wallet");
    assert_eq!(store.permanent_ws_count(), 8);
    assert_eq!(store.rest_wallet_count(), 41);
    assert_eq!(store.rest_capacity(), 42);

    let added_rest = store
        .add_wallet(WalletDraft::new(addr(61)))
        .expect("auto rest when ws full");
    assert_eq!(added_rest.stream_mode, WalletStreamMode::RestPoll);
    assert_eq!(store.permanent_ws_count(), 8);
    assert_eq!(store.rest_wallet_count(), 42);
    assert_eq!(store.rest_capacity(), 42);
}

#[test]
fn enforces_ws_slot_limit_and_atomic_swap() {
    let store = HyperliquidAddressBookStore::in_memory_empty();
    for i in 1..=10u8 {
        store.add_wallet(WalletDraft::new(addr(i))).expect("add");
    }
    let err = store
        .set_stream_mode(addr(9), WalletStreamMode::RealtimeWs)
        .expect_err("slot limit enforced");
    match err {
        AddressBookError::WsSlotLimitReached { max, active_ws } => {
            assert_eq!(max, MAX_REALTIME_WS_SLOTS);
            assert_eq!(active_ws.len(), 8);
        }
        other => panic!("unexpected error: {other:?}"),
    }

    let before_gen = store.generation();
    let snap = store.swap_ws_slot(addr(9), addr(2)).expect("atomic swap");
    assert_eq!(snap.generation, before_gen + 1);
    assert_eq!(snap.permanent_ws_count(), 8);
    assert_eq!(snap.rest_wallet_count(), 2);
    assert_eq!(snap.rest_capacity(), MAX_WALLETS - 8);
    assert_eq!(
        snap.document.wallet(addr(9)).unwrap().stream_mode,
        WalletStreamMode::RealtimeWs
    );
    assert_eq!(
        snap.document.wallet(addr(2)).unwrap().stream_mode,
        WalletStreamMode::RestPoll
    );

    assert!(matches!(
        store.swap_ws_slot(addr(9), addr(9)),
        Err(AddressBookError::InvalidSwap { .. })
    ));
    assert!(matches!(
        store.swap_ws_slot(addr(1), addr(2)),
        Err(AddressBookError::InvalidSwap { .. })
    ));

    assert!(
        store
            .set_stream_mode(addr(9), WalletStreamMode::RestPoll)
            .expect("downgrade")
    );
    assert_eq!(store.permanent_ws_count(), 7);
    assert_eq!(store.rest_wallet_count(), 3);
    assert_eq!(store.rest_capacity(), MAX_WALLETS - 7);
    assert!(
        store
            .set_stream_mode(addr(10), WalletStreamMode::RealtimeWs)
            .expect("upgrade into free slot")
    );
    assert_eq!(store.permanent_ws_count(), 8);
    assert_eq!(store.rest_wallet_count(), 2);
}

#[test]
fn wallet_cap_50_duplicate_check_and_bundle_cleanup_on_remove() {
    let store = HyperliquidAddressBookStore::in_memory_empty();
    for i in 1..=50u8 {
        store.add_wallet(WalletDraft::new(addr(i))).expect("add");
    }
    assert_eq!(store.permanent_ws_count(), 8);
    assert_eq!(store.rest_wallet_count(), 42);
    assert_eq!(store.rest_capacity(), 42);

    assert!(matches!(
        store.add_wallet(WalletDraft::new(addr(1))),
        Err(AddressBookError::DuplicateAddress(a)) if a == addr(1)
    ));
    assert!(matches!(
        store.add_wallet(WalletDraft::new(addr(51))),
        Err(AddressBookError::WalletLimitReached { max: MAX_WALLETS })
    ));

    let bundle = store
        .create_bundle(BundleDraft {
            name: SmolStr::new("Core Whales"),
            color_slot: 2,
            members: vec![addr(1), addr(2), addr(1), addr(99)],
            include_sub_accounts: true,
        })
        .expect("create bundle");
    assert!(!bundle.pinned);
    assert_eq!(bundle.color_slot, 2);
    assert_eq!(bundle.members, vec![addr(1), addr(2)]);

    store.remove_wallet(addr(1)).expect("remove wallet 1");
    let updated_bundle = store.load().document.bundle(&bundle.id).cloned().unwrap();
    assert_eq!(updated_bundle.members, vec![addr(2)]);

    store.delete_bundle(&bundle.id).expect("delete bundle");
    assert!(store.load().document.bundles.is_empty());
}

#[test]
fn bundle_edit_preserves_pinned_and_updates_color_slot_and_fields() {
    let store = HyperliquidAddressBookStore::in_memory_empty();
    for i in 1..=4u8 {
        store.add_wallet(WalletDraft::new(addr(i))).expect("add");
    }

    let created = store
        .create_bundle(BundleDraft {
            name: SmolStr::new("Desk Alpha"),
            color_slot: 2,
            members: vec![addr(1), addr(2)],
            include_sub_accounts: false,
        })
        .expect("create bundle");
    assert!(!created.pinned);
    assert_eq!(created.color_slot, 2);

    let second = store
        .create_bundle(BundleDraft {
            name: SmolStr::new("Desk Beta"),
            color_slot: 5,
            members: vec![addr(3)],
            include_sub_accounts: false,
        })
        .expect("create second bundle");

    assert!(
        store
            .set_bundle_pinned(&created.id, true)
            .expect("pin bundle")
    );
    let gen_before = store.generation();

    let updated = store
        .update_bundle(
            &created.id,
            BundleEdit {
                name: SmolStr::new("Desk Alpha Prime"),
                color_slot: 7,
                members: vec![addr(2), addr(4), addr(2), addr(99)],
                include_sub_accounts: true,
            },
        )
        .expect("update pinned bundle");
    assert_eq!(store.generation(), gen_before + 1);
    assert!(updated.pinned);
    assert_eq!(updated.name.as_str(), "Desk Alpha Prime");
    assert_eq!(updated.color_slot, 7);
    assert_eq!(updated.members, vec![addr(2), addr(4)]);
    assert!(updated.include_sub_accounts);

    let gen_after = store.generation();
    let noop = store
        .update_bundle(
            &created.id,
            BundleEdit {
                name: SmolStr::new("Desk Alpha Prime"),
                color_slot: 7,
                members: vec![addr(2), addr(4)],
                include_sub_accounts: true,
            },
        )
        .expect("noop edit");
    assert_eq!(store.generation(), gen_after);
    assert!(noop.pinned);

    let wrapped = store
        .update_bundle(
            &created.id,
            BundleEdit {
                name: SmolStr::new("Desk Alpha Prime"),
                color_slot: 14,
                members: vec![addr(2), addr(4)],
                include_sub_accounts: true,
            },
        )
        .expect("update color slot out of range");
    assert_eq!(wrapped.color_slot, 14 % COLOR_SLOT_COUNT);
    assert!(wrapped.color_slot < COLOR_SLOT_COUNT);
    assert!(wrapped.pinned);

    assert!(matches!(
        store.update_bundle(
            &created.id,
            BundleEdit {
                name: SmolStr::new("desk beta"),
                color_slot: 1,
                members: vec![addr(1)],
                include_sub_accounts: false,
            },
        ),
        Err(AddressBookError::DuplicateBundleName(_))
    ));
    assert!(matches!(
        store.update_bundle(
            &created.id,
            BundleEdit {
                name: SmolStr::new("   "),
                color_slot: 1,
                members: vec![addr(1)],
                include_sub_accounts: false,
            },
        ),
        Err(AddressBookError::InvalidBundleName)
    ));
    assert!(matches!(
        store.update_bundle(
            &BundleId::new_static("missing"),
            BundleEdit {
                name: SmolStr::new("Ghost"),
                color_slot: 1,
                members: vec![],
                include_sub_accounts: false,
            },
        ),
        Err(AddressBookError::BundleNotFound(_))
    ));

    assert!(
        store
            .set_bundle_pinned(&created.id, false)
            .expect("unpin bundle")
    );
    let unpinned_edit = store
        .update_bundle(
            &created.id,
            BundleEdit {
                name: SmolStr::new("Desk Alpha Final"),
                color_slot: 3,
                members: vec![addr(1)],
                include_sub_accounts: false,
            },
        )
        .expect("update unpinned bundle");
    assert!(!unpinned_edit.pinned);
    assert_eq!(unpinned_edit.color_slot, 3);
    assert_eq!(
        store.load().document.bundle(&second.id).unwrap().color_slot,
        5
    );
}

#[test]
fn bundle_validation_and_limits() {
    let store = HyperliquidAddressBookStore::in_memory_empty();
    store.add_wallet(WalletDraft::new(addr(1))).expect("add");
    assert!(matches!(
        store.create_bundle(BundleDraft {
            name: SmolStr::new("   "),
            color_slot: 0,
            members: vec![addr(1)],
            include_sub_accounts: false,
        }),
        Err(AddressBookError::InvalidBundleName)
    ));

    for i in 0..MAX_BUNDLES {
        store
            .create_bundle(BundleDraft {
                name: SmolStr::new(format!("Bundle {i}")),
                color_slot: i as u8,
                members: vec![addr(1)],
                include_sub_accounts: false,
            })
            .expect("create bundle");
    }
    assert!(matches!(
        store.create_bundle(BundleDraft {
            name: SmolStr::new("Overflow"),
            color_slot: 0,
            members: vec![addr(1)],
            include_sub_accounts: false,
        }),
        Err(AddressBookError::BundleLimitReached { max: MAX_BUNDLES })
    ));
    assert!(matches!(
        store.update_bundle(
            &BundleId::new_static("missing"),
            BundleEdit {
                name: SmolStr::new("X"),
                color_slot: 0,
                members: vec![],
                include_sub_accounts: false,
            },
        ),
        Err(AddressBookError::BundleNotFound(_))
    ));
}

#[test]
fn set_alerts_enabled_updates_bumps_generation_and_persists() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("hyperliquid_wallets.json");
    let wakes = Arc::new(AtomicUsize::new(0));
    let wakes_clone = Arc::clone(&wakes);
    let dispatcher = Dispatcher::new();
    dispatcher.attach_waker(Arc::new(move || {
        wakes_clone.fetch_add(1, Ordering::Relaxed);
    }));

    {
        let (store, recovery) = HyperliquidAddressBookStore::open_at(path.clone()).expect("open");
        assert!(recovery.is_none());
        let _guard = store.register_waker(dispatcher);
        let mut rx = store.subscribe();
        store
            .add_wallet(WalletDraft::new(addr(3)))
            .expect("add wallet");
        assert!(rx.has_changed().unwrap());
        let _ = rx.borrow_and_update();

        let gen_after_add = store.generation();
        let wakes_after_add = wakes.load(Ordering::Relaxed);

        let noop = store
            .set_alerts_enabled(addr(3), true)
            .expect("noop set true");
        assert!(noop.alerts_enabled);
        assert_eq!(store.generation(), gen_after_add);
        assert_eq!(wakes.load(Ordering::Relaxed), wakes_after_add);
        assert!(!rx.has_changed().unwrap());

        let muted = store
            .set_alerts_enabled(addr(3), false)
            .expect("mute alerts");
        assert!(!muted.alerts_enabled);
        assert_eq!(store.generation(), gen_after_add + 1);
        assert_eq!(wakes.load(Ordering::Relaxed), wakes_after_add + 1);
        assert!(rx.has_changed().unwrap());
        let _ = rx.borrow_and_update();

        assert!(matches!(
            store.set_alerts_enabled(addr(99), false),
            Err(AddressBookError::WalletNotFound(a)) if a == addr(99)
        ));

        store.flush_blocking().expect("flush");
        store.shutdown().expect("shutdown");
    }

    {
        let (reloaded, recovery) =
            HyperliquidAddressBookStore::open_at(path.clone()).expect("reload");
        assert!(recovery.is_none());
        let w = reloaded.load().document.wallet(addr(3)).cloned().unwrap();
        assert!(!w.alerts_enabled);

        let gen_before = reloaded.generation();
        let unmuted = reloaded
            .set_alerts_enabled(addr(3), true)
            .expect("unmute alerts");
        assert!(unmuted.alerts_enabled);
        assert_eq!(reloaded.generation(), gen_before + 1);
        reloaded.flush_blocking().expect("flush");
        reloaded.shutdown().expect("shutdown");
    }

    {
        let (reloaded2, _) = HyperliquidAddressBookStore::open_at(path).expect("reload 2");
        assert!(
            reloaded2
                .load()
                .document
                .wallet(addr(3))
                .unwrap()
                .alerts_enabled
        );
        reloaded2.shutdown().expect("shutdown");
    }
}

#[test]
fn file_persistence_roundtrip_and_corrupt_recovery_and_wakers() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("hyperliquid_wallets.json");
    let wakes = Arc::new(AtomicUsize::new(0));
    let wakes_clone = Arc::clone(&wakes);
    let dispatcher = Dispatcher::new();
    dispatcher.attach_waker(Arc::new(move || {
        wakes_clone.fetch_add(1, Ordering::Relaxed);
    }));

    {
        let (store, recovery) = HyperliquidAddressBookStore::open_at(path.clone()).expect("open");
        assert!(recovery.is_none());
        let _guard = store.register_waker(dispatcher);
        let rx = store.subscribe();
        let mut draft = WalletDraft::new(addr(7));
        draft.alias = SmolStr::new("Whale Alpha");
        draft.tags = parse_tags_csv("whale, fund, WHALE");
        store.add_wallet(draft).expect("add");
        assert_eq!(wakes.load(Ordering::Relaxed), 1);
        assert!(rx.has_changed().unwrap());
        store
            .update_wallet(
                addr(7),
                WalletEdit {
                    alias: SmolStr::new("Whale Beta"),
                    note: SmolStr::new("Watches BTC"),
                    tags: vec![SmolStr::new("btc")],
                    color_slot: 14,
                    alerts_enabled: false,
                },
            )
            .expect("edit");
        store.flush_blocking().expect("flush");
        store.shutdown().expect("shutdown");
    }

    {
        let (reloaded, recovery) =
            HyperliquidAddressBookStore::open_at(path.clone()).expect("reload");
        assert!(recovery.is_none());
        let w = reloaded.load().document.wallet(addr(7)).cloned().unwrap();
        assert_eq!(w.alias.as_str(), "Whale Beta");
        assert_eq!(w.color_slot, 14 % 9);
        assert!(!w.alerts_enabled);
        reloaded.shutdown().expect("shutdown");
    }

    fs::write(&path, b"{not-valid-json").expect("corrupt file");
    let (recovered, info) = HyperliquidAddressBookStore::open_at(path).expect("recover");
    let info = info.expect("recovery info");
    assert!(info.backup_path.exists());
    assert!(recovered.load().document.wallets.is_empty());
    recovered.shutdown().expect("shutdown");
}

#[test]
fn document_normalize_clamps_excess_ws_and_rejects_bad_schema() {
    let mut bad = AddressBookDocument {
        schema_version: ADDRESS_BOOK_SCHEMA_VERSION + 1,
        wallets: Vec::new(),
        bundles: Vec::new(),
    };
    assert!(matches!(
        bad.validate_and_normalize(),
        Err(AddressBookError::UnsupportedSchema { .. })
    ));

    let mut doc = AddressBookDocument::default();
    for i in 1..=12u8 {
        doc.wallets.push(WalletEntry {
            address: addr(i),
            alias: SmolStr::new("A".repeat(40)),
            note: SmolStr::default(),
            tags: Vec::new(),
            color_slot: 20,
            pinned: false,
            stream_mode: WalletStreamMode::RealtimeWs,
            alerts_enabled: true,
            created_at_ms: 0,
        });
    }
    doc.validate_and_normalize().expect("normalize");
    assert_eq!(doc.permanent_ws_count(), 8);
    assert_eq!(doc.rest_wallet_count(), 4);
    assert_eq!(doc.rest_capacity(), MAX_WALLETS - 8);
    assert_eq!(doc.wallets[0].alias.chars().count(), MAX_ALIAS_CHARS);
    assert_eq!(doc.wallets[0].color_slot, 20 % 9);
}

#[test]
fn parse_single_evm_address_strict_validation() {
    let expected = addr(1);
    let lower = expected.to_hex();
    let upper = lower.to_uppercase();
    let mixed_0x = format!("0x{}", &upper[2..]);
    let upper_0x = format!("0X{}", &lower[2..]);

    assert_eq!(parse_single_evm_address(&lower).unwrap(), expected);
    assert_eq!(parse_single_evm_address(&upper).unwrap(), expected);
    assert_eq!(parse_single_evm_address(&mixed_0x).unwrap(), expected);
    assert_eq!(parse_single_evm_address(&upper_0x).unwrap(), expected);
    assert_eq!(
        parse_single_evm_address(&format!("  {lower}  ")).unwrap(),
        expected
    );
    assert_eq!(
        parse_single_evm_address(&format!("\t {upper} \t")).unwrap(),
        expected
    );

    let a2 = addr(2).to_hex();
    let invalid_cases = [
        "".to_owned(),
        "   ".to_owned(),
        "0x".to_owned(),
        lower[2..].to_owned(),
        lower[..41].to_owned(),
        format!("{lower}a"),
        format!("{}g", &lower[..41]),
        format!("{lower}\n"),
        format!("\n{lower}"),
        format!("{lower}\r\n"),
        format!("{lower}\n{a2}"),
        format!("{lower}\r\n{a2}"),
        format!("{lower}, Desk One"),
        format!("{lower},{a2}"),
        format!("{lower};{a2}"),
        format!("{lower};"),
        format!("{lower} Desk One"),
        format!("{lower}\tDesk One"),
        format!("{} {}", &lower[..22], &lower[22..]),
        "not-an-address".to_owned(),
    ];
    for raw in invalid_cases {
        assert!(
            matches!(
                parse_single_evm_address(&raw),
                Err(AddressBookError::InvalidAddress)
            ),
            "expected InvalidAddress for {raw:?}"
        );
    }
}

#[test]
fn membership_gen_separates_metadata_and_order_from_membership_and_reorders_within_band() {
    let store = HyperliquidAddressBookStore::in_memory_empty();
    assert_eq!(store.generation(), 1);
    assert_eq!(store.membership_gen(), 1);

    for i in 1..=4u8 {
        store.add_wallet(WalletDraft::new(addr(i))).expect("add");
    }
    let m_after_adds = store.membership_gen();
    let g_after_adds = store.generation();
    assert_eq!(m_after_adds, 5);
    assert_eq!(g_after_adds, 5);

    assert!(store.set_pinned(addr(1), true).expect("pin w1"));
    assert!(store.set_pinned(addr(2), true).expect("pin w2"));
    assert_eq!(store.membership_gen(), m_after_adds);
    assert_eq!(store.generation(), g_after_adds + 2);

    let g_before_edit = store.generation();
    store
        .update_wallet(
            addr(1),
            WalletEdit {
                alias: SmolStr::new_static("Desk One"),
                note: SmolStr::new_static("note"),
                tags: vec![SmolStr::new_static("whale")],
                color_slot: 3,
                alerts_enabled: false,
            },
        )
        .expect("edit wallet");
    assert_eq!(store.generation(), g_before_edit + 1);
    assert_eq!(store.membership_gen(), m_after_adds);

    let g_before_reorder = store.generation();
    assert!(
        store
            .reorder_wallet_within_band(addr(2), addr(1), ReorderPlacement::Before)
            .expect("reorder pinned")
    );
    assert_eq!(store.generation(), g_before_reorder + 1);
    assert_eq!(store.membership_gen(), m_after_adds);
    assert_eq!(
        store.load().document.wallets[0].address,
        addr(2),
        "w2 moved before w1"
    );

    assert!(
        !store
            .reorder_wallet_within_band(addr(2), addr(1), ReorderPlacement::Before)
            .expect("noop already before")
    );
    assert!(
        !store
            .reorder_wallet_within_band(addr(1), addr(3), ReorderPlacement::After)
            .expect("cross-band rejected")
    );
    assert!(
        store
            .reorder_wallet_within_band(addr(3), addr(4), ReorderPlacement::After)
            .expect("reorder unpinned")
    );
    assert_eq!(store.membership_gen(), m_after_adds);
    assert!(matches!(
        store.reorder_wallet_within_band(addr(99), addr(1), ReorderPlacement::Before),
        Err(AddressBookError::WalletNotFound(_))
    ));

    let b1 = store
        .create_bundle(BundleDraft {
            name: SmolStr::new_static("Alpha"),
            color_slot: 1,
            members: vec![addr(1)],
            include_sub_accounts: false,
        })
        .expect("b1");
    let b2 = store
        .create_bundle(BundleDraft {
            name: SmolStr::new_static("Beta"),
            color_slot: 2,
            members: vec![addr(2)],
            include_sub_accounts: false,
        })
        .expect("b2");
    let m_after_bundles = store.membership_gen();
    assert_eq!(m_after_bundles, m_after_adds + 2);

    store
        .update_bundle(
            &b1.id,
            BundleEdit {
                name: SmolStr::new_static("Alpha Renamed"),
                color_slot: 4,
                members: vec![addr(1)],
                include_sub_accounts: false,
            },
        )
        .expect("rename only");
    assert_eq!(store.membership_gen(), m_after_bundles);

    store
        .update_bundle(
            &b1.id,
            BundleEdit {
                name: SmolStr::new_static("Alpha Renamed"),
                color_slot: 4,
                members: vec![addr(1), addr(3)],
                include_sub_accounts: false,
            },
        )
        .expect("member change");
    assert_eq!(store.membership_gen(), m_after_bundles + 1);

    let m_before_sub_toggle = store.membership_gen();
    store
        .update_bundle(
            &b1.id,
            BundleEdit {
                name: SmolStr::new_static("Alpha Renamed"),
                color_slot: 4,
                members: vec![addr(1), addr(3)],
                include_sub_accounts: true,
            },
        )
        .expect("include_sub_accounts change");
    assert_eq!(store.membership_gen(), m_before_sub_toggle + 1);

    let m_before_breorder = store.membership_gen();
    assert!(
        store
            .reorder_bundle_within_band(&b2.id, &b1.id, ReorderPlacement::Before)
            .expect("reorder bundle")
    );
    assert_eq!(store.membership_gen(), m_before_breorder);
    assert_eq!(store.load().document.bundles[0].id, b2.id);

    assert!(store.set_bundle_pinned(&b1.id, true).expect("pin b1"));
    assert!(
        !store
            .reorder_bundle_within_band(&b1.id, &b2.id, ReorderPlacement::Before)
            .expect("cross-band bundle rejected")
    );
    assert_eq!(store.membership_gen(), m_before_breorder);

    let m_before_mode = store.membership_gen();
    assert!(
        store
            .set_stream_mode(addr(1), WalletStreamMode::RestPoll)
            .expect("downgrade")
    );
    assert_eq!(store.membership_gen(), m_before_mode + 1);
    let snap = store.swap_ws_slot(addr(1), addr(2)).expect("swap");
    assert_eq!(snap.membership_gen, m_before_mode + 2);
    assert_eq!(store.membership_gen(), m_before_mode + 2);

    store.delete_bundle(&b2.id).expect("delete b2");
    assert_eq!(store.membership_gen(), m_before_mode + 3);
    store.remove_wallet(addr(4)).expect("remove w4");
    assert_eq!(store.membership_gen(), m_before_mode + 4);
}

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
    ADDRESS_BOOK_SCHEMA_VERSION, AddressBookDocument, AddressBookError, BundleDraft, BundleId,
    HyperliquidAddressBookStore, MAX_ALIAS_CHARS, MAX_BUNDLES, MAX_REALTIME_WS_SLOTS, MAX_WALLETS,
    WalletDraft, WalletEdit, WalletEntry, WalletStreamMode, parse_batch_wallet_lines,
    parse_tags_csv,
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
    assert_eq!(store.load().document.permanent_ws_count(), 8);

    assert!(store.set_pinned(addr(10), true).expect("pin rest wallet"));
    let snap = store.load();
    let w10 = snap.document.wallet(addr(10)).expect("wallet 10");
    assert!(w10.pinned);
    assert_eq!(w10.stream_mode, WalletStreamMode::RestPoll);
    assert_eq!(snap.document.permanent_ws_count(), 8);

    assert!(store.set_pinned(addr(1), true).expect("pin ws wallet"));
    assert!(store.set_pinned(addr(1), false).expect("unpin ws wallet"));
    {
        let snap1 = store.load();
        let w1 = snap1.document.wallet(addr(1)).expect("wallet 1");
        assert!(!w1.pinned);
        assert_eq!(w1.stream_mode, WalletStreamMode::RealtimeWs);

        let sorted = snap1.document.sorted_wallets_for_sidebar();
        assert_eq!(sorted[0].address, addr(10));
    }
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
    assert_eq!(snap.document.permanent_ws_count(), 8);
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
    assert_eq!(store.load().document.permanent_ws_count(), 7);
    assert!(
        store
            .set_stream_mode(addr(10), WalletStreamMode::RealtimeWs)
            .expect("upgrade into free slot")
    );
    assert_eq!(store.load().document.permanent_ws_count(), 8);
}

#[test]
fn wallet_cap_50_and_batch_import_and_bundle_cleanup_on_remove() {
    let store = HyperliquidAddressBookStore::in_memory_empty();
    let drafts: Vec<WalletDraft> = (1..=55u8).map(|i| WalletDraft::new(addr(i))).collect();
    let report = store.add_wallets_batch(drafts);
    assert_eq!(report.added.len(), MAX_WALLETS);
    assert_eq!(report.skipped_limit, 5);
    assert_eq!(report.skipped_duplicates, 0);
    assert_eq!(store.load().document.permanent_ws_count(), 8);

    let dup_report = store.add_wallets_batch(vec![WalletDraft::new(addr(1))]);
    assert_eq!(dup_report.skipped_duplicates, 1);

    let bundle = store
        .upsert_bundle(BundleDraft {
            id: None,
            name: SmolStr::new("Core Whales"),
            color_slot: 2,
            pinned: true,
            members: vec![addr(1), addr(2), addr(1), addr(99)],
            include_sub_accounts: true,
        })
        .expect("create bundle");
    assert_eq!(bundle.members, vec![addr(1), addr(2)]);

    store.remove_wallet(addr(1)).expect("remove wallet 1");
    let updated_bundle = store.load().document.bundle(&bundle.id).cloned().unwrap();
    assert_eq!(updated_bundle.members, vec![addr(2)]);

    store.delete_bundle(&bundle.id).expect("delete bundle");
    assert!(store.load().document.bundles.is_empty());
}

#[test]
fn bundle_validation_and_limits() {
    let store = HyperliquidAddressBookStore::in_memory_empty();
    store.add_wallet(WalletDraft::new(addr(1))).expect("add");
    assert!(matches!(
        store.upsert_bundle(BundleDraft {
            id: None,
            name: SmolStr::new("   "),
            color_slot: 0,
            pinned: false,
            members: vec![addr(1)],
            include_sub_accounts: false,
        }),
        Err(AddressBookError::InvalidBundleName)
    ));

    for i in 0..MAX_BUNDLES {
        store
            .upsert_bundle(BundleDraft {
                id: None,
                name: SmolStr::new(format!("Bundle {i}")),
                color_slot: i as u8,
                pinned: false,
                members: vec![addr(1)],
                include_sub_accounts: false,
            })
            .expect("create bundle");
    }
    assert!(matches!(
        store.upsert_bundle(BundleDraft {
            id: None,
            name: SmolStr::new("Overflow"),
            color_slot: 0,
            pinned: false,
            members: vec![addr(1)],
            include_sub_accounts: false,
        }),
        Err(AddressBookError::BundleLimitReached { max: MAX_BUNDLES })
    ));
    assert!(matches!(
        store.upsert_bundle(BundleDraft {
            id: Some(BundleId::new_static("missing")),
            name: SmolStr::new("X"),
            color_slot: 0,
            pinned: false,
            members: vec![],
            include_sub_accounts: false,
        }),
        Err(AddressBookError::BundleNotFound(_))
    ));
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
    assert_eq!(doc.wallets[0].alias.chars().count(), MAX_ALIAS_CHARS);
    assert_eq!(doc.wallets[0].color_slot, 20 % 9);
}

#[test]
fn batch_parser_handles_mixed_case_aliases_and_invalid_lines() {
    let a1 = addr(1).to_hex().to_uppercase().replace("0X", "0x");
    let a2 = addr(2).to_hex();
    let input = format!("{a1}, Desk One\n{a1}, Duplicate\n{a2} Desk Two\nnot-an-address\n");
    let parsed = parse_batch_wallet_lines(&input, 1234);
    assert_eq!(parsed.drafts.len(), 2);
    assert_eq!(parsed.drafts[0].alias.as_str(), "Desk One");
    assert_eq!(parsed.drafts[1].alias.as_str(), "Desk Two");
    assert_eq!(parsed.invalid_lines.len(), 1);
}

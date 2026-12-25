use data_core::time::UnixMillis;
use kytrix_model::domains::{XSelection, XSelectionStatus};
use proptest::prelude::*;
use smol_str::SmolStr;
use widget::persistence::{
    VersionedWidgetConfig, WidgetConfig, WidgetConfigSchemaVersion, decode_or_default,
};

use super::config::*;

fn make_selection(id: u64) -> XSelection {
    XSelection {
        x_user_id: id,
        status: XSelectionStatus::Active,
        swaps_used_30d: 0,
        swaps_limit_30d: 30,
        created_at_ms: UnixMillis::ZERO,
        updated_at_ms: UnixMillis::ZERO,
        profile: None,
    }
}

#[test]
fn schema_version_and_defaults_match_v2_contract() {
    assert_eq!(
        XFeedConfig::SCHEMA_VERSION,
        WidgetConfigSchemaVersion::new(2)
    );
    let cfg = XFeedConfig::default();
    assert_eq!(cfg.account_scope, AccountScope::All);
    assert!(cfg.vip_accounts.is_empty());
    assert!(cfg.muted_accounts.is_empty());
    assert!(cfg.content_mask.show_reposts());
    assert!(cfg.content_mask.show_quotes());
    assert!(!cfg.content_mask.media_only());
    assert!(!cfg.content_mask.vip_only());
    assert!(cfg.content_mask.is_default());
    assert!(cfg.highlight_keywords.is_empty());
    assert!(cfg.discard_keywords.is_empty());
    assert!(!cfg.match_highlight_only);
    assert_eq!(cfg.layout_mode, FeedLayoutMode::Card);
    assert_eq!(cfg.media_display, MediaDisplayMode::Show);
    assert_eq!(cfg.time_display, TimeDisplayMode::Relative);
    assert!(!cfg.auto_translate);
    assert!(cfg.alerts.sound_enabled);
    assert!(cfg.alerts.toast_enabled);
    assert_eq!(cfg.alerts.scope, AlertScope::VipAndKeywordOnly);
    assert_eq!(cfg.active_filter_count(), 0);
    assert!(!cfg.has_active_filters());
}

#[test]
fn v1_payload_falls_back_to_v2_default_via_decode_or_default() {
    let v1 = VersionedWidgetConfig {
        schema_version: WidgetConfigSchemaVersion::V1,
        payload: "{}".to_owned(),
    };
    assert!(v1.decode::<XFeedConfig>().is_none());
    let decoded = decode_or_default::<XFeedConfig>(Some(v1));
    assert_eq!(decoded, XFeedConfig::default());
}

#[test]
fn round_trip_and_normalize_enforce_bounds_and_dedup() {
    let mut cfg = XFeedConfig {
        account_scope: AccountScope::Selected((0..600).chain(std::iter::once(5)).collect()),
        vip_accounts: (1..=600).chain(std::iter::once(1)).collect(),
        muted_accounts: (10..=600).chain(std::iter::once(10)).collect(),
        content_mask: ContentFilterMask::from_bits(0xFF),
        highlight_keywords: vec![
            SmolStr::new_static("  BTC "),
            SmolStr::new_static(""),
            SmolStr::new_static("btc"),
            SmolStr::new("中".repeat(30)),
        ],
        discard_keywords: (0..40).map(|i| SmolStr::new(format!("kw_{i}"))).collect(),
        match_highlight_only: true,
        layout_mode: FeedLayoutMode::CompactWire,
        media_display: MediaDisplayMode::Collapsed,
        time_display: TimeDisplayMode::Absolute,
        auto_translate: true,
        alerts: AlertConfig {
            sound_enabled: false,
            toast_enabled: true,
            scope: AlertScope::AllMatched,
        },
    };
    cfg.normalize();

    match &cfg.account_scope {
        AccountScope::Selected(ids) => assert_eq!(ids.len(), MAX_SCOPED_ACCOUNTS),
        AccountScope::All => panic!("expected Selected"),
    }
    assert_eq!(cfg.vip_accounts.len(), MAX_VIP_ACCOUNTS);
    assert_eq!(cfg.muted_accounts.len(), MAX_MUTED_ACCOUNTS);
    assert_eq!(cfg.content_mask.bits(), 0x0F);
    assert_eq!(cfg.highlight_keywords.len(), 2);
    assert_eq!(cfg.highlight_keywords[0], "BTC");
    assert!(cfg.highlight_keywords[1].len() <= MAX_KEYWORD_BYTES);
    assert!(std::str::from_utf8(cfg.highlight_keywords[1].as_bytes()).is_ok());
    assert_eq!(cfg.discard_keywords.len(), MAX_KEYWORDS);

    let encoded = VersionedWidgetConfig::encode(&cfg).expect("encode");
    assert_eq!(encoded.schema_version, WidgetConfigSchemaVersion::new(2));
    let decoded = encoded.decode::<XFeedConfig>().expect("decode");
    assert_eq!(decoded, cfg);
}

#[test]
fn filter_counts_reset_and_reconcile_selections_behave_consistently() {
    let mut cfg = XFeedConfig::default();
    cfg.set_single_author_scope(10);
    cfg.content_mask = ContentFilterMask::EMPTY.with(ContentFilterMask::MEDIA_ONLY);
    cfg.content_mask = cfg.content_mask.with(ContentFilterMask::VIP_ONLY);
    assert!(cfg.toggle_vip(10));
    assert!(cfg.toggle_muted(20));
    assert!(cfg.add_highlight_keyword("ETF"));
    assert!(!cfg.add_highlight_keyword("etf"));
    assert!(cfg.add_discard_keyword("airdrop"));
    cfg.match_highlight_only = true;
    cfg.layout_mode = FeedLayoutMode::CompactWire;
    cfg.media_display = MediaDisplayMode::Collapsed;
    cfg.time_display = TimeDisplayMode::Absolute;
    cfg.auto_translate = true;
    cfg.alerts.scope = AlertScope::Off;

    assert_eq!(cfg.active_filter_count(), 9);
    assert!(cfg.has_active_filters());

    assert!(cfg.reconcile_selections(&[make_selection(10)]));
    assert!(!cfg.is_muted(20));
    assert!(cfg.is_vip(10));
    assert_eq!(cfg.account_scope, AccountScope::Selected(vec![10]));

    assert!(cfg.reconcile_selections(&[]));
    assert_eq!(cfg.account_scope, AccountScope::All);
    assert!(!cfg.is_vip(10));

    cfg.reset_filters();
    assert_eq!(cfg.active_filter_count(), 0);
    assert!(!cfg.has_active_filters());
    assert_eq!(cfg.layout_mode, FeedLayoutMode::CompactWire);
    assert_eq!(cfg.media_display, MediaDisplayMode::Collapsed);
    assert_eq!(cfg.time_display, TimeDisplayMode::Absolute);
    assert!(cfg.auto_translate);
    assert_eq!(cfg.alerts.scope, AlertScope::Off);
}

#[test]
fn keyword_helpers_and_mask_ops_handle_edge_cases() {
    let mut cfg = XFeedConfig::default();
    assert!(!cfg.add_highlight_keyword("   "));
    assert!(cfg.add_highlight_keyword("Solana"));
    assert!(cfg.remove_highlight_keyword("solana"));
    assert!(!cfg.remove_highlight_keyword("solana"));

    let m = (ContentFilterMask::REPOSTS | ContentFilterMask::MEDIA_ONLY)
        .toggle(ContentFilterMask::REPOSTS)
        .set(ContentFilterMask::VIP_ONLY, true)
        .set(ContentFilterMask::MEDIA_ONLY, false);
    assert!(!m.show_reposts());
    assert!(!m.media_only());
    assert!(m.vip_only());
    assert_eq!(
        (ContentFilterMask::REPOSTS & ContentFilterMask::DEFAULT),
        ContentFilterMask::REPOSTS
    );
}

proptest! {
    #[test]
    fn prop_normalize_keywords_respects_bounds_and_utf8(
        raw in prop::collection::vec(".{0,120}", 0..48),
        ids in prop::collection::vec(0_u64..1_000, 0..600)
    ) {
        let mut cfg = XFeedConfig {
            account_scope: AccountScope::Selected(ids.clone()),
            vip_accounts: ids.clone(),
            muted_accounts: ids,
            highlight_keywords: raw.iter().map(SmolStr::new).collect(),
            discard_keywords: raw.iter().map(SmolStr::new).collect(),
            content_mask: ContentFilterMask::from_bits(0xFF),
            ..XFeedConfig::default()
        };
        cfg.normalize();

        prop_assert!(cfg.highlight_keywords.len() <= MAX_KEYWORDS);
        prop_assert!(cfg.discard_keywords.len() <= MAX_KEYWORDS);
        prop_assert!(cfg.vip_accounts.len() <= MAX_VIP_ACCOUNTS);
        prop_assert!(cfg.muted_accounts.len() <= MAX_MUTED_ACCOUNTS);
        for kw in &cfg.highlight_keywords {
            prop_assert!(!kw.trim().is_empty());
            prop_assert!(kw.len() <= MAX_KEYWORD_BYTES);
        }
        if let AccountScope::Selected(scoped) = &cfg.account_scope {
            prop_assert!(!scoped.is_empty());
            prop_assert!(scoped.len() <= MAX_SCOPED_ACCOUNTS);
        }
    }
}

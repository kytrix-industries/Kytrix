use data_core::time::UnixMillis;
use kytrix_model::domains::{NewsItem, NewsKind, NewsSource};
use proptest::prelude::*;
use smol_str::SmolStr;
use widget::persistence::{
    VersionedWidgetConfig, WidgetConfig, WidgetConfigSchemaVersion, decode_or_default,
};

use super::config::*;

fn sample_item(id: &str) -> NewsItem {
    NewsItem {
        id: SmolStr::new(id),
        kind: NewsKind::Crypto,
        source: NewsSource::Telegram,
        channel: Some(SmolStr::new_static("WatcherGuru")),
        title: Some(SmolStr::new_static("Headline")),
        content: SmolStr::new_static("Body"),
        url: None,
        published_at_ms: UnixMillis::new(1_750_000_000_000).expect("ts"),
    }
}

#[test]
fn schema_v2_defaults_and_mask_operations_match_contract() {
    assert_eq!(
        NewsConfig::SCHEMA_VERSION,
        WidgetConfigSchemaVersion::new(2)
    );
    assert_eq!(NEWS_WIDGET_ID, "kytrix.news");

    let cfg = NewsConfig::default();
    assert!(cfg.categories.is_all());
    assert!(cfg.sources.is_all());
    assert!(cfg.selected_channels.is_empty());
    assert!(cfg.blocked_channels.is_empty());
    assert!(cfg.watch_keywords.is_empty());
    assert!(cfg.excluded_keywords.is_empty());
    assert!(!cfg.only_bookmarked);
    assert!(!cfg.only_priority);
    assert!(cfg.dedup_enabled);
    assert_eq!(cfg.view_mode, NewsViewMode::Feed);
    assert!(!cfg.auto_translate);
    assert!(cfg.alerts.sound_enabled);
    assert!(cfg.alerts.toast_enabled);
    assert_eq!(cfg.alerts.scope, NewsAlertScope::AllMatched);
    assert!(cfg.alerts.breaking_enabled);
    assert!((cfg.splitter_ratio - DEFAULT_SPLITTER_RATIO).abs() < 1e-6);
    assert_eq!(cfg.active_filter_count(), 0);

    let cats = CategoryMask::ALL
        .without(NewsKind::General)
        .toggle(NewsKind::Crypto)
        .with(NewsKind::Crypto);
    assert!(!cats.contains(NewsKind::General));
    assert!(cats.contains(NewsKind::Crypto));
    assert!(cats.contains(NewsKind::Political));
    assert!(!CategoryMask::EMPTY.with(NewsKind::General).is_empty());

    let srcs = SourceMask::ALL
        .without(NewsSource::Telegram)
        .toggle(NewsSource::FinancialJuice)
        .with(NewsSource::FinancialJuice);
    assert!(!srcs.contains(NewsSource::Telegram));
    assert!(srcs.contains(NewsSource::FinancialJuice));
    assert!(!SourceMask::EMPTY.with(NewsSource::Telegram).is_empty());
}

#[test]
fn v2_json_roundtrip_excludes_session_fields_and_rejects_v1() {
    let mut cfg = NewsConfig {
        categories: CategoryMask::CRYPTO,
        sources: SourceMask::TELEGRAM,
        selected_channels: vec![SmolStr::new_static("watcherguru")],
        blocked_channels: vec![SmolStr::new_static("spam")],
        watch_keywords: vec![SmolStr::new_static("fed")],
        excluded_keywords: vec![SmolStr::new_static("sponsored")],
        only_bookmarked: true,
        only_priority: true,
        dedup_enabled: false,
        view_mode: NewsViewMode::Headlines,
        auto_translate: true,
        alerts: NewsAlertConfig {
            sound_enabled: false,
            toast_enabled: true,
            scope: NewsAlertScope::PriorityOnly,
            breaking_enabled: false,
        },
        splitter_ratio: 0.72,
    };
    cfg.normalize();
    assert_eq!(cfg.active_filter_count(), 8);

    let encoded = VersionedWidgetConfig::encode(&cfg).expect("encode");
    assert_eq!(encoded.schema_version, WidgetConfigSchemaVersion::new(2));
    assert!(!encoded.payload.contains("bookmarked_ids"));
    assert!(!encoded.payload.contains("paused"));
    assert!(!encoded.payload.contains("search_query"));
    assert!(!encoded.payload.contains("scroll_y"));
    assert!(!encoded.payload.contains("selected_wire_id"));

    let decoded = encoded.decode::<NewsConfig>().expect("decode v2");
    assert_eq!(decoded, cfg);

    let legacy_v1 = VersionedWidgetConfig {
        schema_version: WidgetConfigSchemaVersion::V1,
        payload: r#"{"sound":false}"#.to_owned(),
    };
    assert!(legacy_v1.decode::<NewsConfig>().is_none());
    let fallback = decode_or_default::<NewsConfig>(Some(legacy_v1));
    assert_eq!(fallback, NewsConfig::default());

    cfg.reset_filters();
    assert_eq!(cfg.active_filter_count(), 0);
    assert!(cfg.dedup_enabled);
}

#[test]
fn keyword_and_channel_helpers_and_warm_normalization_work() {
    let mut cfg = NewsConfig::default();
    assert!(cfg.add_watch_keyword("  BTC  "));
    assert!(!cfg.add_watch_keyword("btc"));
    assert!(!cfg.add_watch_keyword("   "));
    assert!(cfg.remove_watch_keyword("BTC"));
    assert!(!cfg.remove_watch_keyword("btc"));

    assert!(cfg.add_excluded_keyword("  Airdrop "));
    assert!(!cfg.add_excluded_keyword("airdrop"));
    assert!(cfg.remove_excluded_keyword("AIRDROP"));

    assert!(cfg.block_channel("  @SpamChan "));
    assert!(!cfg.block_channel("@spamchan"));
    assert!(cfg.unblock_channel("@SPAMCHAN"));

    for i in 0..(MAX_WATCH_KEYWORDS + 5) {
        assert!(cfg.add_watch_keyword(&format!("kw_{i}")));
    }
    assert_eq!(cfg.watch_keywords.len(), MAX_WATCH_KEYWORDS);

    let mut warm = NewsWarm {
        account_id: SmolStr::new_static("acct_1"),
        items: (0..250).map(|i| sample_item(&format!("id_{i}"))).collect(),
        bookmarked_ids: vec![
            SmolStr::new_static("id_1"),
            SmolStr::new_static(""),
            SmolStr::new_static("id_1"),
        ],
        selected_wire_id: Some(SmolStr::new_static("id_1")),
        scroll_y: f32::NAN,
        paused: true,
        search_query: SmolStr::new_static("btc"),
    };
    warm.normalize();
    assert_eq!(warm.items.len(), WARM_MAX_ITEMS);
    assert_eq!(warm.bookmarked_ids, vec![SmolStr::new_static("id_1")]);
    assert_eq!(warm.scroll_y, 0.0);
}

proptest! {
    #[test]
    fn prop_normalize_is_idempotent_and_bounds_all_fields(
        cat_bits in any::<u8>(),
        src_bits in any::<u8>(),
        splitter in prop::num::f32::ANY,
        watch in prop::collection::vec(".{0,80}", 0..80),
        excluded in prop::collection::vec(".{0,80}", 0..80),
        blocked in prop::collection::vec(".{0,80}", 0..140),
        selected in prop::collection::vec(".{0,80}", 0..140),
        only_bookmarked in any::<bool>(),
        only_priority in any::<bool>(),
        dedup_enabled in any::<bool>(),
        auto_translate in any::<bool>(),
    ) {
        let mut cfg = NewsConfig {
            categories: CategoryMask::from_bits(cat_bits),
            sources: SourceMask::from_bits(src_bits),
            selected_channels: selected.into_iter().map(SmolStr::new).collect(),
            blocked_channels: blocked.into_iter().map(SmolStr::new).collect(),
            watch_keywords: watch.into_iter().map(SmolStr::new).collect(),
            excluded_keywords: excluded.into_iter().map(SmolStr::new).collect(),
            only_bookmarked,
            only_priority,
            dedup_enabled,
            view_mode: NewsViewMode::Feed,
            auto_translate,
            alerts: NewsAlertConfig::default(),
            splitter_ratio: splitter,
        };
        cfg.categories = CategoryMask(cat_bits);
        cfg.sources = SourceMask(src_bits);

        cfg.normalize();
        let once = cfg.clone();
        cfg.normalize();
        prop_assert_eq!(&cfg, &once);

        prop_assert_eq!(cfg.categories.bits() & !CategoryMask::ALL.bits(), 0);
        prop_assert_eq!(cfg.sources.bits() & !SourceMask::ALL.bits(), 0);
        prop_assert!(cfg.splitter_ratio.is_finite());
        prop_assert!((MIN_SPLITTER_RATIO..=MAX_SPLITTER_RATIO).contains(&cfg.splitter_ratio));
        prop_assert!(cfg.watch_keywords.len() <= MAX_WATCH_KEYWORDS);
        prop_assert!(cfg.excluded_keywords.len() <= MAX_EXCLUDED_KEYWORDS);
        prop_assert!(cfg.blocked_channels.len() <= MAX_BLOCKED_CHANNELS);
        prop_assert!(cfg.selected_channels.len() <= MAX_SELECTED_CHANNELS);
        for kw in cfg.watch_keywords.iter().chain(cfg.excluded_keywords.iter()) {
            prop_assert!(!kw.is_empty());
            prop_assert!(kw.chars().count() <= MAX_KEYWORD_LEN);
            prop_assert_eq!(kw.as_str(), kw.to_lowercase());
        }

        let encoded = VersionedWidgetConfig::encode(&cfg).expect("encode");
        let decoded = encoded.decode::<NewsConfig>().expect("decode");
        prop_assert_eq!(decoded, cfg);
    }
}

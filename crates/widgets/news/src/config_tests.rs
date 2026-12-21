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
fn schema_v3_defaults_and_category_mask_match_contract() {
    assert_eq!(
        NewsConfig::SCHEMA_VERSION,
        WidgetConfigSchemaVersion::new(3)
    );
    assert_eq!(NEWS_WIDGET_ID, "kytrix.news");

    let cfg = NewsConfig::default();
    assert_eq!(cfg.view_mode, NewsViewMode::Feed);
    assert!(cfg.categories.is_all());
    assert!(!cfg.auto_translate);
    assert!(cfg.alerts.sound_enabled);
    assert!(cfg.alerts.toast_enabled);

    let cats = CategoryMask::ALL
        .without(NewsKind::General)
        .toggle(NewsKind::Crypto)
        .with(NewsKind::Crypto);
    assert!(!cats.contains(NewsKind::General));
    assert!(cats.contains(NewsKind::Crypto));
    assert!(cats.contains(NewsKind::Political));
    assert!(!cats.is_all());
    assert!(!CategoryMask::EMPTY.with(NewsKind::General).is_empty());
    assert!(CategoryMask::EMPTY.is_empty());
    assert_eq!(CategoryMask::from_bits(0xff), CategoryMask::ALL);
}

#[test]
fn v3_json_roundtrip_excludes_removed_and_session_fields_and_rejects_legacy_versions() {
    let mut cfg = NewsConfig {
        view_mode: NewsViewMode::Headlines,
        categories: CategoryMask::CRYPTO,
        auto_translate: true,
        alerts: NewsAlertConfig {
            sound_enabled: false,
            toast_enabled: true,
        },
    };
    cfg.normalize();

    let encoded = VersionedWidgetConfig::encode(&cfg).expect("encode");
    assert_eq!(encoded.schema_version, WidgetConfigSchemaVersion::new(3));
    for forbidden in [
        "sources",
        "selected_channels",
        "blocked_channels",
        "watch_keywords",
        "excluded_keywords",
        "only_bookmarked",
        "only_priority",
        "dedup_enabled",
        "splitter_ratio",
        "scope",
        "breaking_enabled",
        "bookmarked_ids",
        "paused",
        "search_query",
        "scroll_y",
        "selected_wire_id",
    ] {
        assert!(
            !encoded.payload.contains(forbidden),
            "unexpected field {forbidden} in payload: {}",
            encoded.payload
        );
    }

    let decoded = encoded.decode::<NewsConfig>().expect("decode v3");
    assert_eq!(decoded, cfg);

    let legacy_v2 = VersionedWidgetConfig {
        schema_version: WidgetConfigSchemaVersion::new(2),
        payload: r#"{"auto_translate":true}"#.to_owned(),
    };
    assert!(legacy_v2.decode::<NewsConfig>().is_none());
    assert_eq!(
        decode_or_default::<NewsConfig>(Some(legacy_v2)),
        NewsConfig::default()
    );

    let legacy_v1 = VersionedWidgetConfig {
        schema_version: WidgetConfigSchemaVersion::V1,
        payload: r#"{"sound":false}"#.to_owned(),
    };
    assert!(legacy_v1.decode::<NewsConfig>().is_none());
    assert_eq!(
        decode_or_default::<NewsConfig>(Some(legacy_v1)),
        NewsConfig::default()
    );
}

#[test]
fn warm_normalization_truncates_items_and_sanitizes_scroll_y() {
    let mut warm = NewsWarm {
        account_id: SmolStr::new_static("acct_1"),
        items: (0..250).map(|i| sample_item(&format!("id_{i}"))).collect(),
        selected_wire_id: Some(SmolStr::new_static("id_1")),
        scroll_y: f32::NAN,
        search_query: SmolStr::new_static("btc"),
    };
    warm.normalize();
    assert_eq!(warm.items.len(), WARM_MAX_ITEMS);
    assert_eq!(warm.scroll_y, 0.0);

    warm.scroll_y = -42.0;
    warm.normalize();
    assert_eq!(warm.scroll_y, 0.0);

    warm.scroll_y = f32::INFINITY;
    warm.normalize();
    assert_eq!(warm.scroll_y, 0.0);

    warm.scroll_y = 128.5;
    warm.normalize();
    assert_eq!(warm.scroll_y, 128.5);
}

proptest! {
    #[test]
    fn prop_category_mask_and_config_normalize_roundtrip(
        cat_bits in any::<u8>(),
        headlines in any::<bool>(),
        auto_translate in any::<bool>(),
        sound_enabled in any::<bool>(),
        toast_enabled in any::<bool>(),
    ) {
        let masked = CategoryMask::from_bits(cat_bits);
        prop_assert_eq!(masked.bits() & !CategoryMask::ALL.bits(), 0);
        prop_assert_eq!(
            masked.contains(NewsKind::General),
            (cat_bits & CategoryMask::GENERAL.bits()) != 0
        );
        prop_assert_eq!(
            masked.contains(NewsKind::Crypto),
            (cat_bits & CategoryMask::CRYPTO.bits()) != 0
        );
        prop_assert_eq!(
            masked.contains(NewsKind::Political),
            (cat_bits & CategoryMask::POLITICAL.bits()) != 0
        );
        prop_assert_eq!(masked.toggle(NewsKind::Crypto).toggle(NewsKind::Crypto), masked);

        let mut cfg = NewsConfig {
            view_mode: if headlines {
                NewsViewMode::Headlines
            } else {
                NewsViewMode::Feed
            },
            categories: CategoryMask(cat_bits),
            auto_translate,
            alerts: NewsAlertConfig {
                sound_enabled,
                toast_enabled,
            },
        };
        cfg.normalize();
        let once = cfg.clone();
        cfg.normalize();
        prop_assert_eq!(&cfg, &once);
        prop_assert_eq!(cfg.categories.bits() & !CategoryMask::ALL.bits(), 0);

        let encoded = VersionedWidgetConfig::encode(&cfg).expect("encode");
        let decoded = encoded.decode::<NewsConfig>().expect("decode");
        prop_assert_eq!(decoded, cfg);
    }
}

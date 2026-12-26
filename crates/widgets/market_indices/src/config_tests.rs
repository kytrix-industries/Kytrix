use kytrix_model::domains::LocalizedLabel;
use smol_str::{SmolStr, format_smolstr};
use widget::persistence::{VersionedWidgetConfig, WidgetConfig, WidgetConfigSchemaVersion};

use crate::config::{
    CompareAxis, HeatmapSizing, MAX_COMPARE_TOPICS, MAX_SELECTION_COUNT, MarketIndicesConfig,
    MarketIndicesView, SelectedIndexEntry, SortColumn, SortDirection, TableSort,
};

fn make_entry(code: &str) -> SelectedIndexEntry {
    SelectedIndexEntry {
        code: SmolStr::new(code),
        name: LocalizedLabel {
            en: SmolStr::new(code),
            zh: SmolStr::new(code),
        },
    }
}

#[test]
fn default_config_starts_empty_and_v3() {
    assert_eq!(
        MarketIndicesConfig::SCHEMA_VERSION,
        WidgetConfigSchemaVersion::new(3)
    );
    let cfg = MarketIndicesConfig::default();
    assert!(cfg.selection.is_empty());
    assert!(cfg.pinned.is_empty());
    assert!(cfg.compare_topics.is_empty());
    assert_eq!(cfg.view, MarketIndicesView::Grid);
    assert!(cfg.group_by_category);
    assert!(cfg.collapsed_categories.is_empty());
    assert!(cfg.sort.is_none());
    assert_eq!(cfg.heatmap_sizing, HeatmapSizing::Equal);
    assert_eq!(cfg.compare_axis, CompareAxis::Clock);
}

#[test]
fn validate_is_idempotent_and_enforces_bounds() {
    let mut cfg = MarketIndicesConfig {
        selection: vec![
            make_entry(" SPX "),
            make_entry(""),
            make_entry("SPX"),
            make_entry("NDX"),
        ],
        pinned: vec![
            SmolStr::new_static(" NDX "),
            SmolStr::new_static("NDX"),
            SmolStr::new_static("UNKNOWN"),
            SmolStr::new_static(""),
        ],
        compare_topics: vec![
            SmolStr::new_static(" SPX "),
            SmolStr::new_static("NDX"),
            SmolStr::new_static("SPX"),
            SmolStr::new_static("MISSING"),
        ],
        collapsed_categories: vec![
            SmolStr::new_static(" us "),
            SmolStr::new_static("us"),
            SmolStr::new_static(" "),
        ],
        sort: Some(TableSort {
            column: SortColumn::ChangePct,
            direction: SortDirection::Desc,
        }),
        ..Default::default()
    };

    cfg.validate();
    let snapshot = cfg.clone();
    cfg.validate();
    assert_eq!(cfg, snapshot);
    assert_eq!(cfg.selection.len(), 2);
    assert_eq!(cfg.selection[0].code, "SPX");
    assert_eq!(cfg.selection[1].code, "NDX");
    assert_eq!(cfg.pinned, vec![SmolStr::new_static("NDX")]);
    assert_eq!(
        cfg.compare_topics,
        vec![SmolStr::new_static("SPX"), SmolStr::new_static("NDX")]
    );
    assert_eq!(cfg.collapsed_categories, vec![SmolStr::new_static("us")]);
}

#[test]
fn validate_caps_selection_and_compare() {
    let mut cfg = MarketIndicesConfig::default();
    for i in 0..(MAX_SELECTION_COUNT + 20) {
        let code = format_smolstr!("IDX_{i}");
        cfg.selection.push(make_entry(&code));
        if i < MAX_COMPARE_TOPICS + 4 {
            cfg.compare_topics.push(code);
        }
    }
    cfg.validate();
    assert_eq!(cfg.selection.len(), MAX_SELECTION_COUNT);
    assert_eq!(cfg.compare_topics.len(), MAX_COMPARE_TOPICS);
}

#[test]
fn round_trip_versioned_config() {
    let mut cfg = MarketIndicesConfig {
        selection: vec![make_entry("SPX")],
        pinned: vec![SmolStr::new_static("SPX")],
        compare_topics: vec![SmolStr::new_static("SPX")],
        view: MarketIndicesView::Compare,
        group_by_category: false,
        collapsed_categories: vec![SmolStr::new_static("us")],
        sort: Some(TableSort {
            column: SortColumn::Latest,
            direction: SortDirection::Asc,
        }),
        heatmap_sizing: HeatmapSizing::VolatilityWeighted,
        compare_axis: CompareAxis::SessionProgress,
    };
    cfg.validate();
    let encoded = VersionedWidgetConfig::encode(&cfg).expect("encode");
    assert_eq!(encoded.schema_version, WidgetConfigSchemaVersion::new(3));
    let decoded = encoded.decode::<MarketIndicesConfig>().expect("decode");
    assert_eq!(decoded, cfg);
}

#[test]
fn enum_keys_and_toggles_are_consistent() {
    assert_eq!(SortDirection::Desc.toggle(), SortDirection::Asc);
    assert_eq!(SortDirection::Asc.toggle(), SortDirection::Desc);
    for v in MarketIndicesView::ALL {
        assert!(!v.i18n_key().is_empty());
    }
    for s in HeatmapSizing::ALL {
        assert!(!s.i18n_key().is_empty());
    }
    for a in CompareAxis::ALL {
        assert!(!a.i18n_key().is_empty());
    }
    assert!(!SortColumn::Name.i18n_key().is_empty());
    assert!(!SortColumn::Latest.i18n_key().is_empty());
    assert!(!SortColumn::Change.i18n_key().is_empty());
    assert!(!SortColumn::ChangePct.i18n_key().is_empty());
    assert!(!SortColumn::Status.i18n_key().is_empty());
    assert!(!SortColumn::UpdatedAt.i18n_key().is_empty());
}

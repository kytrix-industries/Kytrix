use smol_str::SmolStr;
use widget::persistence::{VersionedWidgetConfig, WidgetConfig, WidgetConfigSchemaVersion};

use crate::{
    config::{
        CompareAxis, HeatmapSizing, MAX_COMPARE_SERIES, MarketIndicesConfig, MarketIndicesSort,
        MarketIndicesSortColumn, MarketIndicesView, SortDirection,
    },
    model::{LocalizedMarketIndexName, MarketIndexTopic, SelectedMarketIndex},
};

fn sel(code: &str, name: &str) -> SelectedMarketIndex {
    SelectedMarketIndex {
        topic: MarketIndexTopic::from_code(code).expect("topic"),
        name: LocalizedMarketIndexName::new(SmolStr::new(name), SmolStr::new(name)).expect("name"),
    }
}

#[test]
fn config_v2_schema_version_and_invariant_normalization() {
    assert_eq!(
        MarketIndicesConfig::SCHEMA_VERSION,
        WidgetConfigSchemaVersion::new(2)
    );
    let topics: Vec<MarketIndexTopic> = ["SPX", "NDX", "DJI", "RUT", "VIX", "US10Y", "DXY"]
        .into_iter()
        .map(|c| MarketIndexTopic::from_code(c).expect("topic"))
        .collect();
    let selection: Vec<SelectedMarketIndex> = topics
        .iter()
        .map(|t| sel(t.code(), t.code()))
        .chain(std::iter::once(sel("SPX", "Duplicate")))
        .collect();

    let cfg = MarketIndicesConfig::new(
        selection,
        vec![
            topics[0].clone(),
            topics[0].clone(),
            MarketIndexTopic::from_code("NOT_IN_SELECTION").expect("topic"),
        ],
        topics.clone(),
        MarketIndicesView::Compare,
        false,
        vec![
            SmolStr::new_static("us"),
            SmolStr::new_static("us"),
            SmolStr::new_static("  "),
        ],
        Some(MarketIndicesSort {
            column: MarketIndicesSortColumn::ChangePercent,
            direction: SortDirection::Desc,
        }),
        HeatmapSizing::VolatilityWeighted,
        CompareAxis::SessionProgress,
    )
    .expect("valid config");

    assert_eq!(cfg.selection.len(), 7);
    assert_eq!(cfg.pinned, vec![topics[0].clone()]);
    assert_eq!(cfg.compare_topics.len(), MAX_COMPARE_SERIES);
    assert_eq!(cfg.collapsed_categories, vec![SmolStr::new_static("us")]);

    let encoded = VersionedWidgetConfig::encode(&cfg).expect("encode");
    assert_eq!(encoded.schema_version, WidgetConfigSchemaVersion::new(2));
    let decoded: MarketIndicesConfig = encoded.decode().expect("decode");
    assert_eq!(decoded, cfg);
}

#[test]
fn legacy_v1_payload_fails_v2_decode_without_fallback() {
    let payload = serde_json::json!({
        "selection": [{"topic": ".SPX", "name": {"en": "S&P 500", "zh": "标普500"}}],
        "mode": "Grid"
    })
    .to_string();
    let v1_json = serde_json::json!({
        "schema_version": 1,
        "payload": payload
    });
    let versioned: VersionedWidgetConfig =
        serde_json::from_value(v1_json).expect("envelope parses");
    assert!(versioned.decode::<MarketIndicesConfig>().is_none());
}

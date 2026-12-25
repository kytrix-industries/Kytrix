use kytrix_model::domains::{CalendarCategory, CalendarDate, CalendarImportance};
use proptest::prelude::*;
use smol_str::SmolStr;
use widget::persistence::{VersionedWidgetConfig, WidgetConfig, WidgetConfigSchemaVersion};

use super::config::*;

#[test]
fn schema_version_and_defaults_match_contract() {
    assert_eq!(
        EconomicCalendarConfig::SCHEMA_VERSION,
        WidgetConfigSchemaVersion::new(2)
    );
    let cfg = EconomicCalendarConfig::default();
    assert_eq!(cfg.date_preset, DateRangePreset::ThisWeek);
    assert!(cfg.importances.is_all());
    assert!(cfg.categories.is_all());
    assert!(cfg.countries.is_empty());
    assert!(!cfg.upcoming_only);
    assert!(!cfg.pinned_only);
    assert!(cfg.pinned_series.is_empty());
    assert!(cfg.pinned_events.is_empty());
    assert!(cfg.alerts.sound_enabled);
    assert!(cfg.alerts.toast_enabled);
    assert_eq!(cfg.alerts.scope, AlertScope::HighAndPinned);
    assert_eq!(cfg.alerts.lead_time, PreReleaseLeadTime::Min5);
    assert!(cfg.alerts.on_release);

    let warm = CalendarWarm::default();
    assert!((warm.splitter_ratio - DEFAULT_SPLITTER_RATIO).abs() < 1e-6);
    assert_eq!(warm.inspector_period, HistoryPeriod::OneYear);
    assert!(warm.search_query.is_empty());
    assert!(warm.custom_range.is_none());
}

#[test]
fn normalize_dedups_uppercases_caps_and_prunes_expired_pins() {
    let now_ms = 1_750_000_000_000_i64;
    let mut cfg = EconomicCalendarConfig {
        importances: ImportanceMask::from_bits(0xFF),
        categories: CategoryMask::from_bits(0xFFFF),
        countries: vec![
            SmolStr::new_static(" us "),
            SmolStr::new_static(""),
            SmolStr::new_static("JP"),
            SmolStr::new_static("us"),
            SmolStr::new_static("eu"),
        ],
        pinned_series: (0..300)
            .map(|i| SmolStr::new(format!("ser_{i}")))
            .chain(std::iter::once(SmolStr::new_static(" ser_299 ")))
            .collect(),
        pinned_events: vec![
            PinnedEventEntry {
                event_id: SmolStr::new_static("expired"),
                expires_at_ms: now_ms - PINNED_EVENT_EXPIRY_GRACE_MS - 1,
            },
            PinnedEventEntry {
                event_id: SmolStr::new_static(" valid "),
                expires_at_ms: now_ms - PINNED_EVENT_EXPIRY_GRACE_MS + 10_000,
            },
            PinnedEventEntry {
                event_id: SmolStr::new_static("valid"),
                expires_at_ms: now_ms + 1_000,
            },
        ],
        ..EconomicCalendarConfig::default()
    };

    cfg.normalize_at(now_ms);
    assert_eq!(cfg.importances.bits(), 0x0F);
    assert_eq!(cfg.categories.bits(), (1u16 << 14) - 1);
    assert_eq!(
        cfg.countries,
        vec![
            SmolStr::new_static("EU"),
            SmolStr::new_static("JP"),
            SmolStr::new_static("US"),
        ]
    );
    assert_eq!(cfg.pinned_series.len(), MAX_PINNED_SERIES);
    assert_eq!(cfg.pinned_events.len(), 1);
    assert_eq!(cfg.pinned_events[0].event_id, "valid");
}

#[test]
fn toggle_pin_prefers_series_and_falls_back_to_event() {
    let now_ms = 1_750_000_000_000_i64;
    let mut cfg = EconomicCalendarConfig::default();

    assert!(cfg.toggle_pin("ev_1", Some("us_cpi"), now_ms + 10_000, now_ms));
    assert!(cfg.is_pinned("ev_1", Some("us_cpi")));
    assert!(cfg.is_pinned("ev_other", Some("us_cpi")));
    assert!(!cfg.is_pinned("ev_1", None));

    assert!(!cfg.toggle_pin("ev_1", Some("us_cpi"), now_ms + 10_000, now_ms));
    assert!(!cfg.is_pinned("ev_1", Some("us_cpi")));

    assert!(cfg.toggle_pin("speech_1", None, now_ms + 60_000, now_ms));
    assert!(cfg.is_pinned("speech_1", None));
    assert!(!cfg.toggle_pin("speech_1", None, now_ms + 60_000, now_ms));
    assert!(!cfg.is_pinned("speech_1", None));
}

#[test]
fn serde_round_trip_excludes_warm_fields_and_counts_filters() {
    let mut cfg = EconomicCalendarConfig {
        date_preset: DateRangePreset::Today,
        importances: ImportanceMask::EMPTY.with(CalendarImportance::High),
        categories: CategoryMask::EMPTY.with(CalendarCategory::Inflation),
        countries: vec![SmolStr::new_static("US")],
        upcoming_only: true,
        pinned_only: true,
        ..EconomicCalendarConfig::default()
    };
    assert_eq!(cfg.active_filter_count(), 5);
    assert!(cfg.has_active_filters());

    let versioned = VersionedWidgetConfig::encode(&cfg).expect("encode");
    assert_eq!(versioned.schema_version, WidgetConfigSchemaVersion::new(2));
    assert!(!versioned.payload.contains("search_query"));
    assert!(!versioned.payload.contains("custom_range"));
    let decoded = versioned
        .decode::<EconomicCalendarConfig>()
        .expect("decode");
    assert_eq!(decoded, cfg);

    let v1_rejected = VersionedWidgetConfig {
        schema_version: WidgetConfigSchemaVersion::V1,
        payload: versioned.payload,
    };
    assert!(v1_rejected.decode::<EconomicCalendarConfig>().is_none());

    cfg.reset_filters();
    assert_eq!(cfg.active_filter_count(), 0);
    assert!(!cfg.has_active_filters());
}

#[test]
fn date_range_preset_includes_next_month_and_roundtrips() {
    assert_eq!(DateRangePreset::ALL.len(), 6);
    assert_eq!(DateRangePreset::ALL[5], DateRangePreset::NextMonth);
    assert_eq!(
        DateRangePreset::NextMonth.label_key(),
        "widget.economic_calendar.next_month"
    );

    let encoded = serde_json::to_string(&DateRangePreset::NextMonth).expect("serialize");
    assert_eq!(encoded, "\"next_month\"");
    let decoded: DateRangePreset = serde_json::from_str(&encoded).expect("deserialize");
    assert_eq!(decoded, DateRangePreset::NextMonth);

    let cfg = EconomicCalendarConfig {
        date_preset: DateRangePreset::NextMonth,
        ..EconomicCalendarConfig::default()
    };
    let versioned = VersionedWidgetConfig::encode(&cfg).expect("encode");
    let cfg_back = versioned
        .decode::<EconomicCalendarConfig>()
        .expect("decode");
    assert_eq!(cfg_back.date_preset, DateRangePreset::NextMonth);
}

#[test]
fn warm_normalizes_splitter_scroll_and_invalid_ranges() {
    let mut warm = CalendarWarm {
        account_id: SmolStr::new_static("acc"),
        search_query: SmolStr::new_static("cpi"),
        custom_range: Some((
            CalendarDate {
                year: 2026,
                month: 5,
                day: 10,
            },
            CalendarDate {
                year: 2026,
                month: 5,
                day: 1,
            },
        )),
        selected_event_id: Some(SmolStr::new_static("ev1")),
        scroll_y: f32::NAN,
        inspector_period: HistoryPeriod::ThreeYears,
        splitter_ratio: 0.99,
    };
    warm.normalize();
    assert!(warm.custom_range.is_none());
    assert_eq!(warm.scroll_y, 0.0);
    assert!((warm.splitter_ratio - MAX_SPLITTER_RATIO).abs() < 1e-6);
    assert!((clamp_splitter_ratio(f32::NAN) - DEFAULT_SPLITTER_RATIO).abs() < 1e-6);
    assert!((clamp_splitter_ratio(0.1) - MIN_SPLITTER_RATIO).abs() < 1e-6);
}

#[test]
fn importance_mask_display_indices_roundtrip_and_all_normalization() {
    assert_eq!(
        ImportanceMask::from_display_indices(&[]),
        ImportanceMask::ALL
    );
    assert_eq!(
        ImportanceMask::from_display_indices(&[0, 1, 2, 3]),
        ImportanceMask::ALL
    );
    assert_eq!(
        ImportanceMask::from_display_indices(&[3, 1, 0, 2, 2, 99]),
        ImportanceMask::ALL
    );
    assert_eq!(
        ImportanceMask::from_display_indices(&[99, 100]),
        ImportanceMask::ALL
    );
    assert!(ImportanceMask::ALL.to_display_indices().is_empty());
    assert!(ImportanceMask::EMPTY.to_display_indices().is_empty());

    for bits in 1u8..0x0F {
        let mask = ImportanceMask::from_bits(bits);
        let indices = mask.to_display_indices();
        assert!(!indices.is_empty());
        assert!(indices.len() < ImportanceMask::DISPLAY_ORDER.len());
        assert!(indices.windows(2).all(|w| w[0] < w[1]));
        assert_eq!(ImportanceMask::from_display_indices(&indices), mask);

        let mut dup_and_oob = indices.clone();
        dup_and_oob.reverse();
        dup_and_oob.extend_from_slice(&indices);
        dup_and_oob.push(ImportanceMask::DISPLAY_ORDER.len());
        assert_eq!(ImportanceMask::from_display_indices(&dup_and_oob), mask);
    }
}

#[test]
fn category_mask_indices_roundtrip_and_all_normalization() {
    assert_eq!(CategoryMask::from_indices(&[]), CategoryMask::ALL);
    let all_indices: Vec<usize> = (0..CalendarCategory::ALL.len()).collect();
    assert_eq!(CategoryMask::from_indices(&all_indices), CategoryMask::ALL);
    assert_eq!(CategoryMask::from_indices(&[99, 200]), CategoryMask::ALL);
    assert!(CategoryMask::ALL.to_indices().is_empty());
    assert!(CategoryMask::EMPTY.to_indices().is_empty());

    for idx in 0..CalendarCategory::ALL.len() {
        let mask = CategoryMask::EMPTY.with(CalendarCategory::ALL[idx]);
        assert_eq!(mask.to_indices(), vec![idx]);
        assert_eq!(CategoryMask::from_indices(&[idx]), mask);
        assert_eq!(
            CategoryMask::from_indices(&[idx, idx, CalendarCategory::ALL.len()]),
            mask
        );
    }

    let subset = [1usize, 3, 7, 13];
    let mask = CategoryMask::from_indices(&subset);
    assert!(!mask.is_all());
    assert!(!mask.is_empty());
    assert_eq!(mask.to_indices(), subset);
    assert_eq!(CategoryMask::from_indices(&[13, 3, 7, 1, 7, 50]), mask);
}

proptest! {
    #[test]
    fn prop_splitter_ratio_always_bounded(raw in prop::num::f32::ANY) {
        let clamped = clamp_splitter_ratio(raw);
        prop_assert!(clamped.is_finite());
        prop_assert!((MIN_SPLITTER_RATIO..=MAX_SPLITTER_RATIO).contains(&clamped));
    }

    #[test]
    fn prop_country_normalization_sorted_deduped_uppercase(
        codes in prop::collection::vec("[a-zA-Z ]{0,6}", 0..24)
    ) {
        let mut cfg = EconomicCalendarConfig {
            countries: codes.into_iter().map(SmolStr::new).collect(),
            ..EconomicCalendarConfig::default()
        };
        cfg.normalize_at(1_750_000_000_000);
        for window in cfg.countries.windows(2) {
            prop_assert!(window[0] < window[1]);
        }
        for code in &cfg.countries {
            prop_assert!(!code.is_empty());
            prop_assert_eq!(code.as_str(), code.to_ascii_uppercase());
        }
    }

    #[test]
    fn prop_importance_mask_indices_canonical(
        indices in prop::collection::vec(0usize..10, 0..16)
    ) {
        let mask = ImportanceMask::from_display_indices(&indices);
        prop_assert!(!mask.is_empty());
        let roundtrip = mask.to_display_indices();
        if mask.is_all() {
            prop_assert!(roundtrip.is_empty());
        } else {
            prop_assert!(!roundtrip.is_empty());
            prop_assert!(roundtrip.len() < ImportanceMask::DISPLAY_ORDER.len());
            prop_assert!(roundtrip.windows(2).all(|w| w[0] < w[1]));
            prop_assert!(roundtrip.iter().all(|&i| i < ImportanceMask::DISPLAY_ORDER.len()));
            prop_assert_eq!(ImportanceMask::from_display_indices(&roundtrip), mask);
        }
    }

    #[test]
    fn prop_category_mask_indices_canonical(
        indices in prop::collection::vec(0usize..24, 0..32)
    ) {
        let mask = CategoryMask::from_indices(&indices);
        prop_assert!(!mask.is_empty());
        let roundtrip = mask.to_indices();
        if mask.is_all() {
            prop_assert!(roundtrip.is_empty());
        } else {
            prop_assert!(!roundtrip.is_empty());
            prop_assert!(roundtrip.len() < CalendarCategory::ALL.len());
            prop_assert!(roundtrip.windows(2).all(|w| w[0] < w[1]));
            prop_assert!(roundtrip.iter().all(|&i| i < CalendarCategory::ALL.len()));
            prop_assert_eq!(CategoryMask::from_indices(&roundtrip), mask);
        }
    }
}

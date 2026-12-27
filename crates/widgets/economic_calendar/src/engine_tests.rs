use std::sync::Arc;

use data_core::time::UnixMillis;
use kytrix_model::domains::{
    AsciiCode8, AsciiCode16, CalendarCategory, CalendarDate, CalendarEvent, CalendarEventMetrics,
    CalendarHistoryPoint, CalendarImportance, CalendarMetricValue, CalendarPolarity,
    EconomicCalendarDetail, EconomicCalendarRange, EconomicCalendarSnapshot, OptFiniteF64,
    SecondOfDay,
};
use proptest::prelude::*;
use smol_str::SmolStr;
use time::UtcOffset;

use super::engine::*;
use crate::{
    clock::event_utc_ms,
    config::{CategoryMask, EconomicCalendarConfig, ImportanceMask},
};

fn metric(display: &str, numeric: Option<f64>, unit: Option<&str>) -> CalendarMetricValue {
    CalendarMetricValue {
        display: SmolStr::new(display),
        numeric: OptFiniteF64::from_option(numeric).expect("finite metric"),
        unit: unit.map(SmolStr::new),
    }
}

fn set_actual(ev: &mut CalendarEvent, val: Option<CalendarMetricValue>) {
    ev.metrics.actual = val;
}

fn make_event(
    id: &str,
    date: CalendarDate,
    secs: Option<u32>,
    country: &str,
    imp: CalendarImportance,
    cat: CalendarCategory,
    name: &str,
) -> CalendarEvent {
    CalendarEvent {
        event_id: SmolStr::new(id),
        series_id: Some(SmolStr::new(format!("ser_{id}"))),
        date,
        seconds_of_day: secs.and_then(SecondOfDay::new),
        country_code: AsciiCode16::new(country).expect("country code"),
        currency: Some(AsciiCode8::new_static(if country == "US" {
            "USD"
        } else {
            "EUR"
        })),
        category: cat,
        name: SmolStr::new(name),
        importance: imp,
        reference: Some(SmolStr::new_static("May")),
        metrics: CalendarEventMetrics {
            actual: None,
            forecast: Some(metric("3.0%", Some(3.0), Some("%"))),
            previous: Some(metric("2.9%", Some(2.9), Some("%"))),
            revised_previous: None,
        },
        polarity: CalendarPolarity::HigherIsStronger,
    }
}

#[test]
fn sort_invariant_pins_all_day_top_then_time_then_importance() {
    let day = CalendarDate {
        year: 2026,
        month: 5,
        day: 14,
    };
    let mut events = vec![
        make_event(
            "e_late_low",
            day,
            Some(14 * 3_600),
            "US",
            CalendarImportance::Low,
            CalendarCategory::Employment,
            "Claims",
        ),
        make_event(
            "e_early_med",
            day,
            Some(12 * 3_600),
            "EU",
            CalendarImportance::Medium,
            CalendarCategory::Inflation,
            "HICP",
        ),
        make_event(
            "e_early_high",
            day,
            Some(12 * 3_600),
            "US",
            CalendarImportance::High,
            CalendarCategory::Inflation,
            "CPI",
        ),
        make_event(
            "e_all_day_holiday",
            day,
            None,
            "JP",
            CalendarImportance::Low,
            CalendarCategory::Holiday,
            "Bank Holiday",
        ),
    ];
    set_actual(&mut events[0], Some(metric("210K", Some(210.0), Some("K"))));

    let mut dataset = CalendarDataset::default();
    dataset.ingest(day, day, UnixMillis::ZERO, &events, UtcOffset::UTC);
    let ids: Vec<&str> = dataset
        .events
        .iter()
        .map(|ev| ev.raw.event_id.as_str())
        .collect();
    assert_eq!(
        ids,
        vec![
            "e_all_day_holiday",
            "e_early_high",
            "e_early_med",
            "e_late_low"
        ]
    );
    assert!(dataset.events[0].all_day);
    assert_eq!(dataset.events[0].at_ms, None);
}

#[test]
fn now_divider_sticky_headers_and_visible_window_work_across_tiers() {
    let day1 = CalendarDate {
        year: 2026,
        month: 5,
        day: 14,
    };
    let day2 = CalendarDate {
        year: 2026,
        month: 5,
        day: 15,
    };
    let mut e1 = make_event(
        "d1_past_1",
        day1,
        Some(8 * 3_600),
        "US",
        CalendarImportance::High,
        CalendarCategory::Growth,
        "GDP 1",
    );
    set_actual(&mut e1, Some(metric("3.2%", Some(3.2), Some("%"))));
    let mut e2 = make_event(
        "d1_past_2",
        day1,
        Some(9 * 3_600),
        "US",
        CalendarImportance::High,
        CalendarCategory::Growth,
        "GDP 2",
    );
    set_actual(&mut e2, Some(metric("3.1%", Some(3.1), Some("%"))));
    let mut e3 = make_event(
        "d1_past_3",
        day1,
        Some(10 * 3_600),
        "US",
        CalendarImportance::Medium,
        CalendarCategory::Growth,
        "GDP 3",
    );
    set_actual(&mut e3, Some(metric("3.0%", Some(3.0), Some("%"))));
    let e4 = make_event(
        "d1_future",
        day1,
        Some(14 * 3_600),
        "US",
        CalendarImportance::High,
        CalendarCategory::Inflation,
        "Core CPI",
    );
    let e5 = make_event(
        "d2_future",
        day2,
        Some(10 * 3_600),
        "EU",
        CalendarImportance::High,
        CalendarCategory::CentralBank,
        "ECB Rate",
    );

    let now_ms = UnixMillis::new(event_utc_ms(day1, Some(12 * 3_600)).expect("ms")).expect("ts");
    let snapshot = EconomicCalendarSnapshot {
        window_start: day1,
        window_end: day2,
        events: vec![e1, e2, e3, e4, e5],
        updated_at_ms: now_ms,
    };

    let mut engine = CalendarEngine::new();
    let diff = engine.ingest_live_snapshot(&snapshot, UtcOffset::UTC, None);
    assert!(diff.baseline_loaded);
    assert!(diff.landed_events.is_empty());

    let cfg = EconomicCalendarConfig::default();
    engine.rebuild_view(
        &cfg,
        "",
        day1,
        day2,
        UtcOffset::UTC,
        now_ms,
        RowHeights::NARROW,
    );
    assert_eq!(engine.matched_events, 5);
    assert_eq!(engine.rows.len(), 8);
    assert_eq!(engine.now_row_index, Some(4));
    assert!(matches!(engine.rows[4], DisplayRow::NowDivider { .. }));
    assert_eq!(engine.row_heights[0], 28.0);
    assert_eq!(engine.row_heights[1], 48.0);
    assert_eq!(engine.row_heights[4], 24.0);

    let scroll_now = engine.initial_now_scroll_y(120.0).expect("now scroll");
    assert!(scroll_now > 0.0);
    assert!(scroll_now <= engine.row_offsets[2]);

    let sticky_top = engine.sticky_day_header_at(0.0).expect("sticky");
    assert_eq!(sticky_top.date, day1);
    assert_eq!(sticky_top.push_up_offset_y, 0.0);

    let day2_header_idx = engine.day_headers[1].row_index;
    let near_day2_y = engine.row_offsets[day2_header_idx] - 10.0;
    let sticky_push = engine.sticky_day_header_at(near_day2_y).expect("push");
    assert_eq!(sticky_push.date, day1);
    assert!((sticky_push.push_up_offset_y - (-18.0)).abs() < 1e-4);

    let vis = engine.visible_window(near_day2_y, 100.0, 1);
    assert!(vis.contains(&day2_header_idx));
}

#[test]
fn snapshot_diff_invalidates_detail_cache_and_notifies_open_inspector() {
    let day = CalendarDate {
        year: 2026,
        month: 5,
        day: 14,
    };
    let mut ev1 = make_event(
        "ev_cpi",
        day,
        Some(12 * 3_600 + 30 * 60),
        "US",
        CalendarImportance::High,
        CalendarCategory::Inflation,
        "Core CPI",
    );
    ev1.series_id = Some(SmolStr::new_static("us_core_cpi"));
    let ev2 = make_event(
        "ev_other",
        day,
        Some(14 * 3_600),
        "EU",
        CalendarImportance::Medium,
        CalendarCategory::Growth,
        "EU GDP",
    );

    let now_ms = UnixMillis::new(event_utc_ms(day, Some(12 * 3_600)).expect("ms")).expect("ts");
    let snap1 = EconomicCalendarSnapshot {
        window_start: day,
        window_end: day,
        events: vec![ev1.clone(), ev2.clone()],
        updated_at_ms: now_ms,
    };

    let mut engine = CalendarEngine::new();
    let d1 = engine.ingest_live_snapshot(&snap1, UtcOffset::UTC, Some("ev_cpi"));
    assert!(d1.baseline_loaded);
    assert!(d1.landed_events.is_empty());

    engine.detail_cache.insert(
        SmolStr::new_static("ev_cpi"),
        Arc::new(EconomicCalendarDetail {
            event_id: SmolStr::new_static("ev_cpi"),
            series_id: Some(SmolStr::new_static("us_core_cpi")),
            description: None,
            source: None,
            source_url: None,
            history: vec![CalendarHistoryPoint {
                date: day,
                reference: None,
                actual: None,
                forecast: None,
                previous: None,
            }],
        }),
        now_ms.as_i64(),
    );
    engine.detail_cache.insert(
        SmolStr::new_static("ev_other"),
        Arc::new(EconomicCalendarDetail {
            event_id: SmolStr::new_static("ev_other"),
            series_id: Some(SmolStr::new_static("ser_ev_other")),
            ..EconomicCalendarDetail::default()
        }),
        now_ms.as_i64(),
    );

    set_actual(&mut ev1, Some(metric("3.4%", Some(3.4), Some("%"))));
    let snap2 = EconomicCalendarSnapshot {
        window_start: day,
        window_end: day,
        events: vec![ev1, ev2],
        updated_at_ms: now_ms.checked_add_ms(1_800_000).expect("ts"),
    };

    let d2 = engine.ingest_live_snapshot(&snap2, UtcOffset::UTC, Some("ev_cpi"));
    assert!(!d2.baseline_loaded);
    assert_eq!(d2.landed_events.len(), 1);
    assert_eq!(d2.landed_events[0].kind, ReleaseChangeKind::ActualLanded);
    assert_eq!(d2.landed_events[0].beat_outcome, BeatOutcome::Stronger);
    assert!(d2.invalidated_open_detail);
    assert!(
        engine
            .detail_cache
            .get(&SmolStr::new_static("ev_cpi"), now_ms.as_i64())
            .is_none()
    );
    assert!(
        engine
            .detail_cache
            .get(&SmolStr::new_static("ev_other"), now_ms.as_i64())
            .is_some()
    );
}

#[test]
fn incremental_live_update_handles_unsorted_inputs_resorts_and_fallbacks() {
    let day = CalendarDate {
        year: 2026,
        month: 5,
        day: 14,
    };
    let ev_a = make_event(
        "ev_a",
        day,
        Some(10 * 3_600),
        "US",
        CalendarImportance::Medium,
        CalendarCategory::Inflation,
        "Alpha",
    );
    let ev_b = make_event(
        "ev_b",
        day,
        Some(12 * 3_600),
        "EU",
        CalendarImportance::High,
        CalendarCategory::Growth,
        "Beta",
    );
    let ev_c = make_event(
        "ev_c",
        day,
        Some(14 * 3_600),
        "JP",
        CalendarImportance::Low,
        CalendarCategory::Employment,
        "Gamma",
    );
    let now_ms = UnixMillis::new(event_utc_ms(day, Some(9 * 3_600)).expect("ms")).expect("ts");

    let mut engine = CalendarEngine::new();
    engine.ingest_live_snapshot(
        &EconomicCalendarSnapshot {
            window_start: day,
            window_end: day,
            events: vec![ev_c.clone(), ev_a.clone(), ev_b.clone()],
            updated_at_ms: now_ms,
        },
        UtcOffset::UTC,
        None,
    );

    let mut ev_b_updated = ev_b;
    set_actual(
        &mut ev_b_updated,
        Some(metric("3.5%", Some(3.5), Some("%"))),
    );
    let mut ev_c_reordered = ev_c;
    ev_c_reordered.seconds_of_day = SecondOfDay::new(8 * 3_600);
    ev_c_reordered.importance = CalendarImportance::High;

    let d_unsorted = engine.ingest_live_snapshot(
        &EconomicCalendarSnapshot {
            window_start: day,
            window_end: day,
            events: vec![ev_c_reordered.clone(), ev_b_updated.clone(), ev_a.clone()],
            updated_at_ms: now_ms.checked_add_ms(60_000).expect("ts"),
        },
        UtcOffset::UTC,
        None,
    );
    assert_eq!(d_unsorted.landed_events.len(), 1);
    assert_eq!(d_unsorted.landed_events[0].event_id, "ev_b");
    assert_eq!(engine.live_store.events[0].raw.event_id, "ev_c");
    assert_eq!(
        engine
            .live_store
            .get_by_id("ev_c")
            .expect("ev_c")
            .raw
            .importance,
        CalendarImportance::High
    );
    assert_eq!(engine.live_store.importance_counts[3], 2);
    assert_eq!(engine.live_store.importance_counts[1], 0);

    let mut ev_a_country = ev_a;
    ev_a_country.country_code = AsciiCode16::new_static("CA");
    let ev_d = make_event(
        "ev_d",
        day,
        Some(16 * 3_600),
        "GB",
        CalendarImportance::Medium,
        CalendarCategory::Trade,
        "Delta",
    );
    let d_fallback = engine.ingest_live_snapshot(
        &EconomicCalendarSnapshot {
            window_start: day,
            window_end: day,
            events: vec![ev_c_reordered, ev_b_updated, ev_a_country, ev_d],
            updated_at_ms: now_ms.checked_add_ms(120_000).expect("ts"),
        },
        UtcOffset::UTC,
        None,
    );
    assert!(d_fallback.landed_events.is_empty());
    assert_eq!(engine.live_store.events.len(), 4);
    assert!(engine.live_store.get_by_id("ev_d").is_some());
}

#[test]
fn compute_surprise_rejects_non_finite_delta_overflow() {
    let huge_pos = metric("1e308", Some(1e308), Some("%"));
    let huge_neg = metric("-1e308", Some(-1e308), Some("%"));
    assert_eq!(
        compute_surprise(
            Some(&huge_pos),
            Some(&huge_neg),
            CalendarPolarity::HigherIsStronger
        ),
        (None, BeatOutcome::Neutral, None)
    );
    assert_eq!(
        compute_surprise(
            Some(&huge_neg),
            Some(&huge_pos),
            CalendarPolarity::LowerIsStronger
        ),
        (None, BeatOutcome::Neutral, None)
    );
}

#[test]
fn lru_cache_evicts_lru_and_expires_ttl_and_range_routing_works() {
    let mut cache = LruTtlCache::new(2, 1_000);
    cache.insert("a", 1, 100);
    cache.insert("b", 2, 200);
    assert_eq!(cache.get(&"a", 300), Some(1));
    cache.insert("c", 3, 400);
    assert_eq!(cache.get(&"b", 450), None);
    assert_eq!(cache.get(&"a", 450), Some(1));
    assert_eq!(cache.get(&"c", 450), Some(3));
    assert_eq!(cache.get(&"c", 1_401), None);

    let day = CalendarDate {
        year: 2026,
        month: 5,
        day: 14,
    };
    let hist_from = CalendarDate {
        year: 2026,
        month: 4,
        day: 1,
    };
    let hist_to = CalendarDate {
        year: 2026,
        month: 4,
        day: 7,
    };
    let now_ms = UnixMillis::new(1_750_000_000_000).expect("ts");
    let mut engine = CalendarEngine::new();
    engine.ingest_live_snapshot(
        &EconomicCalendarSnapshot {
            window_start: day,
            window_end: day,
            events: Vec::new(),
            updated_at_ms: now_ms,
        },
        UtcOffset::UTC,
        None,
    );
    assert_eq!(
        engine.activate_range_from_cache_or_store(day, day, UtcOffset::UTC, now_ms),
        ActiveRangeSource::Live
    );
    assert_eq!(
        engine.activate_range_from_cache_or_store(hist_from, hist_to, UtcOffset::UTC, now_ms),
        ActiveRangeSource::NeedsFetch
    );
    engine.ingest_fetched_range(
        Arc::new(EconomicCalendarRange {
            from: hist_from,
            to: hist_to,
            events: vec![make_event(
                "hist_1",
                hist_from,
                Some(3_600),
                "US",
                CalendarImportance::High,
                CalendarCategory::Employment,
                "Hist",
            )],
            fetched_at_ms: now_ms,
        }),
        UtcOffset::UTC,
        now_ms,
    );
    assert_eq!(
        engine.activate_range_from_cache_or_store(hist_from, hist_to, UtcOffset::UTC, now_ms),
        ActiveRangeSource::RangeCache
    );
    assert!(!engine.active_is_live);
    assert_eq!(engine.active_dataset().expect("range").events.len(), 1);
}

#[test]
fn filters_and_next_up_prioritize_pinned_and_high_importance() {
    let day = CalendarDate {
        year: 2026,
        month: 5,
        day: 14,
    };
    let now_ms = UnixMillis::new(event_utc_ms(day, Some(10 * 3_600)).expect("ms")).expect("ts");
    let ev_high = make_event(
        "ev_high",
        day,
        Some(11 * 3_600),
        "US",
        CalendarImportance::High,
        CalendarCategory::Inflation,
        "US CPI",
    );
    let mut ev_pinned = make_event(
        "ev_pinned",
        day,
        Some(12 * 3_600),
        "JP",
        CalendarImportance::Low,
        CalendarCategory::Speech,
        "BoJ Speech",
    );
    ev_pinned.series_id = Some(SmolStr::new_static("boj_speech"));

    let mut engine = CalendarEngine::new();
    engine.ingest_live_snapshot(
        &EconomicCalendarSnapshot {
            window_start: day,
            window_end: day,
            events: vec![ev_high, ev_pinned],
            updated_at_ms: now_ms,
        },
        UtcOffset::UTC,
        None,
    );

    let mut cfg = EconomicCalendarConfig::default();
    let m1 = engine.next_up_event(&cfg, now_ms).expect("major next up");
    assert_eq!(m1.event.raw.event_id.as_str(), "ev_high");
    assert_eq!(m1.kind, NextUpKind::Major);

    cfg.pinned_series.push(SmolStr::new_static("boj_speech"));
    let m2 = engine
        .next_up_event(&cfg, now_ms)
        .expect("chronological earliest wins");
    assert_eq!(m2.event.raw.event_id.as_str(), "ev_high");
    assert_eq!(m2.kind, NextUpKind::Major);

    cfg.pinned_only = true;
    cfg.countries = vec![SmolStr::new_static("JP")];
    cfg.categories = CategoryMask::EMPTY.with(CalendarCategory::Speech);
    cfg.importances = ImportanceMask::EMPTY.with(CalendarImportance::Low);
    engine.rebuild_view(
        &cfg,
        "boj",
        day,
        day,
        UtcOffset::UTC,
        now_ms,
        RowHeights::UNIFORM,
    );
    assert_eq!(engine.matched_events, 1);
    assert!(matches!(engine.rows[1], DisplayRow::NowDivider { .. }));
    assert_eq!(
        engine.row_event(2).map(|e| e.raw.event_id.as_str()),
        Some("ev_pinned")
    );
}

#[test]
fn next_up_chronological_union_tie_breaker_and_skips() {
    let day = CalendarDate {
        year: 2026,
        month: 5,
        day: 14,
    };
    let now_secs = 10 * 3_600;
    let now_ms = UnixMillis::new(event_utc_ms(day, Some(now_secs)).expect("ms")).expect("ts");

    let ev_high_10m = make_event(
        "ev_high_10m",
        day,
        Some(now_secs + 600),
        "US",
        CalendarImportance::High,
        CalendarCategory::Inflation,
        "US CPI",
    );
    let mut ev_pinned_2h = make_event(
        "ev_pinned_2h",
        day,
        Some(now_secs + 7_200),
        "JP",
        CalendarImportance::Low,
        CalendarCategory::Speech,
        "BoJ Speech",
    );
    ev_pinned_2h.series_id = Some(SmolStr::new_static("boj_speech"));

    let mut ev_pinned_10m = make_event(
        "ev_pinned_10m",
        day,
        Some(now_secs + 600),
        "EU",
        CalendarImportance::Medium,
        CalendarCategory::CentralBank,
        "ECB Minutes",
    );
    ev_pinned_10m.series_id = Some(SmolStr::new_static("ecb_minutes"));

    let mut engine = CalendarEngine::new();
    let mut cfg = EconomicCalendarConfig::default();
    assert!(engine.next_up_event(&cfg, now_ms).is_none());

    engine.ingest_live_snapshot(
        &EconomicCalendarSnapshot {
            window_start: day,
            window_end: day,
            events: vec![ev_high_10m.clone(), ev_pinned_2h],
            updated_at_ms: now_ms,
        },
        UtcOffset::UTC,
        None,
    );
    cfg.pinned_series.push(SmolStr::new_static("boj_speech"));
    let high_beats_later_pin = engine.next_up_event(&cfg, now_ms).expect("high @ +10m");
    assert_eq!(high_beats_later_pin.event.raw.event_id, "ev_high_10m");
    assert_eq!(high_beats_later_pin.kind, NextUpKind::Major);

    cfg.pinned_series
        .push(SmolStr::new_static("ser_ev_high_10m"));
    let high_and_pinned = engine.next_up_event(&cfg, now_ms).expect("high+pinned");
    assert_eq!(high_and_pinned.event.raw.event_id, "ev_high_10m");
    assert_eq!(high_and_pinned.kind, NextUpKind::Pinned);

    cfg.pinned_series.clear();
    cfg.pinned_series.push(SmolStr::new_static("ecb_minutes"));
    engine.ingest_live_snapshot(
        &EconomicCalendarSnapshot {
            window_start: day,
            window_end: day,
            events: vec![ev_high_10m, ev_pinned_10m],
            updated_at_ms: now_ms,
        },
        UtcOffset::UTC,
        None,
    );
    let pin_beats_tied_high = engine.next_up_event(&cfg, now_ms).expect("pinned wins tie");
    assert_eq!(pin_beats_tied_high.event.raw.event_id, "ev_pinned_10m");
    assert_eq!(pin_beats_tied_high.kind, NextUpKind::Pinned);

    let ev_med = make_event(
        "ev_med",
        day,
        Some(now_secs + 300),
        "US",
        CalendarImportance::Medium,
        CalendarCategory::Trade,
        "Trade Balance",
    );
    let ev_low = make_event(
        "ev_low",
        day,
        Some(now_secs + 600),
        "US",
        CalendarImportance::Low,
        CalendarCategory::Consumer,
        "Redbook",
    );
    let mut ev_released_high = make_event(
        "ev_rel_high",
        day,
        Some(now_secs + 900),
        "US",
        CalendarImportance::High,
        CalendarCategory::Inflation,
        "Released CPI",
    );
    set_actual(
        &mut ev_released_high,
        Some(metric("3.1%", Some(3.1), Some("%"))),
    );
    let ev_all_day_high = make_event(
        "ev_all_day_high",
        day,
        None,
        "US",
        CalendarImportance::High,
        CalendarCategory::Holiday,
        "All Day High",
    );
    let ev_past_high = make_event(
        "ev_past_high",
        day,
        Some(now_secs),
        "US",
        CalendarImportance::High,
        CalendarCategory::Growth,
        "Exact Now High",
    );

    cfg.pinned_series.clear();
    engine.ingest_live_snapshot(
        &EconomicCalendarSnapshot {
            window_start: day,
            window_end: day,
            events: vec![
                ev_med,
                ev_low,
                ev_released_high,
                ev_all_day_high,
                ev_past_high,
            ],
            updated_at_ms: now_ms,
        },
        UtcOffset::UTC,
        None,
    );
    assert!(engine.next_up_event(&cfg, now_ms).is_none());
}

proptest! {
    #[test]
    fn prop_surprise_polarity_math(
        actual in -1000.0_f64..1000.0_f64,
        forecast in -1000.0_f64..1000.0_f64
    ) {
        let a = metric("a", Some(actual), Some("%"));
        let f = metric("f", Some(forecast), Some("%"));
        let (delta_h, out_h, _) = compute_surprise(Some(&a), Some(&f), CalendarPolarity::HigherIsStronger);
        let (_, out_l, _) = compute_surprise(Some(&a), Some(&f), CalendarPolarity::LowerIsStronger);
        let (_, out_n, _) = compute_surprise(Some(&a), Some(&f), CalendarPolarity::Neutral);
        prop_assert_eq!(delta_h, Some(actual - forecast));
        prop_assert_eq!(out_n, BeatOutcome::Neutral);
        if (actual - forecast).abs() > 1e-6 {
            prop_assert_ne!(out_h, out_l);
        }
    }

    #[test]
    fn prop_sorting_and_sticky_header_owners_remain_consistent(
        entries in prop::collection::vec(
            (0_u8..4, prop::option::of(0_u32..86_400), 0_u8..4),
            1..40
        )
    ) {
        let base_day = CalendarDate { year: 2026, month: 5, day: 10 };
        let events: Vec<CalendarEvent> = entries
            .into_iter()
            .enumerate()
            .map(|(i, (day_off, secs, imp_idx))| {
                let imp = match imp_idx {
                    0 => CalendarImportance::Unspecified,
                    1 => CalendarImportance::Low,
                    2 => CalendarImportance::Medium,
                    _ => CalendarImportance::High,
                };
                make_event(
                    &format!("ev_{i}"),
                    CalendarDate { year: base_day.year, month: base_day.month, day: base_day.day + day_off },
                    secs,
                    "US",
                    imp,
                    CalendarCategory::Growth,
                    &format!("Event {i}"),
                )
            })
            .collect();

        let end_day = CalendarDate { year: 2026, month: 5, day: 14 };
        let now_ms = UnixMillis::new(event_utc_ms(base_day, Some(43_200)).expect("ms")).expect("ts");
        let mut engine = CalendarEngine::new();
        engine.ingest_live_snapshot(
            &EconomicCalendarSnapshot {
                window_start: base_day,
                window_end: end_day,
                events,
                updated_at_ms: now_ms,
            },
            UtcOffset::UTC,
            None,
        );
        for w in engine.live_store.events.windows(2) {
            prop_assert!(compare_indexed_events(&w[0], &w[1]) != std::cmp::Ordering::Greater);
        }
        engine.rebuild_view(
            &EconomicCalendarConfig::default(),
            "",
            base_day,
            end_day,
            UtcOffset::UTC,
            now_ms,
            RowHeights::UNIFORM,
        );
        prop_assert_eq!(engine.rows.len(), engine.row_offsets.len());
        prop_assert_eq!(engine.rows.len(), engine.day_owner_of_row.len());
        for row_idx in 0..engine.rows.len() {
            let owner = engine.day_owner_of_row[row_idx] as usize;
            prop_assert!(owner < engine.day_headers.len());
            let sticky = engine.sticky_day_header_at(engine.row_offsets[row_idx]).expect("sticky");
            prop_assert_eq!(sticky.date, engine.day_headers[owner].date);
        }
    }

    #[test]
    fn prop_lru_cache_never_exceeds_capacity(
        ops in prop::collection::vec((0_u8..12, 0_i64..5_000), 1..60)
    ) {
        let mut cache = LruTtlCache::new(4, 2_000);
        let mut clock = 0_i64;
        for (k, dt) in ops {
            clock += dt % 500;
            cache.insert(k, clock, clock);
            prop_assert!(cache.len() <= 4);
        }
    }
}

#[test]
fn sticky_day_header_handles_negative_and_nan_row_heights() {
    let d1 = CalendarDate {
        year: 2026,
        month: 5,
        day: 10,
    };
    let d2 = CalendarDate {
        year: 2026,
        month: 5,
        day: 11,
    };
    let now_ms = UnixMillis::new(event_utc_ms(d1, Some(43_200)).expect("ms")).expect("ts");
    let mut engine = CalendarEngine::new();
    engine.ingest_live_snapshot(
        &EconomicCalendarSnapshot {
            window_start: d1,
            window_end: d2,
            events: vec![
                make_event(
                    "ev_1",
                    d1,
                    Some(36_000),
                    "US",
                    CalendarImportance::High,
                    CalendarCategory::Growth,
                    "Day 1 Event",
                ),
                make_event(
                    "ev_2",
                    d2,
                    Some(36_000),
                    "US",
                    CalendarImportance::High,
                    CalendarCategory::Growth,
                    "Day 2 Event",
                ),
            ],
            updated_at_ms: now_ms,
        },
        UtcOffset::UTC,
        None,
    );
    engine.rebuild_view(
        &EconomicCalendarConfig::default(),
        "",
        d1,
        d2,
        UtcOffset::UTC,
        now_ms,
        RowHeights::UNIFORM,
    );
    assert!(engine.day_headers.len() >= 2);
    let h0_row = engine.day_headers[0].row_index;
    let h1_y = engine.row_offsets[engine.day_headers[1].row_index];

    for bad_h in [-28.0_f32, f32::NAN, f32::NEG_INFINITY] {
        engine.row_heights[h0_row] = bad_h;
        let sticky = engine
            .sticky_day_header_at((h1_y - 10.0).max(0.0))
            .expect("sticky header");
        assert!(sticky.push_up_offset_y.is_finite());
        let sticky_past = engine
            .sticky_day_header_at(h1_y + 5.0)
            .expect("sticky header past");
        assert!(sticky_past.push_up_offset_y.is_finite());
    }
}

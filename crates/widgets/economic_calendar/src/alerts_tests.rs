use data_core::time::UnixMillis;
use i18n::{locale::Locale, translate::Translate};
use i18n_locales::catalog::embedded;
use kytrix_model::domains::{
    AsciiCode8, AsciiCode16, CalendarCategory, CalendarDate, CalendarEvent, CalendarEventMetrics,
    CalendarImportance, CalendarMetricValue, CalendarPolarity, EconomicCalendarSnapshot,
    OptFiniteF64, SecondOfDay,
};
use smol_str::SmolStr;
use time::UtcOffset;
use ui::controls::feedback::ToastTone;

use super::alerts::*;
use crate::{
    clock::event_utc_ms,
    config::{AlertScope, EconomicCalendarConfig, PreReleaseLeadTime},
    engine::CalendarEngine,
    sound::CalendarTone,
};

fn test_translate() -> Translate {
    Translate::new(embedded(), Locale::En)
}

fn metric(display: &str, numeric: Option<f64>) -> CalendarMetricValue {
    CalendarMetricValue {
        display: SmolStr::new(display),
        numeric: OptFiniteF64::from_option(numeric).expect("finite metric"),
        unit: Some(SmolStr::new_static("%")),
    }
}

fn make_event(
    id: &str,
    date: CalendarDate,
    secs: u32,
    imp: CalendarImportance,
    actual: Option<CalendarMetricValue>,
) -> CalendarEvent {
    CalendarEvent {
        event_id: SmolStr::new(id),
        series_id: Some(SmolStr::new(format!("ser_{id}"))),
        date,
        seconds_of_day: SecondOfDay::new(secs),
        country_code: AsciiCode16::new_static("US"),
        currency: Some(AsciiCode8::new_static("USD")),
        category: CalendarCategory::Inflation,
        name: SmolStr::new(format!("Indicator {id}")),
        importance: imp,
        reference: Some(SmolStr::new_static("May")),
        metrics: CalendarEventMetrics {
            actual,
            forecast: Some(metric("3.0%", Some(3.0))),
            previous: Some(metric("2.9%", Some(2.9))),
            revised_previous: None,
        },
        polarity: CalendarPolarity::HigherIsStronger,
    }
}

#[test]
fn cold_start_and_reconnect_suppress_all_alerts() {
    let day = CalendarDate {
        year: 2026,
        month: 5,
        day: 14,
    };
    let tr = test_translate();
    let cfg = EconomicCalendarConfig::default();
    let now_ms = UnixMillis::new(event_utc_ms(day, Some(12 * 3_600)).expect("ms")).expect("ts");

    let snap = EconomicCalendarSnapshot {
        window_start: day,
        window_end: day,
        events: vec![
            make_event(
                "already_released",
                day,
                11 * 3_600,
                CalendarImportance::High,
                Some(metric("3.5%", Some(3.5))),
            ),
            make_event(
                "imminent_cold",
                day,
                12 * 3_600 + 180,
                CalendarImportance::High,
                None,
            ),
        ],
        updated_at_ms: now_ms,
    };

    let mut engine = CalendarEngine::new();
    let mut alerts = AlertEngine::new();
    let diff = engine.ingest_live_snapshot(&snap, UtcOffset::UTC, None);
    let out = alerts.evaluate(
        &engine.live_store,
        engine.live_initialized,
        Some(&diff),
        &cfg,
        "",
        now_ms,
        &tr,
    );
    assert_eq!(out.triggered_count, 0);
    assert!(out.toast.is_none());
    assert!(out.chime.is_none());
    assert!(alerts.is_initialized());

    let out_tick = alerts.evaluate(
        &engine.live_store,
        engine.live_initialized,
        None,
        &cfg,
        "",
        now_ms.checked_add_ms(1_000).expect("ts"),
        &tr,
    );
    assert_eq!(out_tick.triggered_count, 0);

    engine.mark_reconnecting();
    alerts.mark_reconnecting();
    let diff_reconn = engine.ingest_live_snapshot(&snap, UtcOffset::UTC, None);
    let out_reconn = alerts.evaluate(
        &engine.live_store,
        engine.live_initialized,
        Some(&diff_reconn),
        &cfg,
        "",
        now_ms.checked_add_ms(2_000).expect("ts"),
        &tr,
    );
    assert_eq!(out_reconn.triggered_count, 0);
}

#[test]
fn pre_release_lead_time_scopes_and_dedup() {
    let day = CalendarDate {
        year: 2026,
        month: 5,
        day: 14,
    };
    let tr = test_translate();
    let t_release = 13 * 3_600;
    let t_baseline =
        UnixMillis::new(event_utc_ms(day, Some(t_release - 600)).expect("ms")).expect("ts");

    let snap = EconomicCalendarSnapshot {
        window_start: day,
        window_end: day,
        events: vec![
            make_event("high_ev", day, t_release, CalendarImportance::High, None),
            make_event("low_ev", day, t_release, CalendarImportance::Low, None),
        ],
        updated_at_ms: t_baseline,
    };

    let mut engine = CalendarEngine::new();
    let mut alerts = AlertEngine::new();
    let mut cfg = EconomicCalendarConfig::default();
    cfg.alerts.lead_time = PreReleaseLeadTime::Min5;
    cfg.alerts.scope = AlertScope::HighAndPinned;

    let d0 = engine.ingest_live_snapshot(&snap, UtcOffset::UTC, None);
    let _ = alerts.evaluate(
        &engine.live_store,
        engine.live_initialized,
        Some(&d0),
        &cfg,
        "",
        t_baseline,
        &tr,
    );

    let t_4m = UnixMillis::new(event_utc_ms(day, Some(t_release - 240)).expect("ms")).expect("ts");
    let out1 = alerts.evaluate(
        &engine.live_store,
        engine.live_initialized,
        None,
        &cfg,
        "",
        t_4m,
        &tr,
    );
    assert_eq!(out1.triggered_count, 1);
    assert_eq!(out1.chime, Some(CalendarTone::PreRelease));
    let toast = out1.toast.expect("pre-release toast");
    assert!(toast.title.contains("Indicator high_ev"));

    let out_dup = alerts.evaluate(
        &engine.live_store,
        engine.live_initialized,
        None,
        &cfg,
        "",
        t_4m.checked_add_ms(1_000).expect("ts"),
        &tr,
    );
    assert_eq!(out_dup.triggered_count, 0);

    cfg.alerts.scope = AlertScope::PinnedOnly;
    cfg.pinned_series.push(SmolStr::new_static("ser_low_ev"));
    let out_pinned = alerts.evaluate(
        &engine.live_store,
        engine.live_initialized,
        None,
        &cfg,
        "",
        t_4m.checked_add_ms(2_000).expect("ts"),
        &tr,
    );
    assert_eq!(out_pinned.triggered_count, 1);
    assert!(out_pinned.toast.expect("toast").title.contains("low_ev"));
}

#[test]
fn same_minute_batch_aggregates_five_releases_into_one_toast_and_one_chime() {
    let day = CalendarDate {
        year: 2026,
        month: 5,
        day: 14,
    };
    let tr = test_translate();
    let cfg = EconomicCalendarConfig::default();
    let t0 = UnixMillis::new(event_utc_ms(day, Some(12 * 3_600)).expect("ms")).expect("ts");

    let base_events: Vec<CalendarEvent> = (0..5)
        .map(|i| {
            make_event(
                &format!("nfp_{i}"),
                day,
                12 * 3_600 + 1_800,
                CalendarImportance::High,
                None,
            )
        })
        .collect();

    let mut engine = CalendarEngine::new();
    let mut alerts = AlertEngine::new();
    let d0 = engine.ingest_live_snapshot(
        &EconomicCalendarSnapshot {
            window_start: day,
            window_end: day,
            events: base_events.clone(),
            updated_at_ms: t0,
        },
        UtcOffset::UTC,
        None,
    );
    assert_eq!(
        alerts
            .evaluate(
                &engine.live_store,
                engine.live_initialized,
                Some(&d0),
                &cfg,
                "",
                t0,
                &tr
            )
            .triggered_count,
        0
    );

    let landed_events: Vec<CalendarEvent> = base_events
        .into_iter()
        .map(|mut ev| {
            ev.metrics.actual = Some(metric("3.5%", Some(3.5)));
            ev
        })
        .collect();
    let t_rel = t0.checked_add_ms(1_800_000).expect("ts");
    let snap_rel = EconomicCalendarSnapshot {
        window_start: day,
        window_end: day,
        events: landed_events,
        updated_at_ms: t_rel,
    };
    let d1 = engine.ingest_live_snapshot(&snap_rel, UtcOffset::UTC, None);
    let out = alerts.evaluate(
        &engine.live_store,
        engine.live_initialized,
        Some(&d1),
        &cfg,
        "",
        t_rel,
        &tr,
    );
    assert_eq!(out.triggered_count, 5);
    assert_eq!(out.chime, Some(CalendarTone::LiveRelease));
    let toast = out.toast.expect("batch toast");
    assert_eq!(toast.tone, ToastTone::Info);
    assert!(toast.title.contains("5 Economic Releases"));

    let d_dup = engine.ingest_live_snapshot(&snap_rel, UtcOffset::UTC, None);
    let out_dup = alerts.evaluate(
        &engine.live_store,
        engine.live_initialized,
        Some(&d_dup),
        &cfg,
        "",
        t_rel.checked_add_ms(1_000).expect("ts"),
        &tr,
    );
    assert_eq!(out_dup.triggered_count, 0);
}

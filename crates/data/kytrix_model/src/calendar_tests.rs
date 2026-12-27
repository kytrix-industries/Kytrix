use std::{collections::HashSet, sync::Arc};

use data_core::time::UnixMillis;
use jiff::Timestamp;
use proptest::prelude::*;
use smol_str::SmolStr;

use crate::{
    calendar::{
        CalendarCompileError, CalendarCoverage, CalendarSourceTier, CompiledMarketCalendar,
        DayOverride, DayOverrideKind, MAX_COMPILED_WINDOWS, MAX_LOOKAHEAD_DAYS, MAX_MARKETS,
        MarketCalendarDocument, MarketCalendarEntry, MarketCalendarState, MarketGroup,
        MarketSessionKind, PINNED_EVAL_INLINE_CAP, PinnedMarketEvalVec, SessionWindow,
        WeeklySchedule, fallback_default_calendar, format_countdown_seconds, format_local_hhmm,
        format_utc_clock, market_name_i18n_key, test_default_calendar,
    },
    domains::LocalizedLabel,
    memory::InMemoryKytrixHub,
    ports::MarketCalendarSource,
};

fn ts(iso: &str) -> Timestamp {
    iso.parse::<Timestamp>().expect("valid test timestamp")
}

fn empty_schedule() -> WeeklySchedule {
    WeeklySchedule {
        mon: Vec::new(),
        tue: Vec::new(),
        wed: Vec::new(),
        thu: Vec::new(),
        fri: Vec::new(),
        sat: Vec::new(),
        sun: Vec::new(),
    }
}

fn sample_entry(mic: &str, tz: &str) -> MarketCalendarEntry {
    MarketCalendarEntry {
        mic: SmolStr::new(mic),
        group: MarketGroup::Americas,
        timezone: SmolStr::new(tz),
        schedule: WeeklySchedule {
            mon: vec![SessionWindow {
                kind: MarketSessionKind::Open,
                start_min: 570,
                end_min: 960,
            }],
            tue: vec![SessionWindow {
                kind: MarketSessionKind::Open,
                start_min: 570,
                end_min: 960,
            }],
            wed: vec![SessionWindow {
                kind: MarketSessionKind::Open,
                start_min: 570,
                end_min: 960,
            }],
            thu: vec![SessionWindow {
                kind: MarketSessionKind::Open,
                start_min: 570,
                end_min: 960,
            }],
            fri: vec![SessionWindow {
                kind: MarketSessionKind::Open,
                start_min: 570,
                end_min: 960,
            }],
            sat: Vec::new(),
            sun: Vec::new(),
        },
        overrides: Vec::new(),
    }
}

fn sample_doc(markets: Vec<MarketCalendarEntry>) -> MarketCalendarDocument {
    MarketCalendarDocument {
        schema_version: 1,
        generated_at_ms: 1_700_000_000_000,
        coverage: CalendarCoverage {
            from: SmolStr::new_static("2026-01-01"),
            to: SmolStr::new_static("2026-12-31"),
        },
        markets,
    }
}

#[test]
fn enum_i18n_keys_serde_and_label_pick_contracts() {
    let mut group_keys = HashSet::new();
    for g in MarketGroup::ALL {
        assert!(!g.i18n_key().is_empty());
        assert!(group_keys.insert(g.i18n_key()));
        let json = serde_json::to_string(&g).unwrap();
        assert_eq!(serde_json::from_str::<MarketGroup>(&json).unwrap(), g);
    }
    assert_eq!(group_keys.len(), 4);

    let all_sessions = [
        MarketSessionKind::Pre,
        MarketSessionKind::Open,
        MarketSessionKind::Lunch,
        MarketSessionKind::Post,
        MarketSessionKind::Overnight,
        MarketSessionKind::Closed,
    ];
    let mut session_keys = HashSet::new();
    let mut next_keys = HashSet::new();
    for s in all_sessions {
        assert!(session_keys.insert(s.i18n_key()));
        assert!(next_keys.insert(s.next_i18n_key()));
        let json = serde_json::to_string(&s).unwrap();
        assert_eq!(serde_json::from_str::<MarketSessionKind>(&json).unwrap(), s);
    }
    assert_eq!(session_keys.len(), 6);
    assert_eq!(next_keys.len(), 6);

    let all_overrides = [
        DayOverrideKind::Holiday,
        DayOverrideKind::EarlyClose,
        DayOverrideKind::SpecialHours,
        DayOverrideKind::AdHocHalt,
    ];
    let mut ov_keys = HashSet::new();
    for o in all_overrides {
        assert!(ov_keys.insert(o.i18n_key()));
        let json = serde_json::to_string(&o).unwrap();
        assert_eq!(serde_json::from_str::<DayOverrideKind>(&json).unwrap(), o);
    }
    assert_eq!(ov_keys.len(), 4);

    let lbl = LocalizedLabel {
        en: SmolStr::new_static("US"),
        zh: SmolStr::new_static("美股"),
    };
    assert_eq!(lbl.pick(false), "US");
    assert_eq!(lbl.pick(true), "美股");

    let en_only = LocalizedLabel {
        en: SmolStr::new_static("Fallback"),
        zh: SmolStr::new_static(""),
    };
    assert_eq!(en_only.pick(true), "Fallback");
}

#[test]
fn formatting_helpers_match_contract() {
    assert_eq!(
        format_utc_clock(ts("2026-07-15T14:05:09Z")).as_str(),
        "UTC 14:05:09"
    );
    assert_eq!(
        format_utc_clock(ts("1969-12-31T23:59:59Z")).as_str(),
        "UTC 23:59:59"
    );
    assert_eq!(format_local_hhmm(9, 30).as_str(), "09:30");
    assert_eq!(format_local_hhmm(23, 59).as_str(), "23:59");
    assert_eq!(format_local_hhmm(99, 99).as_str(), "23:59");
    assert_eq!(format_countdown_seconds(0).as_str(), "< 1m");
    assert_eq!(format_countdown_seconds(59).as_str(), "< 1m");
    assert_eq!(format_countdown_seconds(60).as_str(), "1m");
    assert_eq!(format_countdown_seconds(45 * 60 + 30).as_str(), "45m");
    assert_eq!(format_countdown_seconds(135 * 60).as_str(), "2h 15m");
    assert_eq!(
        format_countdown_seconds((2 * 24 + 14) * 3600).as_str(),
        "2d 14h"
    );
}

#[test]
fn fallback_and_test_calendars_cover_13_markets_and_cache_arc_instances() {
    let fallback = fallback_default_calendar();
    let fallback_2 = fallback_default_calendar();
    assert!(Arc::ptr_eq(&fallback, &fallback_2));

    let test_cal = test_default_calendar();
    let test_cal_2 = test_default_calendar();
    assert!(Arc::ptr_eq(&test_cal, &test_cal_2));

    assert_eq!(fallback.revision(), 0);
    assert_eq!(fallback.generated_at_ms(), 0);
    assert_eq!(fallback.market_count(), 13);
    assert_eq!(fallback.markets().len(), 13);
    assert_eq!(test_cal.revision(), 1);
    assert_eq!(test_cal.market_count(), 13);
    assert_eq!(test_cal.coverage_bounds(), (20_089, 21_549));

    let expected_mics = [
        "XNYS", "XNAS", "XLON", "XETR", "XPAR", "XTKS", "XHKG", "XSHG", "XSES", "XKRX", "XASX",
        "XCME", "FX",
    ];
    for (idx, mic) in expected_mics.iter().enumerate() {
        assert_eq!(test_cal.market_index(mic), Some(idx));
        assert_eq!(fallback.market_index(mic), Some(idx));
    }
    assert_eq!(test_cal.market_index("UNKNOWN"), None);
    assert_eq!(test_cal.market_index("TOO_LONG_MARKET_MIC_CODE"), None);
    assert_eq!(test_cal.markets()[1].mic.as_str(), "XNAS");
    assert_eq!(test_cal.markets()[1].group, MarketGroup::Americas);

    let now_summer = ts("2026-07-15T14:30:00Z");
    assert!(test_cal.try_evaluate_market(0, now_summer).is_some());
    assert!(test_cal.try_evaluate_market(13, now_summer).is_none());
    assert!(test_cal.override_reason(u16::MAX).is_none());

    let mut snaps = Vec::new();
    fallback.evaluate_all_into(now_summer, &mut snaps);
    assert_eq!(snaps.len(), 13);
    assert!(snaps.iter().all(|s| s.is_estimated));

    test_cal.evaluate_all_into(now_summer, &mut snaps);
    assert_eq!(snaps.len(), 13);
    assert!(snaps.iter().all(|s| !s.is_estimated));

    for check_ts in [
        "2026-07-15T14:30:00Z",
        "2026-01-19T15:00:00Z",
        "2026-11-27T17:30:00Z",
        "2026-12-24T19:00:00Z",
    ] {
        let now = ts(check_ts);
        let xnys_snap = test_cal.evaluate_market(0, now);
        let xnas_snap = test_cal.evaluate_market(1, now);
        assert_eq!(xnas_snap.status, xnys_snap.status);
        assert_eq!(xnas_snap.local_hour, xnys_snap.local_hour);
        assert_eq!(xnas_snap.local_minute, xnys_snap.local_minute);
        assert_eq!(xnas_snap.tz_abbr, xnys_snap.tz_abbr);
        assert_eq!(xnas_snap.next_status, xnys_snap.next_status);
        assert_eq!(xnas_snap.next_transition_ts, xnys_snap.next_transition_ts);
        assert_eq!(xnas_snap.override_kind, xnys_snap.override_kind);
        assert_eq!(
            xnas_snap
                .override_idx
                .and_then(|idx| test_cal.override_reason(idx)),
            xnys_snap
                .override_idx
                .and_then(|idx| test_cal.override_reason(idx))
        );
    }

    let mlk = test_cal.evaluate_market(0, ts("2026-01-19T15:00:00Z"));
    let mlk_reason = mlk
        .override_idx
        .and_then(|idx| test_cal.override_reason(idx))
        .expect("MLK day must resolve override reason");
    assert_eq!(mlk_reason.pick(false), "Martin Luther King Jr. Day");
    assert_eq!(mlk_reason.pick(true), "马丁路德金纪念日");

    test_cal.evaluate_all_into(ts("2024-12-30T12:00:00Z"), &mut snaps);
    assert!(snaps.iter().all(|s| s.is_estimated));

    test_cal.evaluate_all_into(ts("2029-01-02T12:00:00Z"), &mut snaps);
    assert!(snaps.iter().all(|s| s.is_estimated));

    let leap_day = test_cal.evaluate_market(0, ts("2028-02-29T15:00:00Z"));
    assert_eq!(leap_day.status, MarketSessionKind::Open);
    assert_eq!(leap_day.local_hour, 10);
    assert!(!leap_day.is_estimated);

    let pre_epoch = test_cal.evaluate_market(0, ts("1969-12-31T15:00:00Z"));
    assert_eq!(pre_epoch.status, MarketSessionKind::Open);
    assert!(pre_epoch.is_estimated);
}

#[test]
fn market_name_i18n_key_covers_all_13_mics_and_unknown_returns_none() {
    let expected_mics = [
        "XNYS", "XNAS", "XLON", "XETR", "XPAR", "XTKS", "XHKG", "XSHG", "XSES", "XKRX", "XASX",
        "XCME", "FX",
    ];
    let mut keys = HashSet::new();
    for mic in expected_mics {
        let key = market_name_i18n_key(mic).expect("known MIC must have i18n key");
        assert!(key.starts_with("shell.market_hours.market_"));
        assert!(keys.insert(key));
    }
    assert_eq!(keys.len(), 13);

    for unknown in ["", "UNKNOWN", "xnys", "XNY", "XNYS1"] {
        assert_eq!(market_name_i18n_key(unknown), None);
    }
}

#[test]
fn calendar_document_deserializes_legacy_and_slim_json_formats() {
    let legacy_json = r#"{
        "schema_version": 1,
        "generated_at_ms": 1735689600000,
        "coverage": { "from": "2026-01-01", "to": "2026-12-31" },
        "markets": [{
            "mic": "XNYS",
            "group": "americas",
            "short_label": { "en": "US", "zh": "美股" },
            "name": { "en": "NYSE", "zh": "纽交所" },
            "timezone": "America/New_York",
            "schedule": {
                "mon": [{ "kind": "open", "start_min": 570, "end_min": 960 }],
                "tue": [],
                "wed": [],
                "thu": [],
                "fri": [],
                "sat": [],
                "sun": []
            },
            "overrides": []
        }]
    }"#;
    let slim_json = r#"{
        "schema_version": 1,
        "generated_at_ms": 1735689600000,
        "coverage": { "from": "2026-01-01", "to": "2026-12-31" },
        "markets": [{
            "mic": "XNYS",
            "group": "americas",
            "timezone": "America/New_York",
            "schedule": {
                "mon": [{ "kind": "open", "start_min": 570, "end_min": 960 }],
                "tue": [],
                "wed": [],
                "thu": [],
                "fri": [],
                "sat": [],
                "sun": []
            },
            "overrides": []
        }]
    }"#;

    let legacy_doc: MarketCalendarDocument = serde_json::from_str(legacy_json).unwrap();
    let slim_doc: MarketCalendarDocument = serde_json::from_str(slim_json).unwrap();
    assert_eq!(legacy_doc, slim_doc);

    let legacy_cal = CompiledMarketCalendar::compile(1, legacy_doc).unwrap();
    let slim_cal = CompiledMarketCalendar::compile(1, slim_doc).unwrap();
    let now = ts("2026-07-13T14:30:00Z");
    assert_eq!(
        legacy_cal.evaluate_market(0, now),
        slim_cal.evaluate_market(0, now)
    );
}

#[test]
fn xnys_23_5_cross_midnight_half_days_and_holidays() {
    let cal = test_default_calendar();
    let xnys = cal.market_index("XNYS").unwrap();

    let sun_overnight = cal.evaluate_market(xnys, ts("2026-07-13T02:00:00Z"));
    assert_eq!(sun_overnight.status, MarketSessionKind::Overnight);
    assert_eq!(sun_overnight.local_hour, 22);
    assert_eq!(sun_overnight.tz_abbr.as_str(), "EDT");
    assert_eq!(sun_overnight.next_status, Some(MarketSessionKind::Pre));
    assert_eq!(
        sun_overnight.next_transition_ts,
        Some(ts("2026-07-13T08:00:00Z").as_second())
    );
    assert_eq!(sun_overnight.seconds_until_next, Some(6 * 3600));

    let mon_pre = cal.evaluate_market(xnys, ts("2026-07-13T08:00:00Z"));
    assert_eq!(mon_pre.status, MarketSessionKind::Pre);
    assert_eq!(mon_pre.next_status, Some(MarketSessionKind::Open));

    let wed_open = cal.evaluate_market(xnys, ts("2026-07-15T14:30:00Z"));
    assert_eq!(wed_open.status, MarketSessionKind::Open);
    assert_eq!(wed_open.next_status, Some(MarketSessionKind::Post));

    let wed_post = cal.evaluate_market(xnys, ts("2026-07-15T21:15:00Z"));
    assert_eq!(wed_post.status, MarketSessionKind::Post);
    assert_eq!(wed_post.next_status, Some(MarketSessionKind::Closed));

    let wed_gap = cal.evaluate_market(xnys, ts("2026-07-16T00:30:00Z"));
    assert_eq!(wed_gap.status, MarketSessionKind::Closed);
    assert_eq!(wed_gap.next_status, Some(MarketSessionKind::Overnight));
    assert_eq!(wed_gap.seconds_until_next, Some(30 * 60));

    let fri_evening_closed = cal.evaluate_market(xnys, ts("2026-07-18T01:30:00Z"));
    assert_eq!(fri_evening_closed.status, MarketSessionKind::Closed);
    assert_eq!(
        fri_evening_closed.next_status,
        Some(MarketSessionKind::Overnight)
    );
    assert_eq!(
        fri_evening_closed.next_transition_ts,
        Some(ts("2026-07-20T01:00:00Z").as_second())
    );

    let mlk_sun_night = cal.evaluate_market(xnys, ts("2026-01-19T02:00:00Z"));
    assert_eq!(mlk_sun_night.status, MarketSessionKind::Closed);
    assert_eq!(mlk_sun_night.override_kind, Some(DayOverrideKind::Holiday));
    assert_eq!(
        mlk_sun_night.next_transition_ts,
        Some(ts("2026-01-20T02:00:00Z").as_second())
    );

    let mlk_day = cal.evaluate_market(xnys, ts("2026-01-19T15:00:00Z"));
    assert_eq!(mlk_day.status, MarketSessionKind::Closed);
    assert_eq!(mlk_day.override_kind, Some(DayOverrideKind::Holiday));
    assert_eq!(mlk_day.next_status, Some(MarketSessionKind::Overnight));

    let black_friday_half = cal.evaluate_market(xnys, ts("2026-11-27T17:30:00Z"));
    assert_eq!(black_friday_half.status, MarketSessionKind::Open);
    assert_eq!(
        black_friday_half.override_kind,
        Some(DayOverrideKind::EarlyClose)
    );
    assert_eq!(black_friday_half.next_status, Some(MarketSessionKind::Post));
    assert_eq!(
        black_friday_half.next_transition_ts,
        Some(ts("2026-11-27T18:00:00Z").as_second())
    );
    let black_friday_post = cal.evaluate_market(xnys, ts("2026-11-27T21:00:00Z"));
    assert_eq!(black_friday_post.status, MarketSessionKind::Post);
    assert_eq!(
        black_friday_post.next_status,
        Some(MarketSessionKind::Closed)
    );
    assert_eq!(
        black_friday_post.next_transition_ts,
        Some(ts("2026-11-27T22:00:00Z").as_second())
    );
}

#[test]
fn europe_asia_cme_and_fx_schedules() {
    let cal = test_default_calendar();

    let xlon = cal.market_index("XLON").unwrap();
    let xlon_pre = cal.evaluate_market(xlon, ts("2026-07-15T06:55:00Z"));
    assert_eq!(xlon_pre.status, MarketSessionKind::Pre);
    assert_eq!(xlon_pre.tz_abbr.as_str(), "BST");
    assert_eq!(xlon_pre.next_status, Some(MarketSessionKind::Open));

    let xetr = cal.market_index("XETR").unwrap();
    assert_eq!(
        cal.evaluate_market(xetr, ts("2026-07-15T07:30:00Z")).status,
        MarketSessionKind::Open
    );

    let xpar = cal.market_index("XPAR").unwrap();
    assert_eq!(
        cal.evaluate_market(xpar, ts("2026-07-15T06:00:00Z")).status,
        MarketSessionKind::Pre
    );

    let xtks = cal.market_index("XTKS").unwrap();
    assert_eq!(
        cal.evaluate_market(xtks, ts("2026-07-15T03:00:00Z")).status,
        MarketSessionKind::Lunch
    );

    let xhkg = cal.market_index("XHKG").unwrap();
    assert_eq!(
        cal.evaluate_market(xhkg, ts("2026-07-15T04:15:00Z")).status,
        MarketSessionKind::Lunch
    );

    let xshg = cal.market_index("XSHG").unwrap();
    assert_eq!(
        cal.evaluate_market(xshg, ts("2026-07-15T01:20:00Z")).status,
        MarketSessionKind::Pre
    );
    let xshg_national = cal.evaluate_market(xshg, ts("2026-10-01T02:00:00Z"));
    assert_eq!(xshg_national.status, MarketSessionKind::Closed);
    assert_eq!(xshg_national.override_kind, Some(DayOverrideKind::Holiday));
    assert_eq!(
        xshg_national.next_transition_ts,
        Some(ts("2026-10-08T01:15:00Z").as_second())
    );

    let xses = cal.market_index("XSES").unwrap();
    assert_eq!(
        cal.evaluate_market(xses, ts("2026-07-15T04:30:00Z")).status,
        MarketSessionKind::Lunch
    );

    let xkrx = cal.market_index("XKRX").unwrap();
    let xkrx_csat_pre = cal.evaluate_market(xkrx, ts("2026-11-19T00:45:00Z"));
    assert_eq!(xkrx_csat_pre.status, MarketSessionKind::Pre);
    assert_eq!(
        xkrx_csat_pre.override_kind,
        Some(DayOverrideKind::SpecialHours)
    );

    let xasx = cal.market_index("XASX").unwrap();
    assert_eq!(
        cal.evaluate_market(xasx, ts("2026-07-15T01:00:00Z")).status,
        MarketSessionKind::Open
    );

    let xcme = cal.market_index("XCME").unwrap();
    let xcme_mon_eve = cal.evaluate_market(xcme, ts("2026-07-14T02:00:00Z"));
    assert_eq!(xcme_mon_eve.status, MarketSessionKind::Open);
    assert_eq!(xcme_mon_eve.next_status, Some(MarketSessionKind::Closed));
    assert_eq!(
        xcme_mon_eve.next_transition_ts,
        Some(ts("2026-07-14T21:00:00Z").as_second())
    );
    let xcme_maint = cal.evaluate_market(xcme, ts("2026-07-14T21:30:00Z"));
    assert_eq!(xcme_maint.status, MarketSessionKind::Closed);
    assert_eq!(xcme_maint.next_status, Some(MarketSessionKind::Open));

    let fx = cal.market_index("FX").unwrap();
    let fx_mon = cal.evaluate_market(fx, ts("2026-07-13T12:00:00Z"));
    assert_eq!(fx_mon.status, MarketSessionKind::Open);
    assert_eq!(fx_mon.next_status, Some(MarketSessionKind::Closed));
    assert_eq!(
        fx_mon.next_transition_ts,
        Some(ts("2026-07-17T21:00:00Z").as_second())
    );
}

#[test]
fn dst_spring_forward_and_fall_back_transitions_are_exact_and_minimal() {
    let cal = test_default_calendar();
    let xnys = cal.market_index("XNYS").unwrap();

    let spring_sun_pre_open = cal.evaluate_market(xnys, ts("2026-03-08T12:00:00Z"));
    assert_eq!(spring_sun_pre_open.tz_abbr.as_str(), "EDT");
    assert_eq!(spring_sun_pre_open.status, MarketSessionKind::Closed);
    assert_eq!(
        spring_sun_pre_open.next_transition_ts,
        Some(ts("2026-03-09T01:00:00Z").as_second())
    );

    let fall_back_entry = MarketCalendarEntry {
        mic: SmolStr::new_static("DSTTEST"),
        group: MarketGroup::Americas,
        timezone: SmolStr::new_static("America/New_York"),
        schedule: WeeklySchedule {
            sun: vec![
                SessionWindow {
                    kind: MarketSessionKind::Overnight,
                    start_min: 0,
                    end_min: 90,
                },
                SessionWindow {
                    kind: MarketSessionKind::Pre,
                    start_min: 90,
                    end_min: 180,
                },
                SessionWindow {
                    kind: MarketSessionKind::Pre,
                    start_min: 180,
                    end_min: 240,
                },
            ],
            ..empty_schedule()
        },
        overrides: Vec::new(),
    };
    let dst_cal = CompiledMarketCalendar::compile(1, sample_doc(vec![fall_back_entry])).unwrap();

    let edt_fold = dst_cal.evaluate_market(0, ts("2026-11-01T05:15:00Z"));
    assert_eq!(edt_fold.status, MarketSessionKind::Overnight);
    assert_eq!(
        edt_fold.next_transition_ts,
        Some(ts("2026-11-01T05:30:00Z").as_second())
    );

    let edt_pre_before_fold_revert = dst_cal.evaluate_market(0, ts("2026-11-01T05:45:00Z"));
    assert_eq!(edt_pre_before_fold_revert.status, MarketSessionKind::Pre);
    assert_eq!(
        edt_pre_before_fold_revert.next_status,
        Some(MarketSessionKind::Overnight)
    );
    assert_eq!(
        edt_pre_before_fold_revert.next_transition_ts,
        Some(ts("2026-11-01T06:00:00Z").as_second())
    );
    assert_eq!(
        dst_cal
            .evaluate_market(0, ts("2026-11-01T05:59:59Z"))
            .status,
        MarketSessionKind::Pre
    );
    assert_eq!(
        dst_cal
            .evaluate_market(0, ts("2026-11-01T06:00:00Z"))
            .status,
        MarketSessionKind::Overnight
    );

    let est_fold = dst_cal.evaluate_market(0, ts("2026-11-01T06:15:00Z"));
    assert_eq!(est_fold.status, MarketSessionKind::Overnight);
    assert_eq!(
        est_fold.next_transition_ts,
        Some(ts("2026-11-01T06:30:00Z").as_second())
    );
    assert_eq!(est_fold.seconds_until_next, Some(15 * 60));

    let spring_gap_entry = MarketCalendarEntry {
        mic: SmolStr::new_static("GAPTEST"),
        group: MarketGroup::Americas,
        timezone: SmolStr::new_static("America/New_York"),
        schedule: WeeklySchedule {
            sun: vec![
                SessionWindow {
                    kind: MarketSessionKind::Overnight,
                    start_min: 60,
                    end_min: 150,
                },
                SessionWindow {
                    kind: MarketSessionKind::Pre,
                    start_min: 150,
                    end_min: 165,
                },
                SessionWindow {
                    kind: MarketSessionKind::Overnight,
                    start_min: 165,
                    end_min: 240,
                },
            ],
            ..empty_schedule()
        },
        overrides: Vec::new(),
    };
    let gap_cal = CompiledMarketCalendar::compile(1, sample_doc(vec![spring_gap_entry])).unwrap();
    let before_gap = gap_cal.evaluate_market(0, ts("2026-03-08T06:30:00Z"));
    assert_eq!(before_gap.status, MarketSessionKind::Overnight);
    assert_eq!(before_gap.next_status, Some(MarketSessionKind::Closed));
    assert_eq!(
        before_gap.next_transition_ts,
        Some(ts("2026-03-08T08:00:00Z").as_second())
    );

    let spring_gap_change_entry = MarketCalendarEntry {
        mic: SmolStr::new_static("GAPCHG"),
        group: MarketGroup::Americas,
        timezone: SmolStr::new_static("America/New_York"),
        schedule: WeeklySchedule {
            sun: vec![
                SessionWindow {
                    kind: MarketSessionKind::Overnight,
                    start_min: 60,
                    end_min: 135,
                },
                SessionWindow {
                    kind: MarketSessionKind::Pre,
                    start_min: 135,
                    end_min: 240,
                },
            ],
            ..empty_schedule()
        },
        overrides: Vec::new(),
    };
    let gap_chg_cal =
        CompiledMarketCalendar::compile(1, sample_doc(vec![spring_gap_change_entry])).unwrap();
    let gap_chg = gap_chg_cal.evaluate_market(0, ts("2026-03-08T06:30:00Z"));
    assert_eq!(gap_chg.status, MarketSessionKind::Overnight);
    assert_eq!(gap_chg.next_status, Some(MarketSessionKind::Pre));
    assert_eq!(
        gap_chg.next_transition_ts,
        Some(ts("2026-03-08T07:00:00Z").as_second())
    );
    assert_eq!(
        gap_chg_cal
            .evaluate_market(0, ts("2026-03-08T06:59:59Z"))
            .status,
        MarketSessionKind::Overnight
    );
    assert_eq!(
        gap_chg_cal
            .evaluate_market(0, ts("2026-03-08T07:00:00Z"))
            .status,
        MarketSessionKind::Pre
    );

    let spring_open_at_gap = MarketCalendarEntry {
        mic: SmolStr::new_static("GAPOPEN"),
        group: MarketGroup::Americas,
        timezone: SmolStr::new_static("America/New_York"),
        schedule: WeeklySchedule {
            sun: vec![SessionWindow {
                kind: MarketSessionKind::Open,
                start_min: 135,
                end_min: 240,
            }],
            ..empty_schedule()
        },
        overrides: Vec::new(),
    };
    let gap_open_cal =
        CompiledMarketCalendar::compile(1, sample_doc(vec![spring_open_at_gap])).unwrap();
    let closed_before_gap = gap_open_cal.evaluate_market(0, ts("2026-03-08T06:30:00Z"));
    assert_eq!(closed_before_gap.status, MarketSessionKind::Closed);
    assert_eq!(closed_before_gap.next_status, Some(MarketSessionKind::Open));
    assert_eq!(
        closed_before_gap.next_transition_ts,
        Some(ts("2026-03-08T07:00:00Z").as_second())
    );

    let lord_howe_entry = MarketCalendarEntry {
        mic: SmolStr::new_static("LHITEST"),
        group: MarketGroup::AsiaPacific,
        timezone: SmolStr::new_static("Australia/Lord_Howe"),
        schedule: WeeklySchedule {
            sun: vec![
                SessionWindow {
                    kind: MarketSessionKind::Pre,
                    start_min: 60,
                    end_min: 105,
                },
                SessionWindow {
                    kind: MarketSessionKind::Open,
                    start_min: 105,
                    end_min: 240,
                },
            ],
            ..empty_schedule()
        },
        overrides: Vec::new(),
    };
    let lhi_cal = CompiledMarketCalendar::compile(1, sample_doc(vec![lord_howe_entry])).unwrap();
    let lhi_before_fold = lhi_cal.evaluate_market(0, ts("2026-04-04T14:50:00Z"));
    assert_eq!(lhi_before_fold.status, MarketSessionKind::Open);
    assert_eq!(
        lhi_before_fold.next_transition_ts,
        Some(ts("2026-04-04T15:00:00Z").as_second())
    );
    assert_eq!(lhi_before_fold.next_status, Some(MarketSessionKind::Pre));

    let havana_midnight_dst = MarketCalendarEntry {
        mic: SmolStr::new_static("HAVANA"),
        group: MarketGroup::Americas,
        timezone: SmolStr::new_static("America/Havana"),
        schedule: WeeklySchedule {
            sat: vec![SessionWindow {
                kind: MarketSessionKind::Open,
                start_min: 1380,
                end_min: 1440,
            }],
            sun: vec![SessionWindow {
                kind: MarketSessionKind::Pre,
                start_min: 30,
                end_min: 120,
            }],
            ..empty_schedule()
        },
        overrides: Vec::new(),
    };
    let hav_cal =
        CompiledMarketCalendar::compile(1, sample_doc(vec![havana_midnight_dst])).unwrap();
    let hav_snap = hav_cal.evaluate_market(0, ts("2026-03-08T04:30:00Z"));
    assert_eq!(hav_snap.status, MarketSessionKind::Open);
    assert_eq!(hav_snap.next_status, Some(MarketSessionKind::Pre));
    assert_eq!(
        hav_snap.next_transition_ts,
        Some(ts("2026-03-08T05:00:00Z").as_second())
    );
}

#[test]
fn pinned_evaluation_indices_and_lookahead_edge_cases() {
    assert_eq!(PINNED_EVAL_INLINE_CAP, 5);
    let cal = test_default_calendar();
    let mut out: PinnedMarketEvalVec = PinnedMarketEvalVec::new();

    let min_empty = cal.evaluate_pinned_into(&[], ts("2026-07-15T14:30:00Z"), &mut out);
    assert_eq!(min_empty, None);
    assert!(out.is_empty());
    assert!(!out.spilled());

    let pinned = vec![
        SmolStr::new_static("UNKNOWN"),
        SmolStr::new_static("XNYS"),
        SmolStr::new_static("XLON"),
        SmolStr::new_static("XSHG"),
        SmolStr::new_static("FX"),
    ];
    let min_ts = cal.evaluate_pinned_into(&pinned, ts("2026-07-15T14:30:00Z"), &mut out);
    assert_eq!(out.len(), 4);
    assert!(!out.spilled());
    assert_eq!(out[0].mic.as_str(), "XNYS");
    assert_eq!(out[0].status, MarketSessionKind::Open);
    assert_eq!(out[1].mic.as_str(), "XLON");
    assert_eq!(out[1].status, MarketSessionKind::Open);
    assert_eq!(out[2].mic.as_str(), "XSHG");
    assert_eq!(out[2].status, MarketSessionKind::Closed);
    assert_eq!(out[3].mic.as_str(), "FX");
    assert_eq!(out[3].status, MarketSessionKind::Open);
    assert_eq!(min_ts, Some(ts("2026-07-15T15:30:00Z").as_second()));

    let mut idx_out = PinnedMarketEvalVec::new();
    let idx_min_ts = cal.evaluate_pinned_indices_into(
        &[999, 0, 2, 7, 12],
        ts("2026-07-15T14:30:00Z"),
        &mut idx_out,
    );
    assert_eq!(idx_min_ts, min_ts);
    assert_eq!(idx_out, out);

    let pinned_5 = vec![
        SmolStr::new_static("XNYS"),
        SmolStr::new_static("XLON"),
        SmolStr::new_static("XSHG"),
        SmolStr::new_static("XHKG"),
        SmolStr::new_static("FX"),
    ];
    let min_5_ts = cal.evaluate_pinned_into(&pinned_5, ts("2026-07-15T14:30:00Z"), &mut out);
    assert_eq!(out.len(), 5);
    assert!(!out.spilled());
    assert_eq!(out[3].mic.as_str(), "XHKG");
    assert_eq!(out[3].status, MarketSessionKind::Closed);
    assert_eq!(min_5_ts, Some(ts("2026-07-15T15:30:00Z").as_second()));

    let full_24_7 = MarketCalendarEntry {
        mic: SmolStr::new_static("ALLOPEN"),
        group: MarketGroup::DerivativesFx,
        timezone: SmolStr::new_static("America/New_York"),
        schedule: WeeklySchedule {
            mon: vec![SessionWindow {
                kind: MarketSessionKind::Open,
                start_min: 0,
                end_min: 1440,
            }],
            tue: vec![SessionWindow {
                kind: MarketSessionKind::Open,
                start_min: 0,
                end_min: 1440,
            }],
            wed: vec![SessionWindow {
                kind: MarketSessionKind::Open,
                start_min: 0,
                end_min: 1440,
            }],
            thu: vec![SessionWindow {
                kind: MarketSessionKind::Open,
                start_min: 0,
                end_min: 1440,
            }],
            fri: vec![SessionWindow {
                kind: MarketSessionKind::Open,
                start_min: 0,
                end_min: 1440,
            }],
            sat: vec![SessionWindow {
                kind: MarketSessionKind::Open,
                start_min: 0,
                end_min: 1440,
            }],
            sun: vec![SessionWindow {
                kind: MarketSessionKind::Open,
                start_min: 0,
                end_min: 1440,
            }],
        },
        overrides: Vec::new(),
    };
    let all_closed = MarketCalendarEntry {
        mic: SmolStr::new_static("ALLCLOSED"),
        schedule: empty_schedule(),
        ..sample_entry("ALLCLOSED", "America/New_York")
    };
    let edge_cal =
        CompiledMarketCalendar::compile(1, sample_doc(vec![full_24_7, all_closed])).unwrap();
    assert_eq!(
        edge_cal
            .evaluate_market(0, ts("2026-03-01T12:00:00Z"))
            .next_transition_ts,
        None
    );
    assert_eq!(
        edge_cal
            .evaluate_market(1, ts("2026-03-01T12:00:00Z"))
            .next_transition_ts,
        None
    );
    let mut edge_out = PinnedMarketEvalVec::new();
    assert_eq!(
        edge_cal.evaluate_pinned_into(
            &[SmolStr::new_static("ALLOPEN")],
            ts("2026-07-15T12:00:00Z"),
            &mut edge_out,
        ),
        None
    );
    assert_eq!(
        edge_cal.evaluate_pinned_indices_into(&[0], ts("2026-07-15T12:00:00Z"), &mut edge_out),
        None
    );

    let max_ts = Timestamp::MAX;
    assert_eq!(edge_cal.evaluate_market(0, max_ts).next_transition_ts, None);
    assert_eq!(edge_cal.evaluate_market(1, max_ts).next_transition_ts, None);
}

#[test]
fn compile_rejects_all_invalid_document_variants() {
    let mut doc = sample_doc(vec![sample_entry("XNYS", "America/New_York")]);
    doc.schema_version = 2;
    assert_eq!(
        CompiledMarketCalendar::compile(1, doc).unwrap_err(),
        CalendarCompileError::UnsupportedSchemaVersion { actual: 2 }
    );

    assert_eq!(
        CompiledMarketCalendar::compile(1, sample_doc(Vec::new())).unwrap_err(),
        CalendarCompileError::InvalidMarketCount {
            actual: 0,
            max: MAX_MARKETS,
        }
    );

    let too_many: Vec<_> = (0..=MAX_MARKETS)
        .map(|i| sample_entry(&format!("M{i}"), "UTC"))
        .collect();
    assert_eq!(
        CompiledMarketCalendar::compile(1, sample_doc(too_many)).unwrap_err(),
        CalendarCompileError::InvalidMarketCount {
            actual: MAX_MARKETS + 1,
            max: MAX_MARKETS,
        }
    );

    let mut bad_cov_from = sample_doc(vec![sample_entry("XNYS", "UTC")]);
    bad_cov_from.coverage.from = SmolStr::new_static("2026-02-30");
    assert_eq!(
        CompiledMarketCalendar::compile(1, bad_cov_from).unwrap_err(),
        CalendarCompileError::InvalidCoverageDate {
            value: SmolStr::new_static("2026-02-30"),
        }
    );

    let mut bad_cov_fmt = sample_doc(vec![sample_entry("XNYS", "UTC")]);
    bad_cov_fmt.coverage.to = SmolStr::new_static("2026/12/31");
    assert_eq!(
        CompiledMarketCalendar::compile(1, bad_cov_fmt).unwrap_err(),
        CalendarCompileError::InvalidCoverageDate {
            value: SmolStr::new_static("2026/12/31"),
        }
    );

    let mut bad_cov_non_digit = sample_doc(vec![sample_entry("XNYS", "UTC")]);
    bad_cov_non_digit.coverage.from = SmolStr::new_static("202a-01-01");
    assert_eq!(
        CompiledMarketCalendar::compile(1, bad_cov_non_digit).unwrap_err(),
        CalendarCompileError::InvalidCoverageDate {
            value: SmolStr::new_static("202a-01-01"),
        }
    );

    let mut bad_cov_order = sample_doc(vec![sample_entry("XNYS", "UTC")]);
    bad_cov_order.coverage = CalendarCoverage {
        from: SmolStr::new_static("2026-12-31"),
        to: SmolStr::new_static("2026-01-01"),
    };
    assert_eq!(
        CompiledMarketCalendar::compile(1, bad_cov_order).unwrap_err(),
        CalendarCompileError::InvalidCoverageOrder {
            from: SmolStr::new_static("2026-12-31"),
            to: SmolStr::new_static("2026-01-01"),
        }
    );

    for bad_mic in ["", "xnys", "X-NYS", "ABCDEFGHIJKLMNOPQ"] {
        assert_eq!(
            CompiledMarketCalendar::compile(1, sample_doc(vec![sample_entry(bad_mic, "UTC")]))
                .unwrap_err(),
            CalendarCompileError::InvalidMarketMic {
                mic: SmolStr::new(bad_mic),
            }
        );
    }

    assert_eq!(
        CompiledMarketCalendar::compile(
            1,
            sample_doc(vec![
                sample_entry("XNYS", "UTC"),
                sample_entry("XNYS", "UTC")
            ])
        )
        .unwrap_err(),
        CalendarCompileError::DuplicateMarketMic {
            mic: SmolStr::new_static("XNYS"),
        }
    );

    assert_eq!(
        CompiledMarketCalendar::compile(
            1,
            sample_doc(vec![sample_entry("XNYS", "Mars/Olympus_Mons")])
        )
        .unwrap_err(),
        CalendarCompileError::InvalidTimezone {
            mic: SmolStr::new_static("XNYS"),
            timezone: SmolStr::new_static("Mars/Olympus_Mons"),
        }
    );

    let bad_windows = [
        vec![SessionWindow {
            kind: MarketSessionKind::Closed,
            start_min: 0,
            end_min: 60,
        }],
        vec![SessionWindow {
            kind: MarketSessionKind::Open,
            start_min: 100,
            end_min: 100,
        }],
        vec![SessionWindow {
            kind: MarketSessionKind::Open,
            start_min: 100,
            end_min: 1441,
        }],
        vec![
            SessionWindow {
                kind: MarketSessionKind::Pre,
                start_min: 100,
                end_min: 200,
            },
            SessionWindow {
                kind: MarketSessionKind::Open,
                start_min: 150,
                end_min: 300,
            },
        ],
    ];
    for wins in bad_windows {
        let mut entry = sample_entry("XNYS", "UTC");
        entry.schedule.mon = wins;
        assert!(matches!(
            CompiledMarketCalendar::compile(1, sample_doc(vec![entry])).unwrap_err(),
            CalendarCompileError::InvalidSessionWindow { .. }
        ));
    }

    let mut bad_ov_date = sample_entry("XNYS", "UTC");
    bad_ov_date.overrides.push(DayOverride {
        date: SmolStr::new_static("2026-13-01"),
        kind: DayOverrideKind::Holiday,
        reason: LocalizedLabel {
            en: SmolStr::new_static("Bad"),
            zh: SmolStr::new_static("Bad"),
        },
        sessions: Vec::new(),
    });
    assert_eq!(
        CompiledMarketCalendar::compile(1, sample_doc(vec![bad_ov_date])).unwrap_err(),
        CalendarCompileError::InvalidOverrideDate {
            mic: SmolStr::new_static("XNYS"),
            date: SmolStr::new_static("2026-13-01"),
        }
    );

    let mut dup_ov = sample_entry("XNYS", "UTC");
    let ov_item = DayOverride {
        date: SmolStr::new_static("2026-05-01"),
        kind: DayOverrideKind::Holiday,
        reason: LocalizedLabel {
            en: SmolStr::new_static("May Day"),
            zh: SmolStr::new_static("五一"),
        },
        sessions: Vec::new(),
    };
    dup_ov.overrides = vec![ov_item.clone(), ov_item];
    assert_eq!(
        CompiledMarketCalendar::compile(1, sample_doc(vec![dup_ov])).unwrap_err(),
        CalendarCompileError::UnsortedOrDuplicateOverrideDate {
            mic: SmolStr::new_static("XNYS"),
            date: SmolStr::new_static("2026-05-01"),
        }
    );

    let mut huge_markets = Vec::new();
    for m_idx in 0..50 {
        let mut e = sample_entry(&format!("M{m_idx}"), "UTC");
        let day: Vec<_> = (0..1440u16)
            .step_by(2)
            .map(|s| SessionWindow {
                kind: MarketSessionKind::Open,
                start_min: s,
                end_min: s + 1,
            })
            .collect();
        e.schedule.mon = day.clone();
        e.schedule.tue = day;
        huge_markets.push(e);
    }
    assert_eq!(
        CompiledMarketCalendar::compile(1, sample_doc(huge_markets)).unwrap_err(),
        CalendarCompileError::TooManyWindows {
            max: MAX_COMPILED_WINDOWS,
        }
    );

    let mut ov_heavy = Vec::new();
    for m_idx in 0..20 {
        let mut e = sample_entry(&format!("OV{m_idx}"), "UTC");
        e.overrides = (0..4000u32)
            .map(|d| {
                let year = 2000 + d / 336;
                let doy = d % 336;
                let month = (doy / 28) + 1;
                let day = (doy % 28) + 1;
                DayOverride {
                    date: SmolStr::new(format!("{year:04}-{month:02}-{day:02}")),
                    kind: DayOverrideKind::Holiday,
                    reason: LocalizedLabel {
                        en: SmolStr::new_static("H"),
                        zh: SmolStr::new_static("H"),
                    },
                    sessions: Vec::new(),
                }
            })
            .collect();
        ov_heavy.push(e);
    }
    assert_eq!(
        CompiledMarketCalendar::compile(1, sample_doc(ov_heavy)).unwrap_err(),
        CalendarCompileError::TooManyWindows {
            max: MAX_COMPILED_WINDOWS,
        }
    );
}

#[test]
fn in_memory_kytrix_hub_market_calendar_source_contract() {
    let hub = InMemoryKytrixHub::new();
    let rx = hub.subscribe();
    let init = hub.current();
    assert_eq!(init.generation, 1);
    assert_eq!(init.source_tier, CalendarSourceTier::EmbeddedBaseline);
    assert!(!init.syncing);
    assert_eq!(init.calendar.market_count(), 13);
    assert_eq!(hub.calendar_refresh_calls(), 0);

    hub.refresh_now();
    hub.refresh_now();
    assert_eq!(hub.calendar_refresh_calls(), 2);

    hub.set_market_calendar(MarketCalendarState {
        calendar: Arc::clone(&init.calendar),
        generation: 99,
        source_tier: CalendarSourceTier::EmbeddedBaseline,
        syncing: true,
        last_synced_at_ms: Some(UnixMillis::new(1234).unwrap()),
        last_error: Some(SmolStr::new_static("transient")),
    });
    let after_meta = rx.borrow().clone();
    assert_eq!(after_meta.generation, 1);
    assert!(after_meta.syncing);
    assert_eq!(after_meta.last_error.as_deref(), Some("transient"));

    let new_cal = fallback_default_calendar();
    hub.set_market_calendar(MarketCalendarState {
        calendar: Arc::clone(&new_cal),
        generation: 0,
        source_tier: CalendarSourceTier::RemoteFresh,
        syncing: false,
        last_synced_at_ms: Some(UnixMillis::new(5678).unwrap()),
        last_error: None,
    });
    let after_cal = rx.borrow().clone();
    assert_eq!(after_cal.generation, 2);
    assert_eq!(after_cal.source_tier, CalendarSourceTier::RemoteFresh);
    assert!(Arc::ptr_eq(&after_cal.calendar, &new_cal));

    hub.set_market_calendar(MarketCalendarState {
        calendar: test_default_calendar(),
        generation: 10,
        source_tier: CalendarSourceTier::DiskCached,
        syncing: false,
        last_synced_at_ms: None,
        last_error: None,
    });
    assert_eq!(hub.current().generation, 10);
}

#[test]
fn in_memory_kytrix_hub_concurrent_set_market_calendar_is_strictly_monotonic() {
    let hub = Arc::new(InMemoryKytrixHub::new());
    let mut handles = Vec::new();
    for worker in 0..4usize {
        let h = Arc::clone(&hub);
        handles.push(std::thread::spawn(move || {
            for iter in 0..25usize {
                let cal = Arc::new(
                    CompiledMarketCalendar::compile(
                        (worker * 25 + iter + 2) as u64,
                        sample_doc(vec![sample_entry("XNYS", "UTC")]),
                    )
                    .unwrap(),
                );
                h.set_market_calendar(MarketCalendarState {
                    calendar: cal,
                    generation: 0,
                    source_tier: CalendarSourceTier::RemoteFresh,
                    syncing: false,
                    last_synced_at_ms: None,
                    last_error: None,
                });
            }
        }));
    }
    for handle in handles {
        handle.join().unwrap();
    }
    assert_eq!(hub.current().generation, 101);
}

fn arb_day_windows() -> impl Strategy<Value = Vec<SessionWindow>> {
    prop::collection::vec((0u8..5, 0u16..24, 1u16..6), 0..5).prop_map(|raw| {
        let mut out: Vec<SessionWindow> = Vec::new();
        let mut cursor = 0u16;
        for (kind_idx, start_step, dur_hours) in raw {
            let start = cursor.saturating_add(start_step * 30);
            if start >= 1440 {
                break;
            }
            let end = (start + dur_hours * 60).min(1440);
            let kind = match kind_idx {
                0 => MarketSessionKind::Pre,
                1 => MarketSessionKind::Open,
                2 => MarketSessionKind::Lunch,
                3 => MarketSessionKind::Post,
                _ => MarketSessionKind::Overnight,
            };
            out.push(SessionWindow {
                kind,
                start_min: start,
                end_min: end,
            });
            cursor = end;
        }
        out
    })
}

fn arb_fine_dst_windows() -> impl Strategy<Value = Vec<SessionWindow>> {
    prop::collection::vec((0u8..5, 0u16..18, 1u16..10), 1..6).prop_map(|raw| {
        let mut out: Vec<SessionWindow> = Vec::new();
        let mut cursor = 0u16;
        for (kind_idx, gap_steps, dur_steps) in raw {
            let start = cursor.saturating_add(gap_steps * 15);
            if start >= 1440 {
                break;
            }
            let end = (start + dur_steps * 15).min(1440);
            let kind = match kind_idx {
                0 => MarketSessionKind::Pre,
                1 => MarketSessionKind::Open,
                2 => MarketSessionKind::Lunch,
                3 => MarketSessionKind::Post,
                _ => MarketSessionKind::Overnight,
            };
            out.push(SessionWindow {
                kind,
                start_min: start,
                end_min: end,
            });
            cursor = end;
        }
        out
    })
}

proptest! {
    #[test]
    fn canonical_calendar_transition_boundary_and_minimality_invariant(
        market_idx in 0usize..13,
        ts_sec in 1_735_689_600i64..1_861_920_000i64,
    ) {
        let cal = test_default_calendar();
        let now = Timestamp::from_second(ts_sec).unwrap();
        let snap = cal.evaluate_market(market_idx, now);
        if let Some(next_ts) = snap.next_transition_ts {
            prop_assert!(next_ts > ts_sec);
            let before_next =
                cal.evaluate_market(market_idx, Timestamp::from_second(next_ts - 1).unwrap());
            prop_assert_eq!(before_next.status, snap.status);
            let at_next = cal.evaluate_market(market_idx, Timestamp::from_second(next_ts).unwrap());
            prop_assert_ne!(at_next.status, snap.status);
            prop_assert_eq!(snap.next_status, Some(at_next.status));
            prop_assert_eq!(snap.seconds_until_next, Some((next_ts - ts_sec) as u64));
        }
    }

    #[test]
    fn arbitrary_schedule_and_dst_transition_boundary_and_minimality_invariant(
        tz_idx in 0usize..5,
        mon in arb_day_windows(),
        tue in arb_day_windows(),
        wed in arb_day_windows(),
        thu in arb_day_windows(),
        fri in arb_day_windows(),
        sat in arb_day_windows(),
        sun in arb_day_windows(),
        ts_sec in 1_772_800_000i64..1_793_600_000i64,
    ) {
        let tz = match tz_idx {
            0 => "America/New_York",
            1 => "Europe/London",
            2 => "Australia/Sydney",
            3 => "Australia/Lord_Howe",
            _ => "UTC",
        };
        let mut entry = sample_entry("SYNTH", tz);
        entry.schedule = WeeklySchedule {
            mon,
            tue,
            wed,
            thu,
            fri,
            sat,
            sun,
        };
        let cal = CompiledMarketCalendar::compile(1, sample_doc(vec![entry])).unwrap();
        let now = Timestamp::from_second(ts_sec).unwrap();
        let snap = cal.evaluate_market(0, now);
        if let Some(next_ts) = snap.next_transition_ts {
            prop_assert!(next_ts > ts_sec);
            prop_assert!(next_ts - ts_sec <= i64::from(MAX_LOOKAHEAD_DAYS + 1) * 86_400);
            let before_next =
                cal.evaluate_market(0, Timestamp::from_second(next_ts - 1).unwrap());
            prop_assert_eq!(before_next.status, snap.status);
            let at_next = cal.evaluate_market(0, Timestamp::from_second(next_ts).unwrap());
            prop_assert_ne!(at_next.status, snap.status);
            prop_assert_eq!(snap.next_status, Some(at_next.status));
            prop_assert_eq!(snap.seconds_until_next, Some((next_ts - ts_sec) as u64));
        }
    }

    #[test]
    fn dst_window_fine_schedule_minimality_invariant(
        case_idx in 0usize..7,
        day_wins in arb_fine_dst_windows(),
        offset_min in -240i64..240i64,
    ) {
        let (tz, anchor_iso) = match case_idx {
            0 => ("America/New_York", "2026-03-08T07:00:00Z"),
            1 => ("America/New_York", "2026-11-01T06:00:00Z"),
            2 => ("Australia/Sydney", "2026-04-04T16:00:00Z"),
            3 => ("Australia/Sydney", "2026-10-03T16:00:00Z"),
            4 => ("Australia/Lord_Howe", "2026-04-04T15:00:00Z"),
            5 => ("America/Havana", "2026-03-08T05:00:00Z"),
            _ => ("America/Santiago", "2026-04-05T03:00:00Z"),
        };
        let mut entry = sample_entry("DSTPRO", tz);
        entry.schedule = WeeklySchedule {
            mon: day_wins.clone(),
            tue: day_wins.clone(),
            wed: day_wins.clone(),
            thu: day_wins.clone(),
            fri: day_wins.clone(),
            sat: day_wins.clone(),
            sun: day_wins,
        };
        let cal = CompiledMarketCalendar::compile(1, sample_doc(vec![entry])).unwrap();
        let ts_sec = ts(anchor_iso).as_second() + offset_min * 60;
        let now = Timestamp::from_second(ts_sec).unwrap();
        let snap = cal.evaluate_market(0, now);
        if let Some(next_ts) = snap.next_transition_ts {
            prop_assert!(next_ts > ts_sec);
            let at_next = cal.evaluate_market(0, Timestamp::from_second(next_ts).unwrap());
            prop_assert_ne!(at_next.status, snap.status);
            prop_assert_eq!(snap.next_status, Some(at_next.status));
            let mut probe = ts_sec + 60;
            while probe < next_ts {
                let st = cal.evaluate_market(0, Timestamp::from_second(probe).unwrap()).status;
                prop_assert_eq!(st, snap.status, "missed earlier transition at {} (reported {})", probe, next_ts);
                probe += 60;
            }
            let just_before = cal.evaluate_market(0, Timestamp::from_second(next_ts - 1).unwrap());
            prop_assert_eq!(just_before.status, snap.status);
        }
    }
}

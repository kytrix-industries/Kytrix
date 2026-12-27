use std::sync::Arc;

use i18n::{locale::Locale, translate::Translate};
use kytrix_model::{
    calendar::{
        CalendarCoverage, CalendarSourceTier, CompiledMarketCalendar, DayOverride, DayOverrideKind,
        MARKET_CALENDAR_SCHEMA_VERSION, MarketCalendarDocument, MarketCalendarEntry,
        MarketCalendarState, MarketEvalSnapshot, MarketGroup, MarketSessionKind, WeeklySchedule,
    },
    domains::{AsciiCode8, AsciiCode16, LocalizedLabel},
};
use smol_str::SmolStr;
use ui::{
    event::{InputKind, Modifiers},
    headless::{HeadlessApp, HeadlessBackend},
    kit::context::UiContext,
    math::{LogicalSize, ScaleFactor, px},
    style::{LayoutStyle, VisualStyle},
    theme::{Theme, ThemeConfig},
};

use super::sessions_popover::{
    SESSIONS_POPOVER_WIDTH, SessionsPopover, SessionsPopoverInput, format_override_badge_label,
};

fn label(en: &str, zh: &str) -> LocalizedLabel {
    LocalizedLabel {
        en: SmolStr::new(en),
        zh: SmolStr::new(zh),
    }
}

fn make_snapshot(
    market_idx: u16,
    mic: &'static str,
    status: MarketSessionKind,
    override_kind: Option<DayOverrideKind>,
    override_idx: Option<u16>,
    next_status: Option<MarketSessionKind>,
    seconds_until_next: Option<u64>,
) -> MarketEvalSnapshot {
    MarketEvalSnapshot {
        market_idx,
        mic: AsciiCode16::new_static(mic),
        group: MarketGroup::Americas,
        status,
        local_hour: 20,
        local_minute: 57,
        tz_abbr: AsciiCode8::new_static("EST"),
        next_status,
        next_transition_ts: seconds_until_next.map(|s| s as i64),
        seconds_until_next,
        override_kind,
        override_idx,
        is_estimated: false,
    }
}

fn test_calendar_with_overrides() -> Arc<CompiledMarketCalendar> {
    let empty_schedule = WeeklySchedule {
        mon: Vec::new(),
        tue: Vec::new(),
        wed: Vec::new(),
        thu: Vec::new(),
        fri: Vec::new(),
        sat: Vec::new(),
        sun: Vec::new(),
    };
    let doc = MarketCalendarDocument {
        schema_version: MARKET_CALENDAR_SCHEMA_VERSION,
        generated_at_ms: 0,
        coverage: CalendarCoverage {
            from: SmolStr::new_static("2026-01-01"),
            to: SmolStr::new_static("2026-12-31"),
        },
        markets: vec![
            MarketCalendarEntry {
                mic: SmolStr::new_static("XNYS"),
                group: MarketGroup::Americas,
                timezone: SmolStr::new_static("America/New_York"),
                schedule: empty_schedule.clone(),
                overrides: vec![DayOverride {
                    date: SmolStr::new_static("2026-01-02"),
                    kind: DayOverrideKind::SpecialHours,
                    reason: label("Pre-Holiday Overnight Closed", "节假日前夜盘休市"),
                    sessions: Vec::new(),
                }],
            },
            MarketCalendarEntry {
                mic: SmolStr::new_static("XNAS"),
                group: MarketGroup::Americas,
                timezone: SmolStr::new_static("America/New_York"),
                schedule: empty_schedule.clone(),
                overrides: vec![
                    DayOverride {
                        date: SmolStr::new_static("2026-01-03"),
                        kind: DayOverrideKind::Holiday,
                        reason: label("Exchange Holiday", "圣诞节休市"),
                        sessions: Vec::new(),
                    },
                    DayOverride {
                        date: SmolStr::new_static("2026-01-04"),
                        kind: DayOverrideKind::AdHocHalt,
                        reason: label(
                            "Emergency Exchange Connectivity Outage Recovery",
                            "交易所突发故障临时停盘恢复中",
                        ),
                        sessions: Vec::new(),
                    },
                ],
            },
            MarketCalendarEntry {
                mic: SmolStr::new_static("XLON"),
                group: MarketGroup::Europe,
                timezone: SmolStr::new_static("Europe/London"),
                schedule: empty_schedule,
                overrides: Vec::new(),
            },
        ],
    };
    Arc::new(CompiledMarketCalendar::compile(1, doc).expect("compile test calendar"))
}

#[test]
fn format_override_badge_label_deduplicates_and_falls_back_across_all_kinds() {
    let tr_zh = Translate::new(i18n_locales::catalog::embedded(), Locale::ZhCn);
    let tr_en = Translate::new(i18n_locales::catalog::embedded(), Locale::En);

    assert_eq!(
        format_override_badge_label(
            DayOverrideKind::Holiday,
            Some(&label("Christmas Day", "圣诞节休市")),
            &tr_zh,
        )
        .as_str(),
        "圣诞节休市"
    );
    assert_eq!(
        format_override_badge_label(
            DayOverrideKind::Holiday,
            Some(&label("Christmas Day", "圣诞节休市")),
            &tr_en,
        )
        .as_str(),
        "Holiday · Christmas Day"
    );
    assert_eq!(
        format_override_badge_label(
            DayOverrideKind::Holiday,
            Some(&label("Christmas Day", "圣诞节")),
            &tr_zh,
        )
        .as_str(),
        "休市 · 圣诞节"
    );
    assert_eq!(
        format_override_badge_label(
            DayOverrideKind::Holiday,
            Some(&label("exchange holiday", "交易所休市")),
            &tr_en,
        )
        .as_str(),
        "exchange holiday"
    );

    assert_eq!(
        format_override_badge_label(
            DayOverrideKind::EarlyClose,
            Some(&label("Christmas Eve", "平安夜提前休市")),
            &tr_zh,
        )
        .as_str(),
        "平安夜提前休市"
    );
    assert_eq!(
        format_override_badge_label(
            DayOverrideKind::EarlyClose,
            Some(&label("Christmas Eve", "平安夜半日市")),
            &tr_zh,
        )
        .as_str(),
        "提前休市 · 平安夜半日市"
    );
    assert_eq!(
        format_override_badge_label(
            DayOverrideKind::EarlyClose,
            Some(&label("Early Close", "提前休市")),
            &tr_en,
        )
        .as_str(),
        "Early Close"
    );
    assert_eq!(
        format_override_badge_label(
            DayOverrideKind::EarlyClose,
            Some(&label("Early Close", "提前休市")),
            &tr_zh,
        )
        .as_str(),
        "提前休市"
    );
    assert_eq!(
        format_override_badge_label(
            DayOverrideKind::EarlyClose,
            Some(&label("Thanksgiving early close", "感恩节提前休市")),
            &tr_en,
        )
        .as_str(),
        "Thanksgiving early close"
    );

    assert_eq!(
        format_override_badge_label(
            DayOverrideKind::SpecialHours,
            Some(&label("Pre-Holiday Overnight Closed", "节假日前夜盘休市")),
            &tr_en,
        )
        .as_str(),
        "Special Hours · Pre-Holiday Overnight Closed"
    );
    assert_eq!(
        format_override_badge_label(
            DayOverrideKind::SpecialHours,
            Some(&label("CSAT Exam Day", "韩国高考日延迟开收盘")),
            &tr_zh,
        )
        .as_str(),
        "特殊时段 · 韩国高考日延迟开收盘"
    );
    assert_eq!(
        format_override_badge_label(
            DayOverrideKind::SpecialHours,
            Some(&label("Special Hours", "特殊时段")),
            &tr_en,
        )
        .as_str(),
        "Special Hours"
    );

    assert_eq!(
        format_override_badge_label(
            DayOverrideKind::AdHocHalt,
            Some(&label("  Circuit Breaker  ", "  熔断  ")),
            &tr_en,
        )
        .as_str(),
        "Halted · Circuit Breaker"
    );
    assert_eq!(
        format_override_badge_label(
            DayOverrideKind::AdHocHalt,
            Some(&label("  Circuit Breaker  ", "  熔断  ")),
            &tr_zh,
        )
        .as_str(),
        "临时停盘 · 熔断"
    );
    assert_eq!(
        format_override_badge_label(
            DayOverrideKind::AdHocHalt,
            Some(&label("Market halted", "临时停盘原因")),
            &tr_en,
        )
        .as_str(),
        "Market halted"
    );

    for (kind, exp_en, exp_zh) in [
        (DayOverrideKind::Holiday, "Holiday", "休市"),
        (DayOverrideKind::EarlyClose, "Early Close", "提前休市"),
        (DayOverrideKind::SpecialHours, "Special Hours", "特殊时段"),
        (DayOverrideKind::AdHocHalt, "Halted", "临时停盘"),
    ] {
        assert_eq!(
            format_override_badge_label(kind, None, &tr_en).as_str(),
            exp_en
        );
        assert_eq!(
            format_override_badge_label(kind, None, &tr_zh).as_str(),
            exp_zh
        );
        assert_eq!(
            format_override_badge_label(kind, Some(&label("   ", "   ")), &tr_en).as_str(),
            exp_en
        );
        assert_eq!(
            format_override_badge_label(kind, Some(&label("   ", "   ")), &tr_zh).as_str(),
            exp_zh
        );
    }
}

#[test]
fn sessions_popover_override_badge_truncates_with_conditional_tooltip_and_patches_in_place() {
    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    let viewport = LogicalSize::new(px(1024.0), px(720.0));
    let win_id = headless
        .create_window(
            "SessionsPopover Override Badge Test",
            viewport,
            ScaleFactor::ONE,
        )
        .expect("window");
    let theme = Arc::new(Theme::from_config(ThemeConfig::default()));
    let tr_en = Translate::new(i18n_locales::catalog::embedded(), Locale::En);
    let tr_zh = Translate::new(i18n_locales::catalog::embedded(), Locale::ZhCn);

    let anchor = {
        let win = headless.window_mut(win_id).expect("win");
        let root = win.root();
        let _ = win.set_layout_style(root, LayoutStyle::default().column().justify_end().fill());
        let mut ctx = UiContext::new(win, Arc::clone(&theme));
        ctx.mount_box(
            root,
            LayoutStyle::default().size(px(160.0), px(24.0)),
            VisualStyle::default(),
        )
    };
    headless.step_window(win_id, 16.0).expect("initial layout");

    let calendar_state = MarketCalendarState {
        calendar: test_calendar_with_overrides(),
        generation: 1,
        source_tier: CalendarSourceTier::EmbeddedBaseline,
        syncing: false,
        last_synced_at_ms: None,
        last_error: None,
    };
    let pinned = vec![SmolStr::new_static("XNYS")];
    let snapshots_initial = vec![
        make_snapshot(
            0,
            "XNYS",
            MarketSessionKind::Closed,
            Some(DayOverrideKind::SpecialHours),
            Some(0),
            Some(MarketSessionKind::Overnight),
            Some(2 * 86_400 + 15 * 3_600),
        ),
        make_snapshot(
            1,
            "XNAS",
            MarketSessionKind::Closed,
            Some(DayOverrideKind::Holiday),
            Some(1),
            Some(MarketSessionKind::Open),
            Some(12 * 3_600),
        ),
        make_snapshot(
            2,
            "XLON",
            MarketSessionKind::Closed,
            Some(DayOverrideKind::AdHocHalt),
            None,
            Some(MarketSessionKind::Open),
            Some(3_600),
        ),
    ];

    let mut popover = SessionsPopover::new();
    {
        let win = headless.window_mut(win_id).expect("win");
        popover.sync(
            win,
            &theme,
            true,
            anchor,
            SessionsPopoverInput {
                calendar_state: &calendar_state,
                snapshots: &snapshots_initial,
                utc_clock: "UTC 01:57:00",
                pinned_mics: &pinned,
                pinned_gen: 1,
                eval_gen: 1,
                tr: &tr_en,
                animate_enter: false,
            },
            || {},
        );
    }
    headless.step_window(win_id, 16.0).expect("mount popover");

    let card = popover.active_card_node().expect("card");
    let (xnys_badge, xnas_badge, xlon_badge) = {
        let win = headless.window(win_id).expect("win");
        let card_rect = win.node_geometry(card).expect("card geom").world_rect;
        assert!((card_rect.size.width.0 - SESSIONS_POPOVER_WIDTH).abs() < 1.0);

        let xnys_row = popover.market_row_node("XNYS").expect("xnys row");
        let xnys_bottom = win.children(xnys_row)[1];
        let xnys_bl = win.children(xnys_bottom)[0];
        let xnys_time = win.children(xnys_bl)[0];
        let xnys_slot = win.children(xnys_bl)[1];
        let xnys_badge = win.children(xnys_slot)[0];
        let xnys_cd = win.children(xnys_bottom)[1];

        assert_eq!(
            win.text(win.children(xnys_badge)[0]),
            Some("Special Hours · Pre-Holiday Overnight Closed")
        );
        assert_eq!(
            win.tooltip(xnys_badge),
            Some("Special Hours · Pre-Holiday Overnight Closed")
        );

        let time_r = win.node_geometry(xnys_time).expect("time geom").world_rect;
        let badge_r = win
            .node_geometry(xnys_badge)
            .expect("badge geom")
            .world_rect;
        let cd_r = win.node_geometry(xnys_cd).expect("cd geom").world_rect;
        assert!(time_r.origin.x.0 + time_r.size.width.0 <= badge_r.origin.x.0 + 0.5);
        assert!(badge_r.origin.x.0 + badge_r.size.width.0 <= cd_r.origin.x.0 + 0.5);
        assert!(
            cd_r.origin.x.0 + cd_r.size.width.0
                <= card_rect.origin.x.0 + card_rect.size.width.0 + 0.5
        );

        let xnas_row = popover.market_row_node("XNAS").expect("xnas row");
        let xnas_badge =
            win.children(win.children(win.children(win.children(xnas_row)[1])[0])[1])[0];
        assert_eq!(
            win.text(win.children(xnas_badge)[0]),
            Some("Exchange Holiday")
        );
        assert_eq!(win.tooltip(xnas_badge), None);

        let xlon_row = popover.market_row_node("XLON").expect("xlon row");
        let xlon_badge =
            win.children(win.children(win.children(win.children(xlon_row)[1])[0])[1])[0];
        assert_eq!(win.text(win.children(xlon_badge)[0]), Some("Halted"));
        assert_eq!(win.tooltip(xlon_badge), None);

        (xnys_badge, xnas_badge, xlon_badge)
    };

    let xnas_center = headless
        .window(win_id)
        .expect("win")
        .node_rect(xnas_badge)
        .expect("xnas rect")
        .center();
    let _ = headless.inject_input(
        win_id,
        InputKind::PointerMove {
            position: xnas_center,
            modifiers: Modifiers::empty(),
        },
    );
    headless
        .step_window(win_id, 600.0)
        .expect("hover short badge");
    assert!(
        headless
            .window(win_id)
            .expect("win")
            .active_tooltip()
            .is_none()
    );

    let xnys_center = headless
        .window(win_id)
        .expect("win")
        .node_rect(xnys_badge)
        .expect("xnys rect")
        .center();
    let _ = headless.inject_input(
        win_id,
        InputKind::PointerMove {
            position: xnys_center,
            modifiers: Modifiers::empty(),
        },
    );
    headless
        .step_window(win_id, 600.0)
        .expect("hover truncated badge");
    {
        let win = headless.window(win_id).expect("win");
        let (active_anchor, _) = win.active_tooltip().expect("truncated badge tooltip");
        assert_eq!(active_anchor, xnys_badge);
        let tip_lbl = win.active_tooltip_label().expect("tip label");
        assert_eq!(
            win.text(tip_lbl),
            Some("Special Hours · Pre-Holiday Overnight Closed")
        );
    }

    let snapshots_patched = vec![
        make_snapshot(
            0,
            "XNYS",
            MarketSessionKind::Closed,
            Some(DayOverrideKind::Holiday),
            Some(1),
            Some(MarketSessionKind::Open),
            Some(12 * 3_600),
        ),
        make_snapshot(
            1,
            "XNAS",
            MarketSessionKind::Closed,
            None,
            None,
            Some(MarketSessionKind::Open),
            Some(12 * 3_600),
        ),
        make_snapshot(
            2,
            "XLON",
            MarketSessionKind::Closed,
            None,
            None,
            Some(MarketSessionKind::Open),
            Some(3_600),
        ),
    ];
    {
        let win = headless.window_mut(win_id).expect("win");
        popover.sync(
            win,
            &theme,
            true,
            anchor,
            SessionsPopoverInput {
                calendar_state: &calendar_state,
                snapshots: &snapshots_patched,
                utc_clock: "UTC 01:58:00",
                pinned_mics: &pinned,
                pinned_gen: 1,
                eval_gen: 2,
                tr: &tr_en,
                animate_enter: false,
            },
            || {},
        );
    }
    headless.step_window(win_id, 16.0).expect("patch shorter");
    {
        let win = headless.window(win_id).expect("win");
        assert_eq!(
            win.text(win.children(xnys_badge)[0]),
            Some("Exchange Holiday")
        );
        assert_eq!(win.tooltip(xnys_badge), None);
        assert!(win.active_tooltip().is_none());
        assert!(!win.is_alive(xlon_badge));
    }

    let snapshots_remount = vec![
        snapshots_patched[0],
        make_snapshot(
            1,
            "XNAS",
            MarketSessionKind::Closed,
            Some(DayOverrideKind::AdHocHalt),
            Some(2),
            Some(MarketSessionKind::Open),
            Some(12 * 3_600),
        ),
        snapshots_patched[2],
    ];
    {
        let win = headless.window_mut(win_id).expect("win");
        popover.sync(
            win,
            &theme,
            true,
            anchor,
            SessionsPopoverInput {
                calendar_state: &calendar_state,
                snapshots: &snapshots_remount,
                utc_clock: "UTC 01:59:00",
                pinned_mics: &pinned,
                pinned_gen: 1,
                eval_gen: 3,
                tr: &tr_en,
                animate_enter: false,
            },
            || {},
        );
    }
    headless.step_window(win_id, 16.0).expect("remount long");
    {
        let win = headless.window(win_id).expect("win");
        let xnas_row = popover.market_row_node("XNAS").expect("xnas row");
        let xnas_badge_new =
            win.children(win.children(win.children(win.children(xnas_row)[1])[0])[1])[0];
        assert_eq!(
            win.text(win.children(xnas_badge_new)[0]),
            Some("Halted · Emergency Exchange Connectivity Outage Recovery")
        );
        assert_eq!(
            win.tooltip(xnas_badge_new),
            Some("Halted · Emergency Exchange Connectivity Outage Recovery")
        );
    }

    {
        let win = headless.window_mut(win_id).expect("win");
        popover.sync(
            win,
            &theme,
            true,
            anchor,
            SessionsPopoverInput {
                calendar_state: &calendar_state,
                snapshots: &snapshots_initial,
                utc_clock: "UTC 02:00:00",
                pinned_mics: &pinned,
                pinned_gen: 1,
                eval_gen: 4,
                tr: &tr_zh,
                animate_enter: false,
            },
            || {},
        );
    }
    headless.step_window(win_id, 16.0).expect("zh locale");
    {
        let win = headless.window(win_id).expect("win");
        let xnas_row = popover.market_row_node("XNAS").expect("xnas row zh");
        let xnas_badge_zh =
            win.children(win.children(win.children(win.children(xnas_row)[1])[0])[1])[0];
        assert_eq!(win.text(win.children(xnas_badge_zh)[0]), Some("圣诞节休市"));
        assert_eq!(win.tooltip(xnas_badge_zh), None);
    }
}

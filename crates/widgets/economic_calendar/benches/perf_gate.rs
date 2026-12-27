use std::{
    hint::black_box,
    sync::Arc,
    time::{Duration, Instant},
};

use audio::{
    catalog::preset_index,
    hub::AudioHub,
    types::{AudioPolicyConfig, CueRoute},
};
use data_core::time::UnixMillis;
use kytrix_model::{
    domains::{
        AsciiCode8, AsciiCode16, CalendarCategory, CalendarDate, CalendarEvent,
        CalendarEventMetrics, CalendarHistoryPoint, CalendarImportance, CalendarMetricValue,
        CalendarPolarity, EconomicCalendarDetail, EconomicCalendarRange, EconomicCalendarSnapshot,
        OptFiniteF64, SecondOfDay,
    },
    memory::InMemoryKytrixHub,
    ports::KytrixDataSource,
    session::{PlanCode, PlanFeatures, SessionEntitlements},
};
use platform_audio::api::NullAudioBackend;
use smol_str::{SmolStr, format_smolstr};
use time::UtcOffset;
use ui::{
    event::{InputKind, KeyCode, KeyState, Modifiers, ScrollDelta, ScrollPhase},
    headless::HeadlessBackend,
    math::{LogicalPoint, LogicalSize, px},
    perf::PerfSuite,
};
use widget::{
    contract::Widget,
    headless::harness::WidgetHarness,
    persistence::{
        PaneContentSpec, PaneId, PaneSpec, VersionedWidgetConfig, WORKSPACES_SCHEMA_VERSION,
        WorkspaceEntry, WorkspaceId, WorkspaceLayout, WorkspacesDocument,
    },
    registry::WidgetRegistry,
};
use widget_economic_calendar::{
    clock::{CalendarClock, ManualCalendarClock, add_days_clamped, event_utc_ms},
    config::{CategoryMask, EconomicCalendarConfig, HistoryPeriod, ImportanceMask},
    engine::{CalendarDataset, CalendarEngine, RowHeights},
    sound::ECONOMIC_CALENDAR_SOUND_CUES,
    widget::EconomicCalendarWidget,
};

fn date(year: i16, month: u8, day: u8) -> CalendarDate {
    CalendarDate { year, month, day }
}

fn ts(ms: i64) -> UnixMillis {
    UnixMillis::new(ms).expect("ts")
}

fn metric(display: &str, numeric: Option<f64>, unit: Option<&str>) -> CalendarMetricValue {
    CalendarMetricValue {
        display: SmolStr::new(display),
        numeric: OptFiniteF64::from_option(numeric).expect("finite metric"),
        unit: unit.map(SmolStr::new),
    }
}

fn entitled_session() -> SessionEntitlements {
    SessionEntitlements {
        revision: 1,
        plan: PlanCode::Pro,
        features: PlanFeatures {
            economic_calendar: true,
            news: true,
            crypto_etf: true,
            fear_and_greed: true,
            market_indices: 10,
            ethereum_wallet: 10,
            solana_wallet: 10,
            x_feed: 10,
        },
        next_change_at: None,
    }
}

fn make_4k_events(today: CalendarDate) -> Vec<CalendarEvent> {
    let countries = [
        ("US", "USD"),
        ("EU", "EUR"),
        ("GB", "GBP"),
        ("JP", "JPY"),
        ("CN", "CNY"),
        ("CA", "CAD"),
        ("AU", "AUD"),
        ("CH", "CHF"),
    ];
    let categories = [
        CalendarCategory::Inflation,
        CalendarCategory::Employment,
        CalendarCategory::CentralBank,
        CalendarCategory::Growth,
        CalendarCategory::Manufacturing,
        CalendarCategory::Consumer,
        CalendarCategory::Trade,
        CalendarCategory::Housing,
    ];
    let importances = [
        CalendarImportance::High,
        CalendarImportance::Medium,
        CalendarImportance::Low,
        CalendarImportance::Unspecified,
    ];
    let names = [
        "Core CPI MoM",
        "Nonfarm Payrolls",
        "GDP QoQ Advance",
        "Manufacturing PMI",
        "Retail Sales MoM",
        "Trade Balance",
        "Policy Rate Decision",
        "Housing Starts",
    ];

    let week_start = add_days_clamped(today, -2);
    let mut events = Vec::with_capacity(4_096);
    for i in 0..4_096usize {
        let day_offset = (i % 7) as i64;
        let ev_day = add_days_clamped(week_start, day_offset);
        let (cc, cur) = countries[i % countries.len()];
        let cat = categories[(i / 3) % categories.len()];
        let imp = importances[i % importances.len()];
        let base_name = names[(i / 5) % names.len()];

        let secs = if i % 64 == 0 {
            None
        } else if ev_day == today {
            let slot = i / 7;
            if slot % 5 == 0 {
                Some(10 * 3_600 + ((slot * 60) as u32 % 3_600))
            } else if slot % 5 == 1 {
                Some(12 * 3_600 + 720 + ((slot * 37) as u32 % 1_800))
            } else {
                Some(14 * 3_600 + ((slot * 53) as u32 % 28_800))
            }
        } else {
            Some(((i * 97) as u32 % 82_800) + 1_800)
        };

        let is_past = ev_day < today || (ev_day == today && secs.is_some_and(|s| s < 12 * 3_600));
        let actual = if is_past {
            let v = 2.0 + ((i % 25) as f64) * 0.1;
            Some(metric(&format!("{v:.1}%"), Some(v), Some("%")))
        } else {
            None
        };
        let fc_val = 2.0 + (((i + 3) % 25) as f64) * 0.1;
        let prev_val = 1.9 + (((i + 1) % 25) as f64) * 0.1;

        events.push(CalendarEvent {
            event_id: format_smolstr!("ev_{i:04}"),
            series_id: Some(format_smolstr!("ser_{:03}", i % 256)),
            date: ev_day,
            seconds_of_day: secs.and_then(SecondOfDay::new),
            country_code: AsciiCode16::new_static(cc),
            currency: Some(AsciiCode8::new_static(cur)),
            category: cat,
            name: format_smolstr!("{base_name} #{i:04}"),
            importance: imp,
            reference: Some(SmolStr::new_static("May")),
            metrics: CalendarEventMetrics {
                actual,
                forecast: Some(metric(&format!("{fc_val:.1}%"), Some(fc_val), Some("%"))),
                previous: Some(metric(
                    &format!("{prev_val:.1}%"),
                    Some(prev_val),
                    Some("%"),
                )),
                revised_previous: (i % 19 == 0).then(|| {
                    let rv = prev_val - 0.1;
                    metric(&format!("{rv:.1}%"), Some(rv), Some("%"))
                }),
            },
            polarity: match i % 3 {
                0 => CalendarPolarity::HigherIsStronger,
                1 => CalendarPolarity::LowerIsStronger,
                _ => CalendarPolarity::Neutral,
            },
        });
    }
    events
}

fn make_60pt_detail(
    event_id: &str,
    series_id: &str,
    latest: CalendarDate,
) -> EconomicCalendarDetail {
    let mut history = Vec::with_capacity(60);
    for idx in 0..60usize {
        let rev_idx = 59 - idx;
        let d = add_days_clamped(latest, -(rev_idx as i64 * 30));
        let fc = 2.8 + ((idx % 7) as f64) * 0.15;
        let act = fc + (((idx as i64 % 5) - 2) as f64) * 0.1;
        let prev = fc - 0.1;
        history.push(CalendarHistoryPoint {
            date: d,
            reference: Some(format_smolstr!("P{idx:02}")),
            actual: Some(metric(&format!("{act:.2}%"), Some(act), Some("%"))),
            forecast: Some(metric(&format!("{fc:.2}%"), Some(fc), Some("%"))),
            previous: Some(metric(&format!("{prev:.2}%"), Some(prev), Some("%"))),
        });
    }
    EconomicCalendarDetail {
        event_id: SmolStr::new(event_id),
        series_id: Some(SmolStr::new(series_id)),
        description: Some(SmolStr::new_static(
            "Measures the monthly change in prices paid by consumers for a basket of goods.",
        )),
        source: Some(SmolStr::new_static("U.S. Bureau of Labor Statistics")),
        source_url: Some(SmolStr::new_static("https://www.bls.gov/cpi")),
        history,
    }
}

fn make_perf_harness(
    hub: Arc<InMemoryKytrixHub>,
    clock: Arc<ManualCalendarClock>,
    size: (f32, f32),
) -> (WidgetHarness, PaneId) {
    let mut registry = WidgetRegistry::new();
    registry
        .register_widget::<EconomicCalendarWidget>()
        .expect("register economic_calendar");
    let pane_id = PaneId::generate();
    let pane = PaneSpec {
        id: pane_id.clone(),
        content: PaneContentSpec::Widget {
            widget_id: SmolStr::new(EconomicCalendarWidget::DESCRIPTOR.id.as_str()),
            config: Some(
                VersionedWidgetConfig::encode(&EconomicCalendarConfig::default()).unwrap(),
            ),
        },
        follow_group: None,
    };
    let ws_id = WorkspaceId::generate();
    let doc = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(ws_id.clone()),
        entries: vec![WorkspaceEntry {
            id: ws_id,
            name: SmolStr::new_static("PerfEconomicCalendar"),
            layout: WorkspaceLayout::Pane { pane },
        }],
        widget_defaults: Default::default(),
    };
    let initial_cues = ECONOMIC_CALENDAR_SOUND_CUES
        .iter()
        .map(|desc| {
            (
                desc.cue_id,
                CueRoute {
                    preset_idx: preset_index(desc.default_preset).expect("valid audio preset"),
                    priority: desc.priority,
                },
            )
        })
        .collect();
    let audio = Arc::new(
        AudioHub::new(
            Arc::new(NullAudioBackend),
            initial_cues,
            AudioPolicyConfig::default(),
        )
        .expect("audio hub"),
    );
    let harness = WidgetHarness::for_workspace(
        i18n_locales::catalog::embedded(),
        registry,
        doc,
        LogicalSize::new(px(size.0), px(size.1)),
        HeadlessBackend::Auto,
        move |_, services, host| {
            host.account.set(Some(SmolStr::new_static("perf_acct")));
            services.insert::<dyn KytrixDataSource>(Arc::clone(&hub) as Arc<dyn KytrixDataSource>);
            services.insert::<dyn CalendarClock>(Arc::clone(&clock) as Arc<dyn CalendarClock>);
            services.insert(audio);
        },
    );
    (harness, pane_id)
}

fn widget_ref<'a>(h: &'a WidgetHarness, pane_id: &PaneId) -> &'a EconomicCalendarWidget {
    h.manager
        .stage()
        .pane_widget_ref::<EconomicCalendarWidget>(pane_id)
        .expect("economic_calendar")
}

fn main() {
    PerfSuite::spin_warmup_cpu();

    let today = date(2026, 5, 13);
    let now_ms = ts(event_utc_ms(today, Some(12 * 3_600)).expect("ms"));
    let week_start = add_days_clamped(today, -2);
    let week_end = add_days_clamped(today, 4);
    let events_4k = make_4k_events(today);

    let snap_4k = EconomicCalendarSnapshot {
        window_start: week_start,
        window_end: week_end,
        events: events_4k.clone(),
        updated_at_ms: now_ms,
    };

    let hub = Arc::new(InMemoryKytrixHub::new());
    hub.set_entitlements(Some(entitled_session()));
    hub.state.write().calendar = Ok(Some(snap_4k.clone()));

    let clock = Arc::new(ManualCalendarClock::new(now_ms));
    let (mut harness, pane_id) =
        make_perf_harness(Arc::clone(&hub), Arc::clone(&clock), (1080.0, 720.0));
    harness.pump_until(Duration::from_secs(3), |h| {
        widget_ref(h, &pane_id).engine().live_initialized
    });
    harness.pump_until_idle(60);

    let backend_name = harness.window().last_render_stats().backend_name;
    let mut suite = PerfSuite::new(backend_name);

    {
        let mut dataset = CalendarDataset::default();
        suite.measure_batched_us("econ_cal_ingest_4k_snapshot_us", 2, 15, 3_500.0, || {
            dataset.ingest(
                week_start,
                week_end,
                now_ms,
                black_box(&events_4k),
                UtcOffset::UTC,
            );
            black_box(dataset.events.len());
        });

        let mut diff_engine = CalendarEngine::new();
        let _ = diff_engine.ingest_live_snapshot(&snap_4k, UtcOffset::UTC, None);
        let mut events_updated = events_4k.clone();
        let mut mod_indices = Vec::with_capacity(5);
        for (idx, ev) in events_updated.iter_mut().enumerate() {
            if ev.actual().is_none() {
                ev.metrics.actual = Some(metric("3.4%", Some(3.4), Some("%")));
                ev.metrics.revised_previous = Some(metric("2.7%", Some(2.7), Some("%")));
                mod_indices.push(idx);
                if mod_indices.len() == 5 {
                    break;
                }
            }
        }
        let snap_live_print = EconomicCalendarSnapshot {
            window_start: week_start,
            window_end: week_end,
            events: events_updated,
            updated_at_ms: ts(now_ms.as_i64() + 1_000),
        };
        let mut flip = false;
        suite.measure_batched_us("econ_cal_diff_4k_live_print_us", 2, 15, 450.0, || {
            flip = !flip;
            let src = if flip { &snap_live_print } else { &snap_4k };
            let diff = diff_engine.ingest_live_snapshot(black_box(src), UtcOffset::UTC, None);
            black_box(diff.landed_events.len());
        });

        let mut filter_engine = CalendarEngine::new();
        let _ = filter_engine.ingest_live_snapshot(&snap_4k, UtcOffset::UTC, None);
        let filter_cfg = EconomicCalendarConfig {
            importances: ImportanceMask::EMPTY.with(CalendarImportance::High),
            categories: CategoryMask::EMPTY
                .with(CalendarCategory::Inflation)
                .with(CalendarCategory::Employment),
            countries: vec![
                SmolStr::new_static("US"),
                SmolStr::new_static("EU"),
                SmolStr::new_static("GB"),
            ],
            upcoming_only: true,
            ..EconomicCalendarConfig::default()
        };
        let default_cfg = EconomicCalendarConfig::default();
        let mut f_toggle = false;
        suite.measure_batched_us("econ_cal_filter_4k_multidim_us", 5, 31, 30.0, || {
            f_toggle = !f_toggle;
            let cfg = if f_toggle { &filter_cfg } else { &default_cfg };
            filter_engine.rebuild_view(
                black_box(cfg),
                "",
                week_start,
                week_end,
                UtcOffset::UTC,
                now_ms,
                RowHeights::UNIFORM,
            );
            black_box(filter_engine.matched_events);
        });

        let search_queries = ["core cpi", "payrolls", "tankan", ""];
        let mut s_idx = 0usize;
        suite.measure_batched_us("econ_cal_search_4k_keyword_us", 5, 31, 500.0, || {
            let q = search_queries[s_idx % search_queries.len()];
            s_idx += 1;
            filter_engine.rebuild_view(
                &default_cfg,
                black_box(q),
                week_start,
                week_end,
                UtcOffset::UTC,
                now_ms,
                RowHeights::UNIFORM,
            );
            black_box(filter_engine.matched_events);
        });
    }

    suite.measure_us("econ_cal_1hz_countdown_tick_frame_us", 3, 21, 500.0, || {
        clock.advance_ms(1_000);
        let out = harness.pump_frame(16.6);
        black_box(out.did_paint);
    });
    harness.pump_until_idle(40);

    let slot_center = |h: &WidgetHarness| -> LogicalPoint {
        let w = widget_ref(h, &pane_id);
        let list_r = h.rect_of(w.view().list_stage_node());
        let list_top = list_r.origin.y.value();
        let min_y = list_top + 32.0;
        let max_y = (list_top + list_r.size.height.value() - 4.0).max(min_y);
        let offset_y = w.view().list_motion_offset_y(h.window());
        let slot_idx = (0..w.view().row_slot_count())
            .find(|&idx| {
                if w.view().row_slot_event_id(idx).is_none() {
                    return false;
                }
                let Some(root) = w.view().row_slot_root(idx) else {
                    return false;
                };
                let ty = h.window().node_motion(root).translate.y + offset_y;
                let r = h.rect_of(root);
                let cy = r.origin.y.value() + ty + r.size.height.value() * 0.5;
                cy >= min_y && cy <= max_y
            })
            .or_else(|| {
                (0..w.view().row_slot_count())
                    .find(|&idx| w.view().row_slot_event_id(idx).is_some())
            })
            .expect("visible event slot");
        let root = w.view().row_slot_root(slot_idx).expect("slot root");
        let ty = h.window().node_motion(root).translate.y + offset_y;
        let r = h.rect_of(root);
        LogicalPoint::new(
            px(r.origin.x.value() + r.size.width.value() * 0.5),
            px(r.origin.y.value() + ty + r.size.height.value() * 0.5),
        )
    };
    let mut wide_step = 0usize;
    suite.measure_us("econ_cal_scroll_4k_wide_frame_us", 3, 21, 700.0, || {
        let scroll_pos = slot_center(&harness);
        let dy = if (wide_step / 6).is_multiple_of(2) {
            280.0
        } else {
            -280.0
        };
        wide_step += 1;
        harness.headless.inject_input(
            harness.win,
            InputKind::Scroll {
                position: scroll_pos,
                delta: ScrollDelta::Pixels(LogicalPoint::new(px(0.0), px(dy))),
                phase: ScrollPhase::Update,
                modifiers: Modifiers::empty(),
            },
        );
        let out = harness.pump_frame(16.6);
        black_box(out.did_layout);
    });
    harness.pump_until_idle(180);

    harness.resize(320.0, 680.0);
    harness.pump_until_idle(180);
    let mut narrow_step = 0usize;
    suite.measure_us("econ_cal_scroll_4k_narrow_frame_us", 3, 21, 500.0, || {
        let narrow_pos = slot_center(&harness);
        let dy = if (narrow_step / 6).is_multiple_of(2) {
            240.0
        } else {
            -240.0
        };
        narrow_step += 1;
        harness.headless.inject_input(
            harness.win,
            InputKind::Scroll {
                position: narrow_pos,
                delta: ScrollDelta::Pixels(LogicalPoint::new(px(0.0), px(dy))),
                phase: ScrollPhase::Update,
                modifiers: Modifiers::empty(),
            },
        );
        let out = harness.pump_frame(16.6);
        black_box(out.did_layout);
    });
    harness.resize(1080.0, 720.0);
    harness.pump_until_idle(180);

    let jump_btn = widget_ref(&harness, &pane_id).view().jump_pill_node();
    if harness.rect_of(jump_btn).size.width.value() > 0.0 {
        harness.click_node(jump_btn);
        harness.pump_until_idle(180);
    }

    let target_eid = (0..widget_ref(&harness, &pane_id).view().row_slot_count())
        .find_map(|idx| widget_ref(&harness, &pane_id).view().row_slot_event_id(idx))
        .map(SmolStr::new)
        .expect("visible event id");
    let mut base_flash_events = events_4k.clone();
    let mut flash_seq = 0u64;
    suite.measure_probe_us("econ_cal_live_flash_frame_us", 2_200.0, || {
        let iters = if cfg!(debug_assertions) { 3 } else { 15 };
        let mut samples = Vec::with_capacity(iters);
        for round in 0..(2 + iters) {
            flash_seq += 1;
            let val = 3.0 + (flash_seq as f64) * 0.05;
            for ev in &mut base_flash_events {
                if ev.event_id == target_eid {
                    ev.metrics.actual = Some(metric(&format!("{val:.2}%"), Some(val), Some("%")));
                    break;
                }
            }
            let snap = EconomicCalendarSnapshot {
                window_start: week_start,
                window_end: week_end,
                events: base_flash_events.clone(),
                updated_at_ms: ts(now_ms.as_i64() + (flash_seq as i64) * 1_000),
            };
            {
                let st = hub.state.read();
                for prod in &st.calendar_producers {
                    let _ = prod.try_push(snap.clone());
                }
            }
            std::thread::sleep(Duration::from_millis(2));
            let t0 = Instant::now();
            let out = harness.pump_frame(16.6);
            let elapsed = t0.elapsed();
            black_box(out.did_paint);
            if round >= 2 {
                samples.push(elapsed.as_secs_f64() * 1_000_000.0);
            }
            harness.pump_until_idle(140);
        }
        samples.sort_by(f64::total_cmp);
        samples[samples.len() / 2]
    });

    let hover_base = slot_center(&harness);
    harness.hover(hover_base.x.value(), hover_base.y.value());
    harness.pump_frame(16.6);
    let mut h_step = 0usize;
    suite.measure_us("econ_cal_hover_card_sweep_frame_us", 3, 21, 750.0, || {
        h_step += 1;
        let w = widget_ref(&harness, &pane_id);
        let list_r = harness.rect_of(w.view().list_stage_node());
        let list_top = list_r.origin.y.value();
        let min_y = list_top + 32.0;
        let max_y = (list_top + list_r.size.height.value() - 4.0).max(min_y);
        let offset_y = w.view().list_motion_offset_y(harness.window());
        let visible_slots: Vec<usize> = (0..w.view().row_slot_count())
            .filter(|&idx| {
                w.view().row_slot_root(idx).is_some_and(|root| {
                    let ty = harness.window().node_motion(root).translate.y + offset_y;
                    let r = harness.rect_of(root);
                    let cy = r.origin.y.value() + ty + r.size.height.value() * 0.5;
                    cy >= min_y && cy <= max_y
                })
            })
            .collect();
        let hy = if visible_slots.is_empty() {
            hover_base.y.value()
        } else {
            let target_slot = visible_slots[h_step % visible_slots.len()];
            let r = w.view().row_slot_root(target_slot).expect("slot root");
            harness.rect_of(r).origin.y.value()
                + harness.window().node_motion(r).translate.y
                + offset_y
                + 14.0
        };
        harness.headless.inject_input(
            harness.win,
            InputKind::PointerMove {
                position: LogicalPoint::new(hover_base.x, px(hy)),
                modifiers: Modifiers::empty(),
            },
        );
        let out = harness.pump_frame(16.6);
        black_box(out.did_layout);
    });
    harness.hover(4.0, 4.0);
    harness.pump_until_idle(180);

    let same_row_base = slot_center(&harness);
    harness.hover(same_row_base.x.value(), same_row_base.y.value());
    harness.pump_until_idle(40);
    let mut same_row_step = 0usize;
    suite.measure_us(
        "econ_cal_row_hover_same_row_follow_motion_only_us",
        3,
        21,
        250.0,
        || {
            same_row_step += 1;
            let dx = ((same_row_step % 10) as f32 - 4.5) * 8.0;
            let dy = ((same_row_step % 3) as f32 - 1.0) * 3.0;
            harness.headless.inject_input(
                harness.win,
                InputKind::PointerMove {
                    position: LogicalPoint::new(
                        px(same_row_base.x.value() + dx),
                        px(same_row_base.y.value() + dy),
                    ),
                    modifiers: Modifiers::empty(),
                },
            );
            let out = harness.pump_frame(16.6);
            assert!(out.motion_only_update && !out.did_layout && !out.did_paint);
            black_box(out.motion_only_update);
        },
    );
    harness.hover(4.0, 4.0);
    harness.pump_until_idle(180);

    let mut toggle_w = false;
    suite.measure_us(
        "econ_cal_width_tier_resize_frame_us",
        2,
        13,
        2_200.0,
        || {
            toggle_w = !toggle_w;
            let w = if toggle_w { 320.0 } else { 960.0 };
            harness.headless.resize_window(
                harness.win,
                LogicalSize::new(px(w), px(720.0)),
                ui::math::ScaleFactor::ONE,
            );
            let out = harness.pump_frame(16.6);
            black_box(out.did_layout);
        },
    );
    harness.resize(1100.0, 760.0);
    harness.pump_until_idle(180);

    let first_slot_pos = {
        let w = widget_ref(&harness, &pane_id);
        let mut st = hub.state.write();
        let mut first_pos = None;
        for idx in 0..w.view().row_slot_count() {
            if let Some(eid) = w.view().row_slot_event_id(idx) {
                let ser = w
                    .engine()
                    .active_dataset()
                    .and_then(|ds| ds.get_by_id(eid))
                    .and_then(|ev| ev.raw.series_id.clone())
                    .unwrap_or_else(|| SmolStr::new(eid));
                st.calendar_details
                    .insert(ser.clone(), Ok(make_60pt_detail(eid, ser.as_str(), today)));
                if first_pos.is_none()
                    && let Some(root) = w.view().row_slot_root(idx)
                {
                    let ty = harness.window().node_motion(root).translate.y
                        + w.view().list_motion_offset_y(harness.window());
                    let r = harness.rect_of(root);
                    first_pos = Some((
                        r.origin.x.value() + r.size.width.value() * 0.5,
                        r.origin.y.value() + ty + r.size.height.value() * 0.5,
                    ));
                }
            }
        }
        for ser_idx in 0..256usize {
            let ser = format_smolstr!("ser_{ser_idx:03}");
            st.calendar_details.insert(
                ser.clone(),
                Ok(make_60pt_detail("ev_seed", ser.as_str(), today)),
            );
        }
        first_pos.expect("visible event slot")
    };
    harness.click(first_slot_pos.0, first_slot_pos.1);
    harness.pump_until(Duration::from_secs(3), |h| {
        widget_ref(h, &pane_id).docked_inspector_open()
            && widget_ref(h, &pane_id)
                .view()
                .dock_inspector()
                .chart_points_len()
                > 0
    });
    let all_period_btn = widget_ref(&harness, &pane_id)
        .view()
        .dock_inspector()
        .period_buttons()[2];
    harness.click_node(all_period_btn);
    harness.pump_until_idle(180);
    assert_eq!(
        widget_ref(&harness, &pane_id).inspector_period(),
        HistoryPeriod::All
    );
    let first_selected = widget_ref(&harness, &pane_id)
        .selected_event_id()
        .expect("selected")
        .to_owned();

    let body_root = widget_ref(&harness, &pane_id).view().body_root();
    {
        let (win, _) = harness
            .headless
            .window_and_reactive_mut(harness.win)
            .expect("win");
        let _ = win.focus_node(body_root, false);
    }
    harness.key_tap(KeyCode::ArrowDown, Modifiers::empty());
    harness.pump_until(Duration::from_secs(3), |h| {
        widget_ref(h, &pane_id)
            .selected_event_id()
            .is_some_and(|id| id != first_selected.as_str())
            && widget_ref(h, &pane_id)
                .view()
                .dock_inspector()
                .chart_points_len()
                == 36
    });
    harness.key_tap(KeyCode::ArrowUp, Modifiers::empty());
    harness.pump_until_idle(180);

    let mut insp_step = false;
    suite.measure_us(
        "econ_cal_inspector_60pt_dual_chart_frame_us",
        2,
        13,
        900.0,
        || {
            insp_step = !insp_step;
            let code = if insp_step {
                KeyCode::ArrowDown
            } else {
                KeyCode::ArrowUp
            };
            harness
                .headless
                .key_tap(harness.win, code, Modifiers::empty());
            let out = harness.pump_frame(16.6);
            black_box(out.did_paint);
        },
    );
    harness.pump_until_idle(180);

    let plot_rect = harness.rect_of(
        widget_ref(&harness, &pane_id)
            .view()
            .dock_inspector()
            .plot_box_node(),
    );
    let mut scrub_step = 0usize;
    suite.measure_us(
        "econ_cal_chart_crosshair_scrub_frame_us",
        3,
        21,
        500.0,
        || {
            scrub_step += 1;
            let frac = ((scrub_step % 20) as f32 + 0.5) / 20.0;
            let px_x = plot_rect.origin.x.value() + plot_rect.size.width.value() * frac;
            let px_y = plot_rect.origin.y.value() + plot_rect.size.height.value() * 0.5;
            harness.headless.inject_input(
                harness.win,
                InputKind::PointerMove {
                    position: LogicalPoint::new(px(px_x), px(px_y)),
                    modifiers: Modifiers::empty(),
                },
            );
            let out = harness.pump_frame(16.6);
            black_box(out.did_paint);
        },
    );

    let same_pt_x = plot_rect.origin.x.value()
        + widget_ref(&harness, &pane_id)
            .view()
            .dock_inspector()
            .chart_point_x(2)
            .expect("pt 2");
    let same_pt_base_y = plot_rect.origin.y.value() + 30.0;
    harness.hover(same_pt_x, same_pt_base_y);
    harness.pump_until_idle(40);
    let mut same_pt_step = 0usize;
    suite.measure_us(
        "econ_cal_chart_same_point_follow_motion_only_us",
        3,
        21,
        250.0,
        || {
            same_pt_step += 1;
            let cy = same_pt_base_y + ((same_pt_step % 16) as f32) * 5.0;
            harness.headless.inject_input(
                harness.win,
                InputKind::PointerMove {
                    position: LogicalPoint::new(px(same_pt_x), px(cy)),
                    modifiers: Modifiers::empty(),
                },
            );
            let out = harness.pump_frame(16.6);
            assert!(out.motion_only_update && !out.did_layout && !out.did_paint);
            black_box(out.motion_only_update);
        },
    );

    harness.hover(4.0, 4.0);
    harness.pump_until_idle(180);

    harness.key_tap(KeyCode::Escape, Modifiers::empty());
    harness.pump_until_idle(180);

    {
        let cur_y = widget_ref(&harness, &pane_id).scroll_y();
        let next_header_y = widget_ref(&harness, &pane_id)
            .engine()
            .day_headers
            .iter()
            .map(|dh| widget_ref(&harness, &pane_id).engine().row_offsets[dh.row_index])
            .find(|&y| y > cur_y + 40.0)
            .expect("next day header");
        let pre_push_y = (next_header_y - 20.0).max(0.0);
        let pos = slot_center(&harness);
        harness.headless.inject_input(
            harness.win,
            InputKind::Scroll {
                position: pos,
                delta: ScrollDelta::Pixels(LogicalPoint::new(px(0.0), px(pre_push_y - cur_y))),
                phase: ScrollPhase::Update,
                modifiers: Modifiers::empty(),
            },
        );
        harness.pump_until_idle(180);
    }
    let push_step = {
        let w = widget_ref(&harness, &pane_id);
        let (_, vp_h, _) = w.view().measure_list_viewport(harness.window());
        let s = w.scroll_y();
        let top_span = w
            .engine()
            .row_offsets
            .iter()
            .copied()
            .find(|&off| off > s + 0.5)
            .map_or(16.0, |off| off - s);
        let bot_span = w
            .engine()
            .row_offsets
            .iter()
            .copied()
            .find(|&off| off >= s + vp_h)
            .map_or(16.0, |off| off - (s + vp_h));
        ui::math::clamp_f32((top_span.min(bot_span) - 1.0).max(1.0), 1.0, 6.0)
    };
    let mut push_flip = false;
    suite.measure_us(
        "econ_cal_sticky_pushup_motion_only_frame_us",
        3,
        21,
        250.0,
        || {
            push_flip = !push_flip;
            let dy = if push_flip { push_step } else { -push_step };
            let pos = slot_center(&harness);
            harness.headless.inject_input(
                harness.win,
                InputKind::Scroll {
                    position: pos,
                    delta: ScrollDelta::Pixels(LogicalPoint::new(px(0.0), px(dy))),
                    phase: ScrollPhase::Update,
                    modifiers: Modifiers::empty(),
                },
            );
            let out = harness.pump_frame(16.6);
            black_box(out.motion_only_update);
        },
    );
    harness.pump_until_idle(180);

    harness.resize(680.0, 760.0);
    harness.pump_until_idle(180);
    let modal_click_pos = slot_center(&harness);
    harness.click(modal_click_pos.x.value(), modal_click_pos.y.value());
    let find_modal_chart_node = |h: &WidgetHarness| {
        let w = widget_ref(h, &pane_id);
        if !w.is_modal_inspector_open() {
            return None;
        }
        let modal_panel = w.modal_root_node()?;
        let win = h.window();
        h.dom_nodes()
            .into_iter()
            .find(|n| {
                n.visible && n.kind == "Chart" && {
                    let mut cur = Some(n.id);
                    let mut inside = false;
                    while let Some(c) = cur {
                        if c == modal_panel {
                            inside = true;
                            break;
                        }
                        cur = win.parent(c);
                    }
                    inside
                }
            })
            .map(|n| n.id)
    };
    harness.pump_until(Duration::from_secs(3), |h| {
        find_modal_chart_node(h).is_some()
    });
    harness.pump_until_idle(180);

    let modal_plot_box = {
        let chart_node = find_modal_chart_node(&harness).expect("modal chart node");
        harness.window().parent(chart_node).expect("modal plot_box")
    };
    let modal_plot_rect = harness.rect_of(modal_plot_box);
    let mut modal_scrub_step = 0usize;
    suite.measure_us(
        "econ_cal_modal_chart_crosshair_scrub_frame_us",
        3,
        21,
        500.0,
        || {
            modal_scrub_step += 1;
            let frac = ((modal_scrub_step % 20) as f32 + 0.5) / 20.0;
            let px_x = modal_plot_rect.origin.x.value() + modal_plot_rect.size.width.value() * frac;
            let px_y = modal_plot_rect.origin.y.value() + modal_plot_rect.size.height.value() * 0.5;
            harness.headless.inject_input(
                harness.win,
                InputKind::PointerMove {
                    position: LogicalPoint::new(px(px_x), px(px_y)),
                    modifiers: Modifiers::empty(),
                },
            );
            let out = harness.pump_frame(16.6);
            black_box(out.did_paint);
        },
    );
    harness.hover(4.0, 4.0);
    harness.key_tap(KeyCode::Escape, Modifiers::empty());
    harness.pump_until_idle(180);

    {
        let mut next_up_engine = CalendarEngine::new();
        let _ = next_up_engine.ingest_live_snapshot(&snap_4k, UtcOffset::UTC, None);
        let mut next_up_cfg = EconomicCalendarConfig::default();
        for ser_idx in 0..8usize {
            next_up_cfg.toggle_pin(
                &format!("ev_{ser_idx:04}"),
                Some(&format!("ser_{ser_idx:03}")),
                now_ms.as_i64() + 3_600_000,
                now_ms.as_i64(),
            );
        }
        suite.measure_batched_us("econ_cal_next_up_4k_select_us", 5, 31, 5.0, || {
            let matched = next_up_engine.next_up_event(black_box(&next_up_cfg), black_box(now_ms));
            black_box(matched.is_some());
        });
    }

    {
        let wrap_events = vec![
            CalendarEvent {
                event_id: SmolStr::new_static("ev_wrap_short"),
                series_id: Some(SmolStr::new_static("ser_ws")),
                date: today,
                seconds_of_day: SecondOfDay::new(12 * 3_600 + 600),
                country_code: AsciiCode16::new_static("US"),
                currency: Some(AsciiCode8::new_static("USD")),
                category: CalendarCategory::Inflation,
                name: SmolStr::new_static("US CPI"),
                importance: CalendarImportance::High,
                reference: Some(SmolStr::new_static("May")),
                metrics: CalendarEventMetrics {
                    actual: None,
                    forecast: Some(metric("3.1%", Some(3.1), Some("%"))),
                    previous: Some(metric("3.0%", Some(3.0), Some("%"))),
                    revised_previous: None,
                },
                polarity: CalendarPolarity::HigherIsStronger,
            },
            CalendarEvent {
                event_id: SmolStr::new_static("ev_wrap_long"),
                series_id: Some(SmolStr::new_static("ser_wl")),
                date: today,
                seconds_of_day: SecondOfDay::new(12 * 3_600 + 1_200),
                country_code: AsciiCode16::new_static("EU"),
                currency: Some(AsciiCode8::new_static("EUR")),
                category: CalendarCategory::Unspecified,
                name: SmolStr::new_static(
                    "Eurozone Harmonised Index of Consumer Prices Flash Core Estimate Excluding Food Energy Alcohol and Tobacco YoY",
                ),
                importance: CalendarImportance::Medium,
                reference: Some(SmolStr::new_static("May")),
                metrics: CalendarEventMetrics {
                    actual: None,
                    forecast: Some(metric("2.6%", Some(2.6), Some("%"))),
                    previous: Some(metric("2.5%", Some(2.5), Some("%"))),
                    revised_previous: None,
                },
                polarity: CalendarPolarity::HigherIsStronger,
            },
        ];
        let wrap_snap = EconomicCalendarSnapshot {
            window_start: week_start,
            window_end: week_end,
            events: wrap_events,
            updated_at_ms: now_ms,
        };
        let wrap_hub = Arc::new(InMemoryKytrixHub::new());
        wrap_hub.set_entitlements(Some(entitled_session()));
        wrap_hub.state.write().calendar = Ok(Some(wrap_snap));
        let wrap_clock = Arc::new(ManualCalendarClock::new(now_ms));
        let (mut wrap_harness, wrap_pane) =
            make_perf_harness(wrap_hub, wrap_clock, (1080.0, 480.0));
        wrap_harness.pump_until(Duration::from_secs(3), |h| {
            widget_ref(h, &wrap_pane).engine().live_initialized
        });
        wrap_harness.pump_until_idle(60);

        let slot_pos_for = |h: &WidgetHarness, eid: &str| -> LogicalPoint {
            let w = widget_ref(h, &wrap_pane);
            let slot_idx = (0..w.view().row_slot_count())
                .find(|&idx| w.view().row_slot_event_id(idx) == Some(eid))
                .expect("wrap slot");
            let root = w.view().row_slot_root(slot_idx).expect("slot root");
            let ty = h.window().node_motion(root).translate.y
                + w.view().list_motion_offset_y(h.window());
            let r = h.rect_of(root);
            LogicalPoint::new(
                px(r.origin.x.value() + r.size.width.value() * 0.5),
                px(r.origin.y.value() + ty + r.size.height.value() * 0.5),
            )
        };
        let pos_short = slot_pos_for(&wrap_harness, "ev_wrap_short");
        let pos_long = slot_pos_for(&wrap_harness, "ev_wrap_long");
        wrap_harness.hover(pos_short.x.value(), pos_short.y.value());
        wrap_harness.pump_until_idle(20);

        let mut wrap_flip = false;
        suite.measure_us(
            "econ_cal_hover_card_wrap_toggle_frame_us",
            3,
            21,
            850.0,
            || {
                wrap_flip = !wrap_flip;
                let pos = if wrap_flip { pos_long } else { pos_short };
                wrap_harness.headless.inject_input(
                    wrap_harness.win,
                    InputKind::PointerMove {
                        position: pos,
                        modifiers: Modifiers::empty(),
                    },
                );
                let out = wrap_harness.pump_frame(16.6);
                black_box(out.did_layout);
            },
        );
    }

    {
        let hist_from = add_days_clamped(today, -30);
        let hist_to = add_days_clamped(today, -24);
        let hdr_hub = Arc::new(InMemoryKytrixHub::new());
        hdr_hub.set_entitlements(Some(entitled_session()));
        hdr_hub.state.write().calendar = Ok(Some(snap_4k));
        hdr_hub.state.write().calendar_ranges.insert(
            (hist_from, hist_to),
            Ok(EconomicCalendarRange {
                from: hist_from,
                to: hist_to,
                events: Vec::new(),
                fetched_at_ms: now_ms,
            }),
        );
        let hdr_clock = Arc::new(ManualCalendarClock::new(now_ms));
        let (mut hdr_harness, hdr_pane) = make_perf_harness(hdr_hub, hdr_clock, (1080.0, 720.0));
        hdr_harness.pump_until(Duration::from_secs(3), |h| {
            widget_ref(h, &hdr_pane).engine().live_initialized
        });
        hdr_harness.pump_until_idle(60);

        let date_btn = widget_ref(&hdr_harness, &hdr_pane).view().date_btn_node();
        hdr_harness.click_node(date_btn);
        hdr_harness.pump_until_idle(40);
        let pop = widget_ref(&hdr_harness, &hdr_pane)
            .active_popup_root()
            .expect("date pop");
        let inputs: Vec<_> = hdr_harness
            .dom_nodes()
            .into_iter()
            .filter(|n| n.visible && hdr_harness.window().editor_text(n.id).is_some())
            .filter(|n| {
                let mut cur = Some(n.id);
                while let Some(c) = cur {
                    if c == pop {
                        return true;
                    }
                    cur = hdr_harness.window().parent(c);
                }
                false
            })
            .map(|n| n.id)
            .collect();
        {
            let (win, _) = hdr_harness
                .headless
                .window_and_reactive_mut(hdr_harness.win)
                .expect("win");
            win.set_editor_text_undoable(inputs[0], "2026-04-13", true);
            win.set_editor_text_undoable(inputs[1], "2026-04-19", true);
        }
        hdr_harness.pump_until_idle(20);
        hdr_harness.click_text("Apply");
        hdr_harness.pump_until(Duration::from_secs(3), |h| {
            !widget_ref(h, &hdr_pane).engine().active_is_live
        });
        hdr_harness.pump_until_idle(40);

        let widths = [1080.0_f32, 360.0, 320.0, 240.0];
        let mut w_idx = 0usize;
        EconomicCalendarWidget::reset_render_counters();
        suite.measure_us(
            "econ_cal_toolbar_staged_resize_frame_us",
            2,
            13,
            2_200.0,
            || {
                w_idx = (w_idx + 1) % widths.len();
                let w = widths[w_idx];
                hdr_harness.headless.resize_window(
                    hdr_harness.win,
                    LogicalSize::new(px(w), px(720.0)),
                    ui::math::ScaleFactor::ONE,
                );
                let out = hdr_harness.pump_frame(16.6);
                assert_eq!(
                    EconomicCalendarWidget::render_counters().toolbar_rebuilds,
                    0
                );
                black_box(out.did_layout);
            },
        );
    }

    harness.resize(1080.0, 720.0);
    harness.pump_until_idle(60);

    {
        let filter_btn = widget_ref(&harness, &pane_id).view().filter_btn_node();
        harness.click_node(filter_btn);
        harness.pump_until_idle(60);
        let upcoming_sw = widget_ref(&harness, &pane_id)
            .view()
            .filter_upcoming_switch()
            .expect("filter upcoming switch");
        let sw_rect = harness.rect_of(upcoming_sw);
        let sw_x = sw_rect.origin.x.value() + sw_rect.size.width.value() * 0.5;
        let sw_y = sw_rect.origin.y.value() + sw_rect.size.height.value() * 0.5;
        EconomicCalendarWidget::reset_render_counters();
        suite.measure_us(
            "econ_cal_toolbar_filter_count_toggle_frame_us",
            2,
            13,
            1_500.0,
            || {
                harness.headless.click(harness.win, sw_x, sw_y);
                let out = harness.pump_frame(16.6);
                assert!(out.did_paint);
                assert_eq!(
                    EconomicCalendarWidget::render_counters().toolbar_rebuilds,
                    0
                );
                black_box(out.did_paint);
            },
        );
        if widget_ref(&harness, &pane_id)
            .config_ref()
            .active_filter_count()
            != 0
        {
            harness.click(sw_x, sw_y);
            harness.pump_until_idle(60);
        }
        harness.key_tap(KeyCode::Escape, Modifiers::empty());
        harness.pump_until_idle(60);
    }

    {
        let filter_btn = widget_ref(&harness, &pane_id).view().filter_btn_node();
        let fb_rect = harness.rect_of(filter_btn);
        let fb_x = fb_rect.origin.x.value() + fb_rect.size.width.value() * 0.5;
        let fb_y = fb_rect.origin.y.value() + fb_rect.size.height.value() * 0.5;
        suite.measure_probe_us(
            "econ_cal_filter_popover_open_close_frame_us",
            2_500.0,
            || {
                let iters = if cfg!(debug_assertions) { 3 } else { 15 };
                let mut samples = Vec::with_capacity(iters);
                for round in 0..(2 + iters) {
                    EconomicCalendarWidget::reset_render_counters();
                    let t0 = Instant::now();
                    harness.headless.click(harness.win, fb_x, fb_y);
                    let out_open = harness.pump_frame(16.6);
                    assert!(out_open.did_paint);
                    assert!(harness.window().has_open_popups());
                    harness
                        .headless
                        .key_tap(harness.win, KeyCode::Escape, Modifiers::empty());
                    let out_close = harness.pump_frame(16.6);
                    let elapsed = t0.elapsed();
                    assert!(!harness.window().has_open_popups());
                    assert_eq!(
                        EconomicCalendarWidget::render_counters().toolbar_rebuilds,
                        0
                    );
                    black_box((out_open.did_paint, out_close.did_paint));
                    if round >= 2 {
                        samples.push(elapsed.as_secs_f64() * 1_000_000.0);
                    }
                    harness.pump_until_idle(40);
                }
                samples.sort_by(f64::total_cmp);
                samples[samples.len() / 2]
            },
        );
    }

    {
        let alert_btn = widget_ref(&harness, &pane_id).view().alert_btn_node();
        let ab_rect = harness.rect_of(alert_btn);
        let ab_x = ab_rect.origin.x.value() + ab_rect.size.width.value() * 0.5;
        let ab_y = ab_rect.origin.y.value() + ab_rect.size.height.value() * 0.5;
        suite.measure_probe_us(
            "econ_cal_alert_popover_open_close_frame_us",
            1_800.0,
            || {
                let iters = if cfg!(debug_assertions) { 3 } else { 15 };
                let mut samples = Vec::with_capacity(iters);
                for round in 0..(2 + iters) {
                    EconomicCalendarWidget::reset_render_counters();
                    let t0 = Instant::now();
                    harness.headless.click(harness.win, ab_x, ab_y);
                    let out_open = harness.pump_frame(16.6);
                    assert!(out_open.did_paint);
                    assert!(harness.window().has_open_popups());
                    harness
                        .headless
                        .key_tap(harness.win, KeyCode::Escape, Modifiers::empty());
                    let out_close = harness.pump_frame(16.6);
                    let elapsed = t0.elapsed();
                    assert!(!harness.window().has_open_popups());
                    assert_eq!(
                        EconomicCalendarWidget::render_counters().toolbar_rebuilds,
                        0
                    );
                    black_box((out_open.did_paint, out_close.did_paint));
                    if round >= 2 {
                        samples.push(elapsed.as_secs_f64() * 1_000_000.0);
                    }
                    harness.pump_until_idle(40);
                }
                samples.sort_by(f64::total_cmp);
                samples[samples.len() / 2]
            },
        );
    }

    {
        let alert_btn = widget_ref(&harness, &pane_id).view().alert_btn_node();
        harness.click_node(alert_btn);
        harness.pump_until_idle(60);
        let sound_sw = widget_ref(&harness, &pane_id)
            .view()
            .alert_switches()
            .expect("alert switches")[0];
        let sw_rect = harness.rect_of(sound_sw);
        let sw_x = sw_rect.origin.x.value() + sw_rect.size.width.value() * 0.5;
        let sw_y = sw_rect.origin.y.value() + sw_rect.size.height.value() * 0.5;
        let init_sound = widget_ref(&harness, &pane_id)
            .config_ref()
            .alerts
            .sound_enabled;
        EconomicCalendarWidget::reset_render_counters();
        suite.measure_us(
            "econ_cal_alert_popover_toggle_sync_frame_us",
            2,
            13,
            1_200.0,
            || {
                harness.headless.click(harness.win, sw_x, sw_y);
                let out = harness.pump_frame(16.6);
                assert!(out.did_paint);
                assert_eq!(
                    EconomicCalendarWidget::render_counters().alert_popover_opens,
                    0
                );
                assert_eq!(
                    EconomicCalendarWidget::render_counters().toolbar_rebuilds,
                    0
                );
                black_box(out.did_paint);
            },
        );
        if widget_ref(&harness, &pane_id)
            .config_ref()
            .alerts
            .sound_enabled
            != init_sound
        {
            harness.click(sw_x, sw_y);
            harness.pump_until_idle(60);
        }
        harness.key_tap(KeyCode::Escape, Modifiers::empty());
        harness.pump_until_idle(60);
    }

    {
        let search_root = widget_ref(&harness, &pane_id).view().search_input().root();
        harness.click_node(search_root);
        harness.pump_until_idle(40);
        let mut search_toggle = false;
        EconomicCalendarWidget::reset_render_counters();
        suite.measure_us(
            "econ_cal_toolbar_search_typing_frame_us",
            3,
            21,
            1_500.0,
            || {
                search_toggle = !search_toggle;
                if search_toggle {
                    harness.headless.inject_input(
                        harness.win,
                        InputKind::Key {
                            code: KeyCode::KeyC,
                            state: KeyState::Down,
                            modifiers: Modifiers::empty(),
                            repeat: false,
                            text: Some(SmolStr::new_static("c")),
                        },
                    );
                    harness.headless.inject_input(
                        harness.win,
                        InputKind::Key {
                            code: KeyCode::KeyC,
                            state: KeyState::Up,
                            modifiers: Modifiers::empty(),
                            repeat: false,
                            text: None,
                        },
                    );
                } else {
                    harness
                        .headless
                        .key_tap(harness.win, KeyCode::Backspace, Modifiers::empty());
                }
                let out = harness.pump_frame(16.6);
                assert!(out.did_paint);
                assert_eq!(
                    EconomicCalendarWidget::render_counters().toolbar_rebuilds,
                    0
                );
                black_box(out.did_paint);
            },
        );
        if search_toggle {
            harness.key_tap(KeyCode::Backspace, Modifiers::empty());
            harness.pump_until_idle(40);
        }
    }

    suite.finish();
}

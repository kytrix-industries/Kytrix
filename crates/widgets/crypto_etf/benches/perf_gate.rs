use std::{
    hint::black_box,
    sync::Arc,
    time::{Duration, Instant},
};

use data_core::time::UnixMillis;
use i18n::{locale::Locale, translate::Translate};
use kytrix_model::{
    domains::{
        CalendarDate, CryptoEtfSnapshot, EtfAsset as ModelEtfAsset, EtfAssetTable, EtfFlowRow,
        OptFiniteF64,
    },
    memory::InMemoryKytrixHub,
    ports::KytrixDataSource,
    session::{PlanCode, PlanFeatures, SessionEntitlements},
};
use smol_str::SmolStr;
use time::{Date, Month};
use ui::{
    event::{InputKind, Modifiers, PointerButton, ScrollDelta, ScrollPhase},
    headless::HeadlessBackend,
    math::{LogicalPoint, LogicalSize, px},
    perf::PerfSuite,
    reactive::ReactiveRuntime,
    theme::Theme,
};
use widget::{
    contract::Widget,
    headless::{assertions::find_node_by_a11y, harness::WidgetHarness},
    persistence::{
        PaneContentSpec, PaneId, PaneSpec, VersionedWidgetConfig, WORKSPACES_SCHEMA_VERSION,
        WorkspaceEntry, WorkspaceId, WorkspaceLayout, WorkspacesDocument,
    },
    registry::WidgetRegistry,
    services::LanguageState,
};
use widget_crypto_etf::{
    analytics::{EtfProjection, resolve_issuers_compare_set},
    config::{CryptoEtfConfig, EtfBarMode, EtfGranularity, EtfMaPeriod, EtfWindow},
    model::{EtfAsset, EtfSnapshot},
    scene::{
        EtfSceneScratch, FlowBaseSceneInput, HUD_TOP_CLEARANCE_PX, IssuersBaseSceneInput,
        build_flow_base_scene, build_issuers_base_scene, make_plot_rect,
    },
    viewport::EtfViewport,
    widget::CryptoEtfWidget,
};

const TICKERS_16: [&str; 16] = [
    "IBIT", "FBTC", "BITB", "ARKB", "BTCO", "EZBC", "BRRR", "HODL", "BTCW", "GBTC", "BTC", "DEFI",
    "BETH", "XBTF", "OBTC", "YBTC",
];

fn make_model_etf_1000x16() -> CryptoEtfSnapshot {
    let start_julian = Date::from_calendar_date(2023, Month::January, 2)
        .expect("start date")
        .to_julian_day();
    let mut rows = Vec::with_capacity(1_000);
    for day in 0..1_000_i32 {
        let d = Date::from_julian_day(start_julian + day).expect("day date");
        let date = CalendarDate {
            year: d.year() as i16,
            month: u8::from(d.month()),
            day: d.day(),
        };
        let mut values = Vec::with_capacity(16);
        let mut total = 0.0f64;
        for ti in 0..16usize {
            let missing = day < 995 && ((day as usize * 7 + ti * 13) % 29 == 0);
            if missing {
                values.push(OptFiniteF64::NONE);
            } else {
                let wave = ((day as f64) * 0.13 + (ti as f64) * 0.71).sin();
                let bias = (16 - ti) as f64 * 2.5 - 12.0;
                let v = wave * 95.0 + bias;
                total += v;
                values.push(OptFiniteF64::some(v).expect("finite"));
            }
        }
        rows.push(EtfFlowRow {
            date,
            values,
            total: OptFiniteF64::some(total).expect("finite"),
        });
    }

    let tickers = TICKERS_16.iter().map(|&s| SmolStr::new_static(s)).collect();

    CryptoEtfSnapshot {
        assets: vec![EtfAssetTable {
            asset: ModelEtfAsset::Btc,
            tickers,
            rows,
        }],
        updated_at_ms: UnixMillis::new(1_773_532_800_000).expect("valid ts"),
    }
}

fn click_rect_center(harness: &mut WidgetHarness, rect: ui::math::LogicalRect) {
    let pt = LogicalPoint::new(
        px(rect.origin.x.value() + rect.size.width.value() * 0.5),
        px(rect.origin.y.value() + rect.size.height.value() * 0.5),
    );
    harness.headless.inject_input(
        harness.win,
        InputKind::PointerDown {
            position: pt,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    harness.headless.inject_input(
        harness.win,
        InputKind::PointerUp {
            position: pt,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    let _ = harness.pump_frame(16.6);
}

fn select_window_timed_us(harness: &mut WidgetHarness, option_label: &str) -> f64 {
    harness.click_a11y(accesskit::Role::ComboBox, "ETF time window");
    harness.pump_until_idle(120);
    let opt = find_node_by_a11y(
        harness.window(),
        accesskit::Role::ListBoxOption,
        option_label,
    )
    .expect("window select option");
    let pt = LogicalPoint::new(px(opt.x + opt.width * 0.5), px(opt.y + opt.height * 0.5));
    let t0 = Instant::now();
    harness.headless.inject_input(
        harness.win,
        InputKind::PointerDown {
            position: pt,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    harness.headless.inject_input(
        harness.win,
        InputKind::PointerUp {
            position: pt,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    let out = harness.pump_frame(16.6);
    let elapsed_us = t0.elapsed().as_secs_f64() * 1_000_000.0;
    black_box(out.did_layout);
    harness.pump_until_idle(120);
    elapsed_us
}

fn main() {
    std::thread::Builder::new()
        .name("perf-gate".to_owned())
        .stack_size(8 * 1024 * 1024)
        .spawn(run_perf_gate)
        .expect("spawn perf-gate thread")
        .join()
        .expect("perf-gate thread");
}

fn run_perf_gate() {
    PerfSuite::spin_warmup_cpu();

    let raw_snapshot = make_model_etf_1000x16();
    let parsed_snapshot = EtfSnapshot::from_model(raw_snapshot.clone()).expect("parsed snapshot");
    let matrix = parsed_snapshot.matrix(EtfAsset::Btc);
    let all_mask = matrix.all_tickers_mask();
    let daily_proj = EtfProjection::build(&matrix, all_mask, EtfGranularity::Daily);

    let mut vp_500 = EtfViewport {
        visible_bars: 500.0,
        right_offset: 0.0,
        custom_zoom: true,
    };
    vp_500.clamp(daily_proj.bars.len());

    let theme = Theme::dark();
    let mut reactive = ReactiveRuntime::new();
    let lang = LanguageState::new(
        &mut reactive,
        Translate::new(i18n_locales::catalog::embedded(), Locale::En),
    );
    let mut scratch = EtfSceneScratch::default();

    let hub = Arc::new(InMemoryKytrixHub::new());
    hub.state.write().etf = Ok(Some(raw_snapshot.clone()));
    hub.set_entitlements(Some(SessionEntitlements {
        revision: 1,
        plan: PlanCode::Pro,
        features: PlanFeatures {
            crypto_etf: true,
            ..PlanFeatures::default()
        },
        next_change_at: None,
    }));

    let mut registry = WidgetRegistry::new();
    registry
        .register_widget::<CryptoEtfWidget>()
        .expect("register crypto_etf");

    let cfg = CryptoEtfConfig {
        asset: EtfAsset::Btc,
        flow_window: EtfWindow::Days90,
        issuers_window: EtfWindow::Days90,
        ledger_window: EtfWindow::All,
        bar_mode: EtfBarMode::Stacked,
        show_cumulative: true,
        ma_period: EtfMaPeriod::Days7,
        ..CryptoEtfConfig::default()
    };
    let pane_id = PaneId::generate();
    let pane = PaneSpec {
        id: pane_id.clone(),
        content: PaneContentSpec::Widget {
            widget_id: SmolStr::new(CryptoEtfWidget::DESCRIPTOR.id.as_str()),
            config: Some(VersionedWidgetConfig::encode(&cfg).expect("encode cfg")),
        },
        follow_group: None,
    };
    let ws_id = WorkspaceId::generate();
    let doc = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(ws_id.clone()),
        entries: vec![WorkspaceEntry {
            id: ws_id,
            name: SmolStr::new_static("PerfCryptoEtf"),
            layout: WorkspaceLayout::Pane { pane },
        }],
        widget_defaults: Default::default(),
    };

    let hub_setup = Arc::clone(&hub);
    let mut harness = WidgetHarness::for_workspace(
        i18n_locales::catalog::embedded(),
        registry,
        doc,
        LogicalSize::new(px(1280.0), px(800.0)),
        HeadlessBackend::Auto,
        move |_, services, host| {
            services
                .insert::<dyn KytrixDataSource>(Arc::clone(&hub_setup) as Arc<dyn KytrixDataSource>);
            host.account.set(Some(SmolStr::new_static("perf-user")));
        },
    );

    harness.pump_until(Duration::from_secs(5), |h| {
        h.manager
            .stage()
            .pane_widget_ref::<CryptoEtfWidget>(&pane_id)
            .is_some_and(|w| w.projection().is_some())
    });
    let _ = harness.readback();
    harness.pump_until_idle(60);
    let backend_name = harness.window().last_render_stats().backend_name;

    let mut suite = PerfSuite::new(backend_name);

    suite.measure_batched_us("crypto_etf_ingest_1000x16_us", 10, 51, 250.0, || {
        let snap = EtfSnapshot::from_model(raw_snapshot.clone()).expect("ingest");
        black_box(snap.matrices[0].day_count());
    });

    suite.measure_batched_us("crypto_etf_project_1000x16_daily_us", 10, 51, 150.0, || {
        let proj = EtfProjection::build(&matrix, all_mask, EtfGranularity::Daily);
        black_box(proj.bars.len());
    });

    suite.measure_batched_us(
        "crypto_etf_project_1000x16_weekly_us",
        10,
        51,
        180.0,
        || {
            let proj = EtfProjection::build(&matrix, all_mask, EtfGranularity::Weekly);
            black_box(proj.bars.len());
        },
    );

    suite.measure_batched_us(
        "crypto_etf_scene_flow_stacked_500_us",
        10,
        51,
        350.0,
        || {
            let scene = build_flow_base_scene(
                FlowBaseSceneInput {
                    matrix: &matrix,
                    proj: &daily_proj,
                    viewport: &vp_500,
                    bar_mode: EtfBarMode::Stacked,
                    show_cumulative: true,
                    ma_period: EtfMaPeriod::Days7,
                    canvas_w: 1100.0,
                    canvas_h: 560.0,
                    theme: &theme,
                    lang: &lang,
                },
                &mut scratch,
            );
            black_box(scene.visible.end);
        },
    );

    let issuers_compare_500 = resolve_issuers_compare_set(&matrix, &[], 500, 1_000);
    suite.measure_batched_us(
        "crypto_etf_scene_issuers_multiline_500_us",
        10,
        51,
        250.0,
        || {
            let scene = build_issuers_base_scene(
                IssuersBaseSceneInput {
                    matrix: &matrix,
                    compare_set: &issuers_compare_500,
                    day_start: 500,
                    day_end: 1_000,
                    canvas_w: 1100.0,
                    canvas_h: 320.0,
                    theme: &theme,
                },
                &mut scratch,
            );
            black_box(scene.day_end);
        },
    );

    let flow_canvas = find_node_by_a11y(harness.window(), accesskit::Role::Canvas, "ETF chart")
        .expect("flow canvas");
    harness.hover(
        flow_canvas.x + flow_canvas.width * 0.5,
        flow_canvas.y + flow_canvas.height * 0.5,
    );
    harness.pump_until_idle(20);

    let mut h_step = 0usize;
    suite.measure_us("crypto_etf_flow_hover_frame_us", 5, 25, 4_000.0, || {
        h_step += 1;
        let x =
            flow_canvas.x + 40.0 + ((h_step * 23) as f32 % (flow_canvas.width - 80.0).max(40.0));
        let y =
            flow_canvas.y + 30.0 + ((h_step * 17) as f32 % (flow_canvas.height - 60.0).max(30.0));
        harness.headless.inject_input(
            harness.win,
            InputKind::PointerMove {
                position: LogicalPoint::new(px(x), px(y)),
                modifiers: Modifiers::empty(),
            },
        );
        let out = harness.pump_frame(16.6);
        black_box(out.did_layout);
    });

    let (flow_bar_cx, flow_bar_step) = {
        let w = harness
            .manager
            .stage()
            .pane_widget_ref::<CryptoEtfWidget>(&pane_id)
            .expect("crypto_etf");
        let len = w.projection().expect("proj").bars.len();
        let plot = make_plot_rect(flow_canvas.width, flow_canvas.height);
        let x_proj = w.viewport().x_projection(len, plot.x, plot.width);
        let vis = x_proj.visible_range(len);
        let mid = (vis.start + vis.end) / 2;
        (
            flow_canvas.x + x_proj.index_to_x(mid),
            x_proj.step_px as f32,
        )
    };
    let flow_dx = (flow_bar_step * 0.25).clamp(1.0, 4.0);
    let flow_cy = flow_canvas.y + HUD_TOP_CLEARANCE_PX + 80.0;
    harness.hover(flow_bar_cx - flow_dx, flow_cy);
    harness.pump_until_idle(20);

    let mut fx_step = 0usize;
    suite.measure_us(
        "crypto_etf_flow_hover_same_bar_x_motion_only_us",
        5,
        25,
        1_000.0,
        || {
            fx_step += 1;
            let x = if !fx_step.is_multiple_of(2) {
                flow_bar_cx + flow_dx
            } else {
                flow_bar_cx - flow_dx
            };
            harness.headless.inject_input(
                harness.win,
                InputKind::PointerMove {
                    position: LogicalPoint::new(px(x), px(flow_cy)),
                    modifiers: Modifiers::empty(),
                },
            );
            let out = harness.pump_frame(16.6);
            assert!(out.motion_only_update && !out.did_layout && !out.did_paint);
            black_box(out.render_stats.draw_calls);
        },
    );

    let mut fxy_step = 0usize;
    suite.measure_us(
        "crypto_etf_flow_hover_same_bar_cursor_follow_us",
        5,
        25,
        2_000.0,
        || {
            fxy_step += 1;
            let x = if fxy_step.is_multiple_of(2) {
                flow_bar_cx + flow_dx
            } else {
                flow_bar_cx - flow_dx
            };
            let y = flow_canvas.y
                + HUD_TOP_CLEARANCE_PX
                + 20.0
                + ((fxy_step * 17) as f32
                    % (flow_canvas.height - HUD_TOP_CLEARANCE_PX - 40.0).max(20.0));
            harness.headless.inject_input(
                harness.win,
                InputKind::PointerMove {
                    position: LogicalPoint::new(px(x), px(y)),
                    modifiers: Modifiers::empty(),
                },
            );
            let out = harness.pump_frame(16.6);
            assert!(!out.did_layout);
            black_box(out.render_stats.draw_calls);
        },
    );

    harness.hover(4.0, 4.0);
    harness.pump_until_idle(120);

    let mut zp_step = 0usize;
    suite.measure_us("crypto_etf_flow_zoom_pan_frame_us", 3, 15, 2_000.0, || {
        zp_step += 1;
        let dy = if zp_step.is_multiple_of(2) {
            -120.0
        } else {
            120.0
        };
        harness.wheel_px(
            flow_canvas.x + flow_canvas.width * 0.5,
            flow_canvas.y + flow_canvas.height * 0.5,
            0.0,
            dy,
            Modifiers::empty(),
        );
        if zp_step.is_multiple_of(3) {
            let start = LogicalPoint::new(
                px(flow_canvas.x + flow_canvas.width * 0.4),
                px(flow_canvas.y + flow_canvas.height * 0.5),
            );
            let next = LogicalPoint::new(
                px(flow_canvas.x + flow_canvas.width * 0.55),
                px(flow_canvas.y + flow_canvas.height * 0.5),
            );
            harness.headless.inject_input(
                harness.win,
                InputKind::PointerDown {
                    position: start,
                    button: PointerButton::Primary,
                    modifiers: Modifiers::empty(),
                },
            );
            harness.headless.inject_input(
                harness.win,
                InputKind::PointerMove {
                    position: next,
                    modifiers: Modifiers::empty(),
                },
            );
            harness.headless.inject_input(
                harness.win,
                InputKind::PointerUp {
                    position: next,
                    button: PointerButton::Primary,
                    modifiers: Modifiers::empty(),
                },
            );
            let out = harness.pump_frame(16.6);
            black_box(out.did_layout);
        }
    });

    harness.hover(4.0, 4.0);
    harness.pump_until_idle(120);

    let flow_tab =
        find_node_by_a11y(harness.window(), accesskit::Role::Tab, "Flow").expect("Flow tab");
    let issuers_tab =
        find_node_by_a11y(harness.window(), accesskit::Role::Tab, "Issuers").expect("Issuers tab");
    let ledger_tab =
        find_node_by_a11y(harness.window(), accesskit::Role::Tab, "Ledger").expect("Ledger tab");
    let tab_rects = [
        harness.rect_of(issuers_tab.id),
        harness.rect_of(ledger_tab.id),
        harness.rect_of(flow_tab.id),
    ];
    let mut tab_step = 0usize;
    suite.measure_us("crypto_etf_view_switch_frame_us", 3, 18, 5_000.0, || {
        let r = tab_rects[tab_step % 3];
        tab_step += 1;
        click_rect_center(&mut harness, r);
    });

    harness.click_a11y(accesskit::Role::Tab, "Issuers");
    harness.pump_until_idle(30);

    let col_cum = find_node_by_a11y(
        harness.window(),
        accesskit::Role::ColumnHeader,
        "Cumulative",
    )
    .expect("Cumulative header");
    let col_win = find_node_by_a11y(
        harness.window(),
        accesskit::Role::ColumnHeader,
        "Period (90D)",
    )
    .expect("Period (90D) header");
    let col_latest = find_node_by_a11y(harness.window(), accesskit::Role::ColumnHeader, "Latest")
        .expect("Latest header");
    let col_win_rate = find_node_by_a11y(
        harness.window(),
        accesskit::Role::ColumnHeader,
        "Win % (90D)",
    )
    .expect("Win % (90D) header");
    let col_fund = find_node_by_a11y(harness.window(), accesskit::Role::ColumnHeader, "Fund")
        .expect("Fund header");
    let sort_rects = [
        harness.rect_of(col_win.id),
        harness.rect_of(col_latest.id),
        harness.rect_of(col_win_rate.id),
        harness.rect_of(col_fund.id),
        harness.rect_of(col_cum.id),
    ];
    let mut sort_step = 0usize;
    suite.measure_us("crypto_etf_issuers_sort_frame_us", 3, 20, 4_000.0, || {
        let r = sort_rects[sort_step % sort_rects.len()];
        sort_step += 1;
        click_rect_center(&mut harness, r);
    });

    harness.pump_until_idle(120);

    let mut issuers_win_step = 0usize;
    suite.measure_probe_us("crypto_etf_issuers_window_switch_frame_us", 2_000.0, || {
        let iters = if cfg!(debug_assertions) { 3 } else { 15 };
        let mut samples = Vec::with_capacity(iters);
        for round in 0..(2 + iters) {
            let (label, expected) = if issuers_win_step.is_multiple_of(2) {
                ("30D", EtfWindow::Days30)
            } else {
                ("1Y", EtfWindow::Year1)
            };
            issuers_win_step += 1;
            let proj_before = harness
                .manager
                .stage()
                .pane_widget_ref::<CryptoEtfWidget>(&pane_id)
                .expect("crypto_etf")
                .projection_builds();
            let us = select_window_timed_us(&mut harness, label);
            let w = harness
                .manager
                .stage()
                .pane_widget_ref::<CryptoEtfWidget>(&pane_id)
                .expect("crypto_etf");
            assert_eq!(w.config().issuers_window, expected);
            assert_eq!(w.projection_builds(), proj_before);
            if round >= 2 {
                samples.push(us);
            }
        }
        samples.sort_by(f64::total_cmp);
        samples[samples.len() / 2]
    });
    let _ = select_window_timed_us(&mut harness, "90D");

    let issuers_row0_rect = {
        let vp_node = harness
            .manager
            .stage()
            .pane_widget_ref::<CryptoEtfWidget>(&pane_id)
            .expect("crypto_etf")
            .issuers_rows_viewport();
        let vp_rect = harness.rect_of(vp_node);
        ui::math::LogicalRect::new(
            vp_rect.origin.x,
            vp_rect.origin.y,
            vp_rect.size.width,
            px(28.0),
        )
    };
    suite.measure_us(
        "crypto_etf_issuers_compare_toggle_frame_us",
        3,
        20,
        2_000.0,
        || {
            click_rect_center(&mut harness, issuers_row0_rect);
        },
    );
    {
        let (needs_reset, reset_node) = {
            let w = harness
                .manager
                .stage()
                .pane_widget_ref::<CryptoEtfWidget>(&pane_id)
                .expect("crypto_etf");
            (
                !w.config().issuers_compare_funds.is_empty(),
                w.issuers_reset_btn_node(),
            )
        };
        if needs_reset {
            let r = harness.rect_of(reset_node);
            click_rect_center(&mut harness, r);
            harness.pump_until_idle(30);
        }
    }

    let (chip0_pt, chip1_pt) = {
        let chips_row = harness
            .manager
            .stage()
            .pane_widget_ref::<CryptoEtfWidget>(&pane_id)
            .expect("crypto_etf")
            .issuers_chips_row();
        let children = harness.window().children(chips_row);
        let r0 = harness.rect_of(children[0]);
        let r1 = harness.rect_of(children[1]);
        (
            LogicalPoint::new(
                px(r0.origin.x.value() + 12.0),
                px(r0.origin.y.value() + r0.size.height.value() * 0.5),
            ),
            LogicalPoint::new(
                px(r1.origin.x.value() + 12.0),
                px(r1.origin.y.value() + r1.size.height.value() * 0.5),
            ),
        )
    };
    harness.hover(chip0_pt.x.value(), chip0_pt.y.value());
    harness.pump_until_idle(20);
    let base_before_hi = harness
        .manager
        .stage()
        .pane_widget_ref::<CryptoEtfWidget>(&pane_id)
        .expect("crypto_etf")
        .issuers_base_builds();
    let mut hi_step = 0usize;
    suite.measure_us(
        "crypto_etf_issuers_hover_highlight_frame_us",
        5,
        25,
        1_000.0,
        || {
            hi_step += 1;
            let pt = if hi_step.is_multiple_of(2) {
                chip0_pt
            } else {
                chip1_pt
            };
            harness.headless.inject_input(
                harness.win,
                InputKind::PointerMove {
                    position: pt,
                    modifiers: Modifiers::empty(),
                },
            );
            let out = harness.pump_frame(16.6);
            assert!(!out.did_layout);
            black_box(out.render_stats.draw_calls);
        },
    );
    assert_eq!(
        harness
            .manager
            .stage()
            .pane_widget_ref::<CryptoEtfWidget>(&pane_id)
            .expect("crypto_etf")
            .issuers_base_builds(),
        base_before_hi
    );
    harness.hover(4.0, 4.0);
    harness.pump_until_idle(30);

    let issuers_canvas = find_node_by_a11y(
        harness.window(),
        accesskit::Role::Canvas,
        "Cumulative comparison",
    )
    .expect("issuers canvas");
    harness.hover(
        issuers_canvas.x + issuers_canvas.width * 0.5,
        issuers_canvas.y + issuers_canvas.height * 0.5,
    );
    harness.pump_until_idle(60);

    let mut ih_step = 0usize;
    suite.measure_us("crypto_etf_issuers_hover_frame_us", 5, 25, 4_000.0, || {
        ih_step += 1;
        let x = issuers_canvas.x
            + 20.0
            + ((ih_step * 29) as f32 % (issuers_canvas.width - 40.0).max(20.0));
        let y = issuers_canvas.y + issuers_canvas.height * 0.5;
        harness.headless.inject_input(
            harness.win,
            InputKind::PointerMove {
                position: LogicalPoint::new(px(x), px(y)),
                modifiers: Modifiers::empty(),
            },
        );
        let out = harness.pump_frame(16.6);
        black_box(out.did_layout);
    });

    let (issuers_day_cx, issuers_day_step) = {
        let w = harness
            .manager
            .stage()
            .pane_widget_ref::<CryptoEtfWidget>(&pane_id)
            .expect("crypto_etf");
        let (day_start, day_end) = w.issuers_day_range();
        let day_count = day_end.saturating_sub(day_start);
        let plot = make_plot_rect(issuers_canvas.width, issuers_canvas.height);
        let x_proj = EtfViewport {
            visible_bars: day_count.max(1) as f64,
            right_offset: 0.0,
            custom_zoom: false,
        }
        .x_projection(day_count, plot.x, plot.width);
        let mid_rel = day_count / 2;
        (
            issuers_canvas.x + x_proj.index_to_x(mid_rel),
            x_proj.step_px as f32,
        )
    };
    let issuers_dx = (issuers_day_step * 0.25).clamp(1.0, 4.0);
    let issuers_cy = issuers_canvas.y + HUD_TOP_CLEARANCE_PX + 60.0;
    harness.hover(issuers_day_cx - issuers_dx, issuers_cy);
    harness.pump_until_idle(20);

    let mut ix_step = 0usize;
    suite.measure_us(
        "crypto_etf_issuers_hover_same_day_x_motion_only_us",
        5,
        25,
        1_000.0,
        || {
            ix_step += 1;
            let x = if !ix_step.is_multiple_of(2) {
                issuers_day_cx + issuers_dx
            } else {
                issuers_day_cx - issuers_dx
            };
            harness.headless.inject_input(
                harness.win,
                InputKind::PointerMove {
                    position: LogicalPoint::new(px(x), px(issuers_cy)),
                    modifiers: Modifiers::empty(),
                },
            );
            let out = harness.pump_frame(16.6);
            assert!(out.motion_only_update && !out.did_layout && !out.did_paint);
            black_box(out.render_stats.draw_calls);
        },
    );

    harness.hover(4.0, 4.0);
    harness.pump_until_idle(120);

    harness.click_a11y(accesskit::Role::Tab, "Ledger");
    harness.pump_until_idle(30);

    let ledger_table = find_node_by_a11y(harness.window(), accesskit::Role::Table, "Ledger")
        .expect("Ledger table");
    let scroll_pos = LogicalPoint::new(
        px(ledger_table.x + ledger_table.width * 0.5),
        px(ledger_table.y + ledger_table.height * 0.5),
    );
    let mut scroll_step = 0usize;
    suite.measure_us("crypto_etf_ledger_scroll_frame_us", 3, 20, 4_000.0, || {
        scroll_step += 1;
        let dy = if (scroll_step / 4).is_multiple_of(2) {
            120.0
        } else {
            -120.0
        };
        let dx = if scroll_step.is_multiple_of(3) {
            if (scroll_step / 6).is_multiple_of(2) {
                78.0
            } else {
                -78.0
            }
        } else {
            0.0
        };
        harness.headless.inject_input(
            harness.win,
            InputKind::Scroll {
                position: scroll_pos,
                delta: ScrollDelta::Pixels(LogicalPoint::new(px(dx), px(dy))),
                phase: ScrollPhase::Update,
                modifiers: Modifiers::empty(),
            },
        );
        let out = harness.pump_frame(16.6);
        black_box(out.did_layout);
    });

    harness.pump_until_idle(120);

    let mut ledger_win_step = 0usize;
    suite.measure_probe_us("crypto_etf_ledger_window_switch_frame_us", 2_000.0, || {
        let iters = if cfg!(debug_assertions) { 3 } else { 15 };
        let mut samples = Vec::with_capacity(iters);
        for round in 0..(2 + iters) {
            let (label, expected) = if ledger_win_step.is_multiple_of(2) {
                ("30D", EtfWindow::Days30)
            } else {
                ("1Y", EtfWindow::Year1)
            };
            ledger_win_step += 1;
            let proj_before = harness
                .manager
                .stage()
                .pane_widget_ref::<CryptoEtfWidget>(&pane_id)
                .expect("crypto_etf")
                .projection_builds();
            let us = select_window_timed_us(&mut harness, label);
            let w = harness
                .manager
                .stage()
                .pane_widget_ref::<CryptoEtfWidget>(&pane_id)
                .expect("crypto_etf");
            assert_eq!(w.config().ledger_window, expected);
            assert_eq!(w.projection_builds(), proj_before);
            if round >= 2 {
                samples.push(us);
            }
        }
        samples.sort_by(f64::total_cmp);
        samples[samples.len() / 2]
    });
    let _ = select_window_timed_us(&mut harness, "ALL");

    let wide_tickers: Vec<SmolStr> = (0..26)
        .map(|i| SmolStr::new(format!("FND{i:02}")))
        .collect();
    let mut wide_snapshot = raw_snapshot.clone();
    wide_snapshot.assets[0].tickers = wide_tickers;
    for (d, row) in wide_snapshot.assets[0].rows.iter_mut().enumerate() {
        let mut vals = Vec::with_capacity(26);
        let mut tot = 0.0f64;
        for f in 0..26usize {
            let v = ((d as f64) * 0.11 + (f as f64) * 0.53).sin() * 60.0 + ((26 - f) as f64);
            tot += v;
            vals.push(OptFiniteF64::some(v).expect("finite"));
        }
        row.values = vals;
        row.total = OptFiniteF64::some(tot).expect("finite");
    }
    {
        let mut st = hub.state.write();
        st.etf = Ok(Some(wide_snapshot.clone()));
        for prod in &st.etf_producers {
            if !prod.is_closed() {
                let _ = prod.try_push(wide_snapshot.clone());
            }
        }
    }
    harness.resize(1600.0, 1600.0);
    harness.pump_until(Duration::from_secs(5), |h| {
        h.manager
            .stage()
            .pane_widget_ref::<CryptoEtfWidget>(&pane_id)
            .is_some_and(|w| w.current_matrix().is_some_and(|m| m.ticker_count() == 26))
    });
    harness.pump_until_idle(120);

    let tall_ledger_table = find_node_by_a11y(harness.window(), accesskit::Role::Table, "Ledger")
        .expect("Tall Ledger table");
    let tall_scroll_pos = LogicalPoint::new(
        px(tall_ledger_table.x + tall_ledger_table.width * 0.5),
        px(tall_ledger_table.y + tall_ledger_table.height * 0.5),
    );
    let mut tall_scroll_step = 0usize;
    suite.measure_us(
        "crypto_etf_ledger_tall_4k_scroll_frame_us",
        3,
        20,
        5_000.0,
        || {
            tall_scroll_step += 1;
            let dy = if (tall_scroll_step / 4).is_multiple_of(2) {
                120.0
            } else {
                -120.0
            };
            let dx = if tall_scroll_step.is_multiple_of(3) {
                if (tall_scroll_step / 6).is_multiple_of(2) {
                    78.0
                } else {
                    -78.0
                }
            } else {
                0.0
            };
            harness.headless.inject_input(
                harness.win,
                InputKind::Scroll {
                    position: tall_scroll_pos,
                    delta: ScrollDelta::Pixels(LogicalPoint::new(px(dx), px(dy))),
                    phase: ScrollPhase::Update,
                    modifiers: Modifiers::empty(),
                },
            );
            let out = harness.pump_frame(16.6);
            black_box(out.did_layout);
        },
    );

    suite.finish();
}

use std::{sync::Arc, time::Duration};

use data_core::time::UnixMillis;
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
use time::{Date, Duration as TimeDuration, Month};
use ui::{
    event::{InputKind, KeyCode, Modifiers},
    headless::HeadlessBackend,
    math::{LogicalPoint, LogicalSize, px},
    theme::MarketColorScheme,
    tree::NodeId,
};
use widget::{
    contract::Widget,
    headless::{assertions::find_node_by_a11y, harness::WidgetHarness},
    persistence::{
        PaneContentSpec, PaneId, PaneSpec, VersionedWidgetConfig, WORKSPACES_SCHEMA_VERSION,
        WorkspaceEntry, WorkspaceId, WorkspaceLayout, WorkspacesDocument,
    },
    registry::WidgetRegistry,
};
use widget_crypto_etf::{
    config::{CryptoEtfConfig, EtfGranularity, EtfWindow},
    scene::{HUD_TOP_CLEARANCE_PX, make_plot_rect},
    viewport::EtfViewport,
    widget::CryptoEtfWidget,
};

fn build_stress_snapshot(days: usize, issuers: usize, extra_day: bool) -> CryptoEtfSnapshot {
    let tickers: Vec<SmolStr> = (0..issuers)
        .map(|i| SmolStr::new(format!("ETF{i:02}")))
        .collect();
    let start = Date::from_calendar_date(2023, Month::January, 1).expect("start");
    let total_days = days + usize::from(extra_day);
    let mut rows = Vec::with_capacity(total_days);
    for d in 0..total_days {
        let date = start + TimeDuration::days(d as i64);
        let cal_date = CalendarDate {
            year: date.year() as i16,
            month: u8::from(date.month()),
            day: date.day(),
        };
        let mut vals = Vec::with_capacity(issuers);
        let mut total = 0.0f64;
        for f in 0..issuers {
            let phase = (d as f64) * 0.13 + (f as f64) * 0.47;
            let v = phase.sin() * 65.0 + if f == 0 { 25.0 } else { -3.0 };
            total += v;
            vals.push(OptFiniteF64::some(v).expect("finite"));
        }
        rows.push(EtfFlowRow {
            date: cal_date,
            values: vals,
            total: OptFiniteF64::some(total).expect("finite"),
        });
    }
    CryptoEtfSnapshot {
        assets: vec![EtfAssetTable {
            asset: ModelEtfAsset::Btc,
            tickers,
            rows,
        }],
        updated_at_ms: UnixMillis::new(1_773_532_800_000).expect("ts"),
    }
}

fn spawn_stress_harness() -> (
    WidgetHarness,
    Arc<InMemoryKytrixHub>,
    PaneId,
    WorkspaceId,
    WorkspaceId,
) {
    let hub = Arc::new(InMemoryKytrixHub::new());
    hub.state.write().etf = Ok(Some(build_stress_snapshot(1_000, 16, false)));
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
    let pane_id = PaneId::generate();
    let ws_a = WorkspaceId::generate();
    let ws_b = WorkspaceId::generate();
    let doc = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(ws_a.clone()),
        entries: vec![
            WorkspaceEntry {
                id: ws_a.clone(),
                name: SmolStr::new_static("PerfEtf"),
                layout: WorkspaceLayout::Pane {
                    pane: PaneSpec {
                        id: pane_id.clone(),
                        content: PaneContentSpec::Widget {
                            widget_id: SmolStr::new_static("kytrix.crypto_etf"),
                            config: Some(
                                VersionedWidgetConfig::encode(&CryptoEtfConfig::default())
                                    .expect("encode"),
                            ),
                        },
                        follow_group: None,
                    },
                },
            },
            WorkspaceEntry {
                id: ws_b.clone(),
                name: SmolStr::new_static("Blank"),
                layout: WorkspaceLayout::single_empty_pane(),
            },
        ],
        widget_defaults: Default::default(),
    };

    let hub_setup = Arc::clone(&hub);
    let mut harness = WidgetHarness::for_workspace(
        i18n_locales::catalog::embedded(),
        registry,
        doc,
        LogicalSize::new(px(1280.0), px(800.0)),
        HeadlessBackend::Auto,
        move |_rt, services, host| {
            services
                .insert::<dyn KytrixDataSource>(Arc::clone(&hub_setup) as Arc<dyn KytrixDataSource>);
            host.account.set(Some(SmolStr::new_static("perf-user")));
        },
    );

    harness.pump_until(Duration::from_secs(5), |h| {
        h.manager
            .stage()
            .pane_widget_ref::<CryptoEtfWidget>(&pane_id)
            .is_some_and(|w| w.projection().is_some_and(|p| p.bars.len() == 1_000))
    });
    let _ = harness.readback();
    harness.pump_until_idle(60);
    (harness, hub, pane_id, ws_a, ws_b)
}

fn etf_widget<'a>(harness: &'a WidgetHarness, pane_id: &PaneId) -> &'a CryptoEtfWidget {
    harness
        .manager
        .stage()
        .pane_widget_ref::<CryptoEtfWidget>(pane_id)
        .expect("crypto_etf widget")
}

fn is_descendant_of(window: &ui::app::Window, mut node: NodeId, ancestor: NodeId) -> bool {
    loop {
        if node == ancestor {
            return true;
        }
        let Some(p) = window.parent(node) else {
            return false;
        };
        node = p;
    }
}

#[test]
fn crypto_etf_idle_zero_redraw() {
    let (mut harness, _hub, _pane_id, _ws_a, _ws_b) = spawn_stress_harness();
    let mut non_idle = 0u64;
    for _ in 0..10 {
        let out = harness.pump_frame(16.6);
        if !out.idle {
            non_idle += 1;
        }
    }
    assert_eq!(non_idle, 0);
}

#[test]
fn crypto_etf_flow_hover_zero_node_churn() {
    let (mut harness, _hub, _pane_id, _ws_a, _ws_b) = spawn_stress_harness();
    let canvas =
        find_node_by_a11y(harness.window(), accesskit::Role::Canvas, "ETF chart").expect("canvas");
    harness.hover(
        canvas.x + canvas.width * 0.5,
        canvas.y + canvas.height * 0.5,
    );
    harness.pump_until_idle(20);
    let baseline = harness.dom_nodes().len();
    let mut churn = 0u64;
    for step in 1..=25usize {
        let x = canvas.x + 40.0 + ((step * 23) as f32 % (canvas.width - 80.0).max(40.0));
        let y = canvas.y + 30.0 + ((step * 17) as f32 % (canvas.height - 60.0).max(30.0));
        harness.headless.inject_input(
            harness.win,
            InputKind::PointerMove {
                position: LogicalPoint::new(px(x), px(y)),
                modifiers: Modifiers::empty(),
            },
        );
        let _ = harness.pump_frame(16.6);
        churn = churn.max(harness.dom_nodes().len().abs_diff(baseline) as u64);
    }
    harness
        .headless
        .inject_input(harness.win, InputKind::PointerLeave);
    harness.pump_until_idle(180);
    churn = churn.max(harness.dom_nodes().len().abs_diff(baseline) as u64);
    assert_eq!(churn, 0);
}

#[test]
fn crypto_etf_flow_hover_zero_base_rebuilds() {
    let (mut harness, _hub, pane_id, _ws_a, _ws_b) = spawn_stress_harness();
    let canvas =
        find_node_by_a11y(harness.window(), accesskit::Role::Canvas, "ETF chart").expect("canvas");
    let base_before = etf_widget(&harness, &pane_id).flow_base_builds();
    let hover_before = etf_widget(&harness, &pane_id).flow_hover_updates();
    for step in 1..=20usize {
        let x = canvas.x + 30.0 + ((step * 29) as f32 % (canvas.width - 60.0).max(30.0));
        let y = canvas.y + 30.0 + ((step * 13) as f32 % (canvas.height - 60.0).max(30.0));
        harness.hover(x, y);
    }
    harness
        .headless
        .inject_input(harness.win, InputKind::PointerLeave);
    harness.pump_until_idle(20);
    let base_after = etf_widget(&harness, &pane_id).flow_base_builds();
    let hover_after = etf_widget(&harness, &pane_id).flow_hover_updates();
    assert_eq!(base_after.saturating_sub(base_before), 0);
    assert!(hover_after > hover_before);
}

#[test]
fn crypto_etf_flow_zoom_pan_zero_node_churn() {
    let (mut harness, _hub, _pane_id, _ws_a, _ws_b) = spawn_stress_harness();
    let canvas =
        find_node_by_a11y(harness.window(), accesskit::Role::Canvas, "ETF chart").expect("canvas");
    let baseline = harness.dom_nodes().len();
    let mut churn = 0u64;
    for step in 1..=12usize {
        let dy = if step.is_multiple_of(2) {
            -120.0
        } else {
            120.0
        };
        harness.wheel_px(
            canvas.x + canvas.width * 0.5,
            canvas.y + canvas.height * 0.5,
            0.0,
            dy,
            Modifiers::empty(),
        );
        if step.is_multiple_of(3) {
            harness.drag(
                (
                    canvas.x + canvas.width * 0.35,
                    canvas.y + canvas.height * 0.5,
                ),
                (
                    canvas.x + canvas.width * 0.65,
                    canvas.y + canvas.height * 0.5,
                ),
                3,
            );
        }
        churn = churn.max(harness.dom_nodes().len().abs_diff(baseline) as u64);
    }
    harness.double_click(
        canvas.x + canvas.width * 0.5,
        canvas.y + canvas.height + 12.0,
    );
    harness.pump_until_idle(180);
    churn = churn.max(harness.dom_nodes().len().abs_diff(baseline) as u64);
    assert_eq!(churn, 0);
}

#[test]
fn crypto_etf_view_switch_zero_node_churn() {
    let (mut harness, _hub, pane_id, _ws_a, _ws_b) = spawn_stress_harness();
    assert!(!etf_widget(&harness, &pane_id).is_ledger_mounted());
    let flow_baseline = harness.dom_nodes().len();

    harness.click_a11y(accesskit::Role::Tab, "Issuers");
    harness.pump_until_idle(20);
    assert_eq!(harness.dom_nodes().len().abs_diff(flow_baseline), 0);
    assert!(!etf_widget(&harness, &pane_id).is_ledger_mounted());

    harness.click_a11y(accesskit::Role::Tab, "Ledger");
    harness.pump_until_idle(20);
    assert!(etf_widget(&harness, &pane_id).is_ledger_mounted());

    let post_ledger_baseline = harness.dom_nodes().len();
    let mut churn = 0u64;
    for tab in ["Flow", "Ledger", "Issuers", "Flow", "Ledger"] {
        harness.click_a11y(accesskit::Role::Tab, tab);
        harness.pump_until_idle(20);
        churn = churn.max(harness.dom_nodes().len().abs_diff(post_ledger_baseline) as u64);
    }
    assert_eq!(churn, 0);
}

#[test]
fn crypto_etf_filter_granularity_toggle_zero_node_churn() {
    let (mut harness, _hub, _pane_id, _ws_a, _ws_b) = spawn_stress_harness();
    let baseline = harness.dom_nodes().len();
    let mut churn = 0u64;

    harness.click_a11y(accesskit::Role::Button, "Chart layers");
    harness.pump_until_idle(20);
    harness.click_a11y(accesskit::Role::RadioButton, "Stacked");
    harness.pump_until_idle(20);
    harness.click_a11y(accesskit::Role::RadioButton, "Net");
    harness.pump_until_idle(20);
    harness.key_tap(KeyCode::Escape, Modifiers::empty());
    harness.pump_until_idle(180);
    churn = churn.max(harness.dom_nodes().len().abs_diff(baseline) as u64);

    for gran in ["1W", "1M", "1D"] {
        harness.click_a11y(accesskit::Role::RadioButton, gran);
        harness.pump_until_idle(20);
        churn = churn.max(harness.dom_nodes().len().abs_diff(baseline) as u64);
    }

    harness.click_a11y(accesskit::Role::ComboBox, "All");
    harness.pump_until_idle(20);
    harness.click_a11y(accesskit::Role::ListBoxOption, "ETF00");
    harness.pump_until_idle(20);
    harness.key_tap(KeyCode::Escape, Modifiers::empty());
    harness.pump_until_idle(20);
    churn = churn.max(harness.dom_nodes().len().abs_diff(baseline) as u64);
    harness.click_a11y(accesskit::Role::Button, "Clear selection");
    harness.pump_until_idle(20);
    churn = churn.max(harness.dom_nodes().len().abs_diff(baseline) as u64);

    harness.click_a11y(accesskit::Role::Tab, "Flow");
    harness.pump_until_idle(180);
    churn = churn.max(harness.dom_nodes().len().abs_diff(baseline) as u64);
    assert_eq!(churn, 0);
}

#[test]
fn crypto_etf_issuers_hover_sort_zero_node_churn() {
    let (mut harness, _hub, _pane_id, _ws_a, _ws_b) = spawn_stress_harness();
    harness.click_a11y(accesskit::Role::Tab, "Issuers");
    harness.pump_until_idle(20);

    let baseline = harness.dom_nodes().len();
    let mut churn = 0u64;
    let chart = find_node_by_a11y(
        harness.window(),
        accesskit::Role::Canvas,
        "Cumulative comparison",
    )
    .expect("issuers chart");

    for step in 1..=10usize {
        let x = chart.x + 20.0 + ((step * 37) as f32 % (chart.width - 40.0).max(20.0));
        let y = chart.y + chart.height * 0.5;
        harness.hover(x, y);
        churn = churn.max(harness.dom_nodes().len().abs_diff(baseline) as u64);
    }
    harness
        .headless
        .inject_input(harness.win, InputKind::PointerLeave);
    harness.pump_until_idle(20);

    for col in [
        "Fund",
        "Latest",
        "Period (90D)",
        "Win % (90D)",
        "Cumulative",
    ] {
        harness.click_a11y(accesskit::Role::ColumnHeader, col);
        harness.pump_until_idle(20);
        churn = churn.max(harness.dom_nodes().len().abs_diff(baseline) as u64);
    }
    assert_eq!(churn, 0);
}

#[test]
fn crypto_etf_ledger_scroll_zero_node_churn() {
    let (mut harness, _hub, pane_id, _ws_a, _ws_b) = spawn_stress_harness();
    harness.click_a11y(accesskit::Role::Tab, "Ledger");
    harness.pump_until_idle(20);

    let baseline = harness.dom_nodes().len();
    let ledger_vp = etf_widget(&harness, &pane_id).ledger_rows_viewport();
    let rect = harness.rect_of(ledger_vp);
    let cx = rect.origin.x.value() + rect.size.width.value() * 0.5;
    let cy = rect.origin.y.value() + rect.size.height.value() * 0.5;

    let mut churn = 0u64;
    for _ in 0..8 {
        harness.wheel_px(cx, cy, 0.0, 120.0, Modifiers::empty());
        churn = churn.max(harness.dom_nodes().len().abs_diff(baseline) as u64);
        harness.wheel_px(cx, cy, 0.0, 120.0, Modifiers::SHIFT);
        churn = churn.max(harness.dom_nodes().len().abs_diff(baseline) as u64);
    }
    harness.pump_until_idle(180);
    churn = churn.max(harness.dom_nodes().len().abs_diff(baseline) as u64);
    assert_eq!(churn, 0);
}

#[test]
fn crypto_etf_resize_zero_node_churn() {
    let (mut harness, _hub, _pane_id, _ws_a, _ws_b) = spawn_stress_harness();
    let baseline = harness.dom_nodes().len();
    let mut churn = 0u64;
    for (w, h) in [
        (1040.0f32, 720.0f32),
        (640.0, 300.0),
        (420.0, 600.0),
        (320.0, 220.0),
        (1280.0, 800.0),
    ] {
        harness.resize(w, h);
        harness.pump_frames(2, 16.6);
        churn = churn.max(harness.dom_nodes().len().abs_diff(baseline) as u64);
    }
    assert_eq!(churn, 0);
}

#[test]
fn crypto_etf_toolbar_zero_runtime_rebuilds() {
    let (mut harness, _hub, pane_id, _ws_a, _ws_b) = spawn_stress_harness();
    let start_rebuilds = etf_widget(&harness, &pane_id).toolbar_rebuilds();

    harness.click_a11y(accesskit::Role::Button, "Chart layers");
    harness.pump_until_idle(20);
    harness.click_a11y(accesskit::Role::RadioButton, "Stacked");
    harness.click_a11y(accesskit::Role::RadioButton, "Net");
    harness.key_tap(KeyCode::Escape, Modifiers::empty());
    harness.pump_until_idle(60);
    harness.click_a11y(accesskit::Role::RadioButton, "1W");
    harness.click_a11y(accesskit::Role::RadioButton, "1D");
    harness.click_a11y(accesskit::Role::Tab, "Issuers");
    harness.click_a11y(accesskit::Role::Tab, "Ledger");
    harness.click_a11y(accesskit::Role::Tab, "Flow");
    harness.resize(360.0, 520.0);
    harness.resize(1280.0, 800.0);
    harness.set_market_scheme(MarketColorScheme::Asia);
    harness.set_market_scheme(MarketColorScheme::International);
    harness.pump_until_idle(30);

    let delta = etf_widget(&harness, &pane_id)
        .toolbar_rebuilds()
        .saturating_sub(start_rebuilds);
    assert_eq!(delta, 0);
}

#[test]
fn crypto_etf_live_snapshot_push_zero_node_churn() {
    let (mut harness, hub, pane_id, _ws_a, _ws_b) = spawn_stress_harness();
    let baseline = harness.dom_nodes().len();

    let next = build_stress_snapshot(1_000, 16, true);
    {
        let mut st = hub.state.write();
        st.etf = Ok(Some(next.clone()));
        for prod in &st.etf_producers {
            if !prod.is_closed() {
                let _ = prod.try_push(next.clone());
            }
        }
    }

    harness.pump_until(Duration::from_secs(5), |h| {
        etf_widget(h, &pane_id)
            .projection()
            .is_some_and(|p| p.bars.len() == 1_001)
    });
    harness.pump_until_idle(30);
    let after = harness.dom_nodes().len();
    assert_eq!(after.abs_diff(baseline), 0);
}

#[test]
fn crypto_etf_unmount_zero_portal_leaks() {
    let (mut harness, _hub, pane_id, _ws_a, ws_b) = spawn_stress_harness();
    let flow_hover_card_root = etf_widget(&harness, &pane_id).flow_hover_card_root();
    let issuers_hover_card_root = etf_widget(&harness, &pane_id).issuers_hover_card_root();

    harness.click_a11y(accesskit::Role::Tab, "Issuers");
    harness.pump_until_idle(20);
    let issuers_chart = find_node_by_a11y(
        harness.window(),
        accesskit::Role::Canvas,
        "Cumulative comparison",
    )
    .expect("issuers chart");
    harness.hover(
        issuers_chart.x + issuers_chart.width * 0.5,
        issuers_chart.y + issuers_chart.height * 0.5,
    );
    harness.pump_until_idle(20);
    assert!(etf_widget(&harness, &pane_id).is_issuers_hover_card_visible());

    harness.click_a11y(accesskit::Role::Tab, "Flow");
    harness.pump_until_idle(20);
    let canvas =
        find_node_by_a11y(harness.window(), accesskit::Role::Canvas, "ETF chart").expect("canvas");
    harness.hover(
        canvas.x + canvas.width * 0.65,
        canvas.y + canvas.height * 0.5,
    );
    harness.pump_until_idle(20);
    assert!(etf_widget(&harness, &pane_id).is_flow_hover_card_visible());

    harness.click_a11y(accesskit::Role::Button, "Chart layers");
    harness.pump_until_idle(20);
    assert!(
        harness
            .dom_nodes()
            .iter()
            .any(|n| n.visible && n.text.as_deref() == Some("Bar mode"))
    );

    {
        let (window, reactive) = harness
            .headless
            .window_and_reactive_mut(harness.win)
            .expect("win");
        assert!(harness.manager.switch_workspace(
            &ws_b,
            window,
            reactive,
            &harness.registry,
            &harness.host,
        ));
    }
    harness.pump_until_idle(30);

    assert!(!harness.window().is_alive(flow_hover_card_root));
    assert!(!harness.window().is_alive(issuers_hover_card_root));
    assert!(!harness.dom_nodes().iter().any(|n| {
        n.id == flow_hover_card_root
            || n.id == issuers_hover_card_root
            || is_descendant_of(harness.window(), n.id, flow_hover_card_root)
            || is_descendant_of(harness.window(), n.id, issuers_hover_card_root)
    }));
    assert!(
        !harness
            .dom_nodes()
            .iter()
            .any(|n| n.text.as_deref() == Some("Bar mode"))
    );
    let _ = KeyCode::Escape;
}

#[test]
fn crypto_etf_flow_hover_steady_state_zero_layout() {
    let (mut harness, _hub, pane_id, _ws_a, _ws_b) = spawn_stress_harness();
    let canvas =
        find_node_by_a11y(harness.window(), accesskit::Role::Canvas, "ETF chart").expect("canvas");
    harness.hover(
        canvas.x + canvas.width * 0.45,
        canvas.y + canvas.height * 0.5,
    );
    harness.pump_until_idle(30);
    assert!(etf_widget(&harness, &pane_id).is_flow_hover_card_visible());

    let baseline = harness.dom_nodes().len();
    let base_before = etf_widget(&harness, &pane_id).flow_base_builds();
    for step in 1..=20usize {
        let x = canvas.x + canvas.width * (0.45 + 0.02 * (step as f32));
        let y = canvas.y + canvas.height * 0.48;
        harness.headless.inject_input(
            harness.win,
            InputKind::PointerMove {
                position: LogicalPoint::new(px(x), px(y)),
                modifiers: Modifiers::empty(),
            },
        );
        let out = harness.pump_frame(16.6);
        assert!(
            !out.did_layout,
            "steady-state flow hover caused layout at step {step}"
        );
        assert_eq!(
            etf_widget(&harness, &pane_id).flow_base_builds(),
            base_before
        );
        assert_eq!(harness.dom_nodes().len(), baseline);
    }
}

#[test]
fn crypto_etf_issuers_hover_zero_base_rebuilds_and_zero_layout() {
    let (mut harness, _hub, pane_id, _ws_a, _ws_b) = spawn_stress_harness();
    harness.click_a11y(accesskit::Role::Tab, "Issuers");
    harness.pump_until_idle(30);

    let chart = find_node_by_a11y(
        harness.window(),
        accesskit::Role::Canvas,
        "Cumulative comparison",
    )
    .expect("issuers chart");
    harness.hover(chart.x + chart.width * 0.30, chart.y + chart.height * 0.5);
    harness.pump_until_idle(30);
    assert!(etf_widget(&harness, &pane_id).is_issuers_hover_card_visible());

    let baseline = harness.dom_nodes().len();
    let base_before = etf_widget(&harness, &pane_id).issuers_base_builds();
    for step in 1..=20usize {
        let x = chart.x + chart.width * (0.30 + 0.025 * (step as f32));
        let y = chart.y + chart.height * 0.5;
        harness.headless.inject_input(
            harness.win,
            InputKind::PointerMove {
                position: LogicalPoint::new(px(x), px(y)),
                modifiers: Modifiers::empty(),
            },
        );
        let out = harness.pump_frame(16.6);
        assert!(
            !out.did_layout,
            "steady-state issuers hover caused layout at step {step}"
        );
        assert_eq!(
            etf_widget(&harness, &pane_id).issuers_base_builds(),
            base_before
        );
        assert_eq!(harness.dom_nodes().len(), baseline);
    }
}

#[test]
fn crypto_etf_tall_4k_ledger_scroll_zero_node_churn() {
    let hub = Arc::new(InMemoryKytrixHub::new());
    hub.state.write().etf = Ok(Some(build_stress_snapshot(120, 26, false)));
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
    let pane_id = PaneId::generate();
    let ws_id = WorkspaceId::generate();
    let doc = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(ws_id.clone()),
        entries: vec![WorkspaceEntry {
            id: ws_id,
            name: SmolStr::new_static("Tall4KPerf"),
            layout: WorkspaceLayout::Pane {
                pane: PaneSpec {
                    id: pane_id.clone(),
                    content: PaneContentSpec::Widget {
                        widget_id: SmolStr::new_static("kytrix.crypto_etf"),
                        config: Some(
                            VersionedWidgetConfig::encode(&CryptoEtfConfig::default())
                                .expect("encode"),
                        ),
                    },
                    follow_group: None,
                },
            },
        }],
        widget_defaults: Default::default(),
    };

    let hub_setup = Arc::clone(&hub);
    let mut harness = WidgetHarness::for_workspace(
        i18n_locales::catalog::embedded(),
        registry,
        doc,
        LogicalSize::new(px(1600.0), px(1800.0)),
        HeadlessBackend::Auto,
        move |_rt, services, host| {
            services
                .insert::<dyn KytrixDataSource>(Arc::clone(&hub_setup) as Arc<dyn KytrixDataSource>);
            host.account.set(Some(SmolStr::new_static("tall-perf")));
        },
    );

    harness.pump_until(Duration::from_secs(5), |h| {
        etf_widget(h, &pane_id)
            .projection()
            .is_some_and(|p| p.bars.len() == 120)
    });
    harness.pump_until_idle(60);

    harness.click_a11y(accesskit::Role::Tab, "Ledger");
    harness.pump_until_idle(60);

    let ledger_vp = etf_widget(&harness, &pane_id).ledger_rows_viewport();
    let visible_rows = harness
        .dom_nodes()
        .into_iter()
        .filter(|n| {
            n.visible
                && n.a11y_role == Some(accesskit::Role::Row)
                && is_descendant_of(harness.window(), n.id, ledger_vp)
        })
        .count();
    assert!(
        visible_rows >= 60,
        "expected >= 60 visible rows at 1600x1800, got {visible_rows}"
    );

    let mut non_idle = 0u64;
    for _ in 0..10 {
        let out = harness.pump_frame(16.6);
        if !out.idle {
            non_idle += 1;
        }
    }
    assert_eq!(non_idle, 0);

    let baseline = harness.dom_nodes().len();
    let rect = harness.rect_of(ledger_vp);
    let cx = rect.origin.x.value() + rect.size.width.value() * 0.5;
    let cy = rect.origin.y.value() + rect.size.height.value() * 0.5;

    let mut churn = 0u64;
    for _ in 0..12 {
        harness.wheel_px(cx, cy, 0.0, 140.0, Modifiers::empty());
        churn = churn.max(harness.dom_nodes().len().abs_diff(baseline) as u64);
        harness.wheel_px(cx, cy, 0.0, 140.0, Modifiers::SHIFT);
        churn = churn.max(harness.dom_nodes().len().abs_diff(baseline) as u64);
    }
    harness.pump_until_idle(180);
    churn = churn.max(harness.dom_nodes().len().abs_diff(baseline) as u64);
    assert_eq!(churn, 0);
}

#[test]
fn crypto_etf_flow_same_bar_x_follow_motion_only_zero_paint_zero_layout() {
    let (mut harness, _hub, pane_id, _ws_a, _ws_b) = spawn_stress_harness();
    let canvas =
        find_node_by_a11y(harness.window(), accesskit::Role::Canvas, "ETF chart").expect("canvas");
    let (bar_cx, bar_step) = {
        let w = etf_widget(&harness, &pane_id);
        let len = w.projection().expect("proj").bars.len();
        let plot = make_plot_rect(canvas.width, canvas.height);
        let x_proj = w.viewport().x_projection(len, plot.x, plot.width);
        let vis = x_proj.visible_range(len);
        let mid = (vis.start + vis.end) / 2;
        (canvas.x + x_proj.index_to_x(mid), x_proj.step_px as f32)
    };
    let dx = (bar_step * 0.25).clamp(1.0, 4.0);
    let cy = canvas.y + HUD_TOP_CLEARANCE_PX + 80.0;
    harness.hover(bar_cx - dx, cy);
    harness.pump_until_idle(30);
    assert!(etf_widget(&harness, &pane_id).is_flow_hover_card_visible());

    let baseline = harness.dom_nodes().len();
    let base_before = etf_widget(&harness, &pane_id).flow_base_builds();
    let hover_updates_before = etf_widget(&harness, &pane_id).flow_hover_updates();
    let card_root = etf_widget(&harness, &pane_id).flow_hover_card_root();

    for step in 0..16usize {
        let x = if step.is_multiple_of(2) {
            bar_cx + dx
        } else {
            bar_cx - dx
        };
        harness.headless.inject_input(
            harness.win,
            InputKind::PointerMove {
                position: LogicalPoint::new(px(x), px(cy)),
                modifiers: Modifiers::empty(),
            },
        );
        let out = harness.pump_frame(16.6);
        assert!(out.motion_only_update);
        assert!(!out.did_paint);
        assert!(!out.did_layout);
        assert_eq!(harness.dom_nodes().len(), baseline);
        let card_rect = harness.visual_rect_of(card_root);
        assert!((card_rect.origin.x.value() - (x + 12.0)).abs() <= 1.5);
    }
    assert_eq!(
        etf_widget(&harness, &pane_id).flow_base_builds(),
        base_before
    );
    assert_eq!(
        etf_widget(&harness, &pane_id).flow_hover_updates(),
        hover_updates_before
    );
}

#[test]
fn crypto_etf_flow_same_bar_y_follow_zero_layout_zero_churn() {
    let (mut harness, _hub, pane_id, _ws_a, _ws_b) = spawn_stress_harness();
    let canvas =
        find_node_by_a11y(harness.window(), accesskit::Role::Canvas, "ETF chart").expect("canvas");
    let bar_cx = {
        let w = etf_widget(&harness, &pane_id);
        let len = w.projection().expect("proj").bars.len();
        let plot = make_plot_rect(canvas.width, canvas.height);
        let x_proj = w.viewport().x_projection(len, plot.x, plot.width);
        let vis = x_proj.visible_range(len);
        let mid = (vis.start + vis.end) / 2;
        canvas.x + x_proj.index_to_x(mid)
    };
    let y_base = canvas.y + HUD_TOP_CLEARANCE_PX + 40.0;
    harness.hover(bar_cx, y_base);
    harness.pump_until_idle(30);
    assert!(etf_widget(&harness, &pane_id).is_flow_hover_card_visible());

    let baseline = harness.dom_nodes().len();
    let base_before = etf_widget(&harness, &pane_id).flow_base_builds();
    let hover_updates_before = etf_widget(&harness, &pane_id).flow_hover_updates();
    let card_root = etf_widget(&harness, &pane_id).flow_hover_card_root();

    for step in 1..=16usize {
        let y = y_base + (step as f32) * 8.0;
        harness.headless.inject_input(
            harness.win,
            InputKind::PointerMove {
                position: LogicalPoint::new(px(bar_cx), px(y)),
                modifiers: Modifiers::empty(),
            },
        );
        let out = harness.pump_frame(16.6);
        assert!(!out.did_layout);
        assert_eq!(harness.dom_nodes().len(), baseline);
        let card_rect = harness.visual_rect_of(card_root);
        assert!((card_rect.origin.y.value() - y).abs() <= 1.5);
    }
    assert_eq!(
        etf_widget(&harness, &pane_id).flow_base_builds(),
        base_before
    );
    assert_eq!(
        etf_widget(&harness, &pane_id).flow_hover_updates(),
        hover_updates_before
    );
}

#[test]
fn crypto_etf_issuers_same_day_x_follow_motion_only_zero_paint_zero_layout() {
    let (mut harness, _hub, pane_id, _ws_a, _ws_b) = spawn_stress_harness();
    harness.click_a11y(accesskit::Role::Tab, "Issuers");
    harness.pump_until_idle(30);

    let chart = find_node_by_a11y(
        harness.window(),
        accesskit::Role::Canvas,
        "Cumulative comparison",
    )
    .expect("issuers chart");
    let (day_cx, day_step) = {
        let w = etf_widget(&harness, &pane_id);
        let (day_start, day_end) = w.issuers_day_range();
        let day_count = day_end.saturating_sub(day_start);
        let plot = make_plot_rect(chart.width, chart.height);
        let x_proj = EtfViewport {
            visible_bars: day_count.max(1) as f64,
            right_offset: 0.0,
            custom_zoom: false,
        }
        .x_projection(day_count, plot.x, plot.width);
        let mid_rel = day_count / 2;
        (chart.x + x_proj.index_to_x(mid_rel), x_proj.step_px as f32)
    };
    let dx = (day_step * 0.25).clamp(1.0, 4.0);
    let cy = chart.y + HUD_TOP_CLEARANCE_PX + 60.0;
    harness.hover(day_cx - dx, cy);
    harness.pump_until_idle(30);
    assert!(etf_widget(&harness, &pane_id).is_issuers_hover_card_visible());

    let baseline = harness.dom_nodes().len();
    let base_before = etf_widget(&harness, &pane_id).issuers_base_builds();
    let card_root = etf_widget(&harness, &pane_id).issuers_hover_card_root();

    for step in 0..16usize {
        let x = if step.is_multiple_of(2) {
            day_cx + dx
        } else {
            day_cx - dx
        };
        harness.headless.inject_input(
            harness.win,
            InputKind::PointerMove {
                position: LogicalPoint::new(px(x), px(cy)),
                modifiers: Modifiers::empty(),
            },
        );
        let out = harness.pump_frame(16.6);
        assert!(out.motion_only_update);
        assert!(!out.did_paint);
        assert!(!out.did_layout);
        assert_eq!(harness.dom_nodes().len(), baseline);
        let card_rect = harness.visual_rect_of(card_root);
        assert!((card_rect.origin.x.value() - (x + 12.0)).abs() <= 1.5);
    }
    assert_eq!(
        etf_widget(&harness, &pane_id).issuers_base_builds(),
        base_before
    );
}

#[test]
fn crypto_etf_issuers_compare_toggle_and_reset_zero_node_churn() {
    let (mut harness, _hub, pane_id, _ws_a, _ws_b) = spawn_stress_harness();
    harness.click_a11y(accesskit::Role::Tab, "Issuers");
    harness.pump_until_idle(30);

    let baseline = harness.dom_nodes().len();
    let mut churn = 0u64;
    let issuers_vp = etf_widget(&harness, &pane_id).issuers_rows_viewport();

    let rows: Vec<_> = harness
        .dom_nodes()
        .into_iter()
        .filter(|n| {
            n.visible
                && n.a11y_role == Some(accesskit::Role::Row)
                && is_descendant_of(harness.window(), n.id, issuers_vp)
        })
        .collect();
    assert!(rows.len() >= 8);

    harness.click(
        rows[0].x + rows[0].width * 0.5,
        rows[0].y + rows[0].height * 0.5,
    );
    harness.pump_until_idle(20);
    churn = churn.max(harness.dom_nodes().len().abs_diff(baseline) as u64);
    assert!(
        !etf_widget(&harness, &pane_id)
            .issuers_compare_set()
            .is_default
    );
    assert_eq!(
        etf_widget(&harness, &pane_id).issuers_compare_set().len(),
        4
    );

    harness.click(
        rows[0].x + rows[0].width * 0.5,
        rows[0].y + rows[0].height * 0.5,
    );
    harness.pump_until_idle(20);
    churn = churn.max(harness.dom_nodes().len().abs_diff(baseline) as u64);
    assert_eq!(
        etf_widget(&harness, &pane_id).issuers_compare_set().len(),
        5
    );

    let mut added_sixth = false;
    for r in &rows {
        let before_len = etf_widget(&harness, &pane_id).issuers_compare_set().len();
        if before_len >= 6 {
            added_sixth = true;
            break;
        }
        harness.click(r.x + r.width * 0.5, r.y + r.height * 0.5);
        harness.pump_until_idle(20);
        churn = churn.max(harness.dom_nodes().len().abs_diff(baseline) as u64);
        let after_len = etf_widget(&harness, &pane_id).issuers_compare_set().len();
        if after_len < before_len {
            harness.click(r.x + r.width * 0.5, r.y + r.height * 0.5);
            harness.pump_until_idle(20);
            churn = churn.max(harness.dom_nodes().len().abs_diff(baseline) as u64);
        } else if after_len == 6 {
            added_sixth = true;
            break;
        }
    }
    assert!(added_sixth);

    harness.click_a11y(accesskit::Role::Button, "Remove from comparison");
    harness.pump_until_idle(20);
    churn = churn.max(harness.dom_nodes().len().abs_diff(baseline) as u64);
    assert_eq!(
        etf_widget(&harness, &pane_id).issuers_compare_set().len(),
        5
    );

    harness.click_a11y(accesskit::Role::Button, "Reset");
    harness.pump_until_idle(30);
    churn = churn.max(harness.dom_nodes().len().abs_diff(baseline) as u64);
    assert!(
        etf_widget(&harness, &pane_id)
            .issuers_compare_set()
            .is_default
    );
    assert_eq!(
        etf_widget(&harness, &pane_id).issuers_compare_set().len(),
        5
    );
    assert_eq!(churn, 0);
}

#[test]
fn crypto_etf_issuers_row_and_chip_hover_highlight_zero_base_rebuilds_zero_layout() {
    let (mut harness, _hub, pane_id, _ws_a, _ws_b) = spawn_stress_harness();
    harness.click_a11y(accesskit::Role::Tab, "Issuers");
    harness.pump_until_idle(30);

    let baseline = harness.dom_nodes().len();
    let base_before = etf_widget(&harness, &pane_id).issuers_base_builds();
    let hi_before = etf_widget(&harness, &pane_id).issuers_highlight_updates();
    let issuers_vp = etf_widget(&harness, &pane_id).issuers_rows_viewport();
    let chips_row = etf_widget(&harness, &pane_id).issuers_chips_row();

    let rows: Vec<_> = harness
        .dom_nodes()
        .into_iter()
        .filter(|n| {
            n.visible
                && n.a11y_role == Some(accesskit::Role::Row)
                && is_descendant_of(harness.window(), n.id, issuers_vp)
        })
        .take(6)
        .collect();
    assert!(rows.len() >= 5);

    for r in &rows {
        harness.headless.inject_input(
            harness.win,
            InputKind::PointerMove {
                position: LogicalPoint::new(px(r.x + r.width * 0.5), px(r.y + r.height * 0.5)),
                modifiers: Modifiers::empty(),
            },
        );
        let out = harness.pump_frame(16.6);
        assert!(!out.did_layout);
        assert_eq!(harness.dom_nodes().len(), baseline);
        assert_eq!(
            etf_widget(&harness, &pane_id).issuers_base_builds(),
            base_before
        );
    }

    let chips: Vec<_> = harness
        .dom_nodes()
        .into_iter()
        .filter(|n| n.visible && n.parent == Some(chips_row) && n.width > 1.0 && n.height > 1.0)
        .collect();
    assert_eq!(chips.len(), 5);

    for c in &chips {
        harness.headless.inject_input(
            harness.win,
            InputKind::PointerMove {
                position: LogicalPoint::new(px(c.x + 12.0), px(c.y + c.height * 0.5)),
                modifiers: Modifiers::empty(),
            },
        );
        let out = harness.pump_frame(16.6);
        assert!(!out.did_layout);
        assert_eq!(harness.dom_nodes().len(), baseline);
        assert_eq!(
            etf_widget(&harness, &pane_id).issuers_base_builds(),
            base_before
        );
    }

    harness
        .headless
        .inject_input(harness.win, InputKind::PointerLeave);
    let out = harness.pump_frame(16.6);
    assert!(!out.did_layout);
    assert_eq!(harness.dom_nodes().len(), baseline);
    assert_eq!(
        etf_widget(&harness, &pane_id).issuers_base_builds(),
        base_before
    );
    assert!(etf_widget(&harness, &pane_id).issuers_highlight_updates() > hi_before);
}

#[test]
fn crypto_etf_issuers_window_switch_zero_projection_rebuilds_zero_node_churn() {
    let (mut harness, _hub, pane_id, _ws_a, _ws_b) = spawn_stress_harness();
    harness.click_a11y(accesskit::Role::Tab, "Issuers");
    harness.pump_until_idle(30);

    let baseline = harness.dom_nodes().len();
    let proj_before = etf_widget(&harness, &pane_id).projection_builds();
    let mut churn = 0u64;

    for (label, expected) in [
        ("7D", EtfWindow::Days7),
        ("30D", EtfWindow::Days30),
        ("180D", EtfWindow::Days180),
        ("1Y", EtfWindow::Year1),
        ("YTD", EtfWindow::Ytd),
        ("ALL", EtfWindow::All),
        ("90D", EtfWindow::Days90),
    ] {
        harness.click_a11y(accesskit::Role::ComboBox, "ETF time window");
        harness.pump_frame(16.6);
        harness.click_a11y(accesskit::Role::ListBoxOption, label);
        harness.pump_until_idle(180);
        assert_eq!(
            etf_widget(&harness, &pane_id).config().issuers_window,
            expected
        );
        assert_eq!(
            etf_widget(&harness, &pane_id).projection_builds(),
            proj_before
        );
        churn = churn.max(harness.dom_nodes().len().abs_diff(baseline) as u64);
    }
    assert_eq!(churn, 0);
}

#[test]
fn crypto_etf_ledger_window_granularity_switch_and_cross_tab_zero_churn_zero_rebuilds() {
    let (mut harness, _hub, pane_id, _ws_a, _ws_b) = spawn_stress_harness();
    harness.click_a11y(accesskit::Role::Tab, "Ledger");
    harness.pump_until_idle(30);

    let baseline = harness.dom_nodes().len();
    let tb_before = etf_widget(&harness, &pane_id).toolbar_rebuilds();
    let mut churn = 0u64;

    for (label, expected_win, expected_gran) in [
        ("7D", EtfWindow::Days7, EtfGranularity::Daily),
        ("30D", EtfWindow::Days30, EtfGranularity::Daily),
        ("90D", EtfWindow::Days90, EtfGranularity::Daily),
        ("ALL", EtfWindow::All, EtfGranularity::Daily),
    ] {
        harness.click_a11y(accesskit::Role::ComboBox, "ETF time window");
        harness.pump_frame(16.6);
        harness.click_a11y(accesskit::Role::ListBoxOption, label);
        harness.pump_until_idle(180);
        let cfg = etf_widget(&harness, &pane_id).config();
        assert_eq!(cfg.ledger_window, expected_win);
        assert_eq!(cfg.ledger_granularity, expected_gran);
        churn = churn.max(harness.dom_nodes().len().abs_diff(baseline) as u64);
    }

    for (gran_lbl, expected_gran) in [
        ("1W", EtfGranularity::Weekly),
        ("1M", EtfGranularity::Monthly),
        ("1D", EtfGranularity::Daily),
    ] {
        harness.click_a11y(accesskit::Role::RadioButton, gran_lbl);
        harness.pump_until_idle(30);
        assert_eq!(
            etf_widget(&harness, &pane_id).config().ledger_granularity,
            expected_gran
        );
        churn = churn.max(harness.dom_nodes().len().abs_diff(baseline) as u64);
    }

    let proj_after_setup = etf_widget(&harness, &pane_id).projection_builds();
    for tab in ["Flow", "Issuers", "Ledger", "Flow", "Ledger"] {
        harness.click_a11y(accesskit::Role::Tab, tab);
        harness.pump_until_idle(30);
        churn = churn.max(harness.dom_nodes().len().abs_diff(baseline) as u64);
    }
    assert_eq!(
        etf_widget(&harness, &pane_id).projection_builds(),
        proj_after_setup
    );
    assert_eq!(etf_widget(&harness, &pane_id).toolbar_rebuilds(), tb_before);
    assert_eq!(churn, 0);
}
